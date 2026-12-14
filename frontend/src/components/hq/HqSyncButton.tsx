"use client"

// AIWAH: per-meeting HQ sync state (a small status badge with Retry) and the HQ actions that
// live in the transcript toolbar's "more" menu.

import { useCallback, useEffect, useState } from "react"
import { invoke } from "@tauri-apps/api/core"
import { listen } from "@tauri-apps/api/event"
import { toast } from "sonner"
import { CheckCircle2, AlertTriangle, Loader2, Clock, RotateCw, Users } from "lucide-react"
import { Button } from "@/components/ui/button"
import { Badge, type BadgeTone } from "@/components/ui/badge"
import { Tooltip } from "@/components/ui/tooltip"
import { MEETING_TYPES, PLATFORMS } from "@/lib/aiwah/api"
import { useSidebar } from "@/components/Sidebar/SidebarProvider"
import {
  DropdownMenuCheckboxItem,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
} from "@/components/ui/dropdown-menu"

interface SyncRecord {
  meetingId: string
  status: "pending" | "synced" | "failed" | "skipped"
  mode: "ingest" | "upload" | null
  language: string | null
  projectId: string | null
  leadId: string | null
  hqMeetingId: string | null
  attempts: number
  lastError: string | null
}

/** What HQ did with this recording, and the per-meeting "keep separate" switch. */
interface CallState {
  private: boolean
  /** true: joined a teammate's meeting; null: not sent yet, or HQ did not say. */
  matched: boolean | null
  recordingsCount: number | null
  matchMethod: "conference" | "calendar" | "fuzzy" | null
}

/** "Joined the team's meeting · 2 recordings", or null when this recording stands alone. */
export function joinedLabel(call: CallState | null): string | null {
  if (!call?.matched) return null
  const n = call.recordingsCount
  return n && n > 1 ? `Joined the team's meeting · ${n} recordings` : "Joined the team's meeting"
}

interface SyncEvent {
  meetingId: string
  status: string
  hqMeetingId: string | null
  error: string | null
}

interface HqTarget {
  id: string
  kind: "project" | "lead"
  label: string
}

// Folders and meeting types come from the shared contract.
const FOLDERS = PLATFORMS

const SARVAM_LANGUAGES = [
  { code: "ml", name: "Malayalam" },
  { code: "ta", name: "Tamil" },
  { code: "hi", name: "Hindi" },
  { code: "te", name: "Telugu" },
  { code: "kn", name: "Kannada" },
]

export function useHqSync(meetingId: string) {
  const [record, setRecord] = useState<SyncRecord | null>(null)
  const [call, setCall] = useState<CallState | null>(null)
  const [busy, setBusy] = useState(false)
  const { refetchMeetings } = useSidebar()

  const updateMeta = async (patch: { platform?: string; meetingType?: string }) => {
    try {
      await invoke("autorec_update_meeting_meta", { meetingId, ...patch })
      await refetchMeetings()
      toast.success(patch.platform ? "Moved to folder" : "Meeting type updated")
    } catch (e) {
      toast.error(String(e))
    }
  }
  const [targets, setTargets] = useState<HqTarget[] | null>(null)
  const [targetsError, setTargetsError] = useState<string | null>(null)

  // Projects and leads are fetched from HQ the first time the menu opens.
  const loadTargets = useCallback(async () => {
    if (targets) return
    try {
      setTargets(await invoke<HqTarget[]>("hq_list_targets"))
      setTargetsError(null)
    } catch (e) {
      setTargetsError(String(e))
    }
  }, [targets])

  const refresh = useCallback(async () => {
    try {
      const rows = await invoke<SyncRecord[]>("hq_get_sync_status", { meetingIds: [meetingId] })
      setRecord(rows[0] ?? null)
    } catch {
      setRecord(null)
    }
    try {
      setCall(await invoke<CallState>("hq_get_call_state", { meetingId }))
    } catch {
      setCall(null)
    }
  }, [meetingId])

  const setPrivate = async (value: boolean) => {
    const before = call
    setCall((c) => (c ? { ...c, private: value } : c))
    try {
      await invoke("hq_set_meeting_private", { meetingId, private: value })
      toast.success(value ? "Kept separate. Applies the next time it is sent to HQ" : "Can be combined. Applies the next time it is sent to HQ")
      refresh()
    } catch (e) {
      setCall(before)
      toast.error(String(e))
    }
  }

  useEffect(() => {
    refresh()
    const unlisten = listen<SyncEvent>("hq-sync-status", (event) => {
      if (event.payload.meetingId !== meetingId) return
      if (event.payload.status === "syncing") setBusy(true)
      else {
        setBusy(false)
        refresh()
      }
    })
    return () => { unlisten.then((fn) => fn()) }
  }, [meetingId, refresh])

  const sync = async (language?: string, target?: HqTarget) => {
    setBusy(true)
    try {
      const status = await invoke<string>("hq_sync_meeting", {
        meetingId,
        language,
        projectId: target?.kind === "project" ? target.id : undefined,
        leadId: target?.kind === "lead" ? target.id : undefined,
        force: true,
      })
      if (status === "synced") toast.success(language ? "Recording sent to HQ for Sarvam transcription" : target ? `Meeting sent to HQ and tagged to ${target.label}` : "Meeting sent to HQ")
      else if (status === "pending") toast.message("Queued: connect HQ in Settings → HQ to send it")
    } catch (e) {
      toast.error(String(e))
    } finally {
      setBusy(false)
      refresh()
    }
  }

  return { record, call, busy, targets, targetsError, loadTargets, updateMeta, sync, setPrivate }
}

export type HqSync = ReturnType<typeof useHqSync>

const STATUS: Record<string, { label: string; tone: BadgeTone; icon: typeof Clock }> = {
  synced: { label: "In HQ", tone: "success", icon: CheckCircle2 },
  failed: { label: "Sync failed", tone: "warning", icon: AlertTriangle },
  pending: { label: "Queued", tone: "neutral", icon: Clock },
}

/** Small badge: where this meeting stands in HQ. Nothing is shown until it has been sent. */
export function HqSyncStatus({ hq }: { hq: HqSync }) {
  const { record, call, busy, sync } = hq
  const status = record?.status
  const joined = joinedLabel(call)
  const shown = busy ? { label: "Syncing", tone: "neutral" as BadgeTone, icon: Loader2 } : status ? STATUS[status] : undefined
  if (!shown) return null
  const Icon = shown.icon
  const joinedBadge = joined && !busy && status === "synced" && (
    <Tooltip label={joined}>
      <Badge tone="neutral" size="sm">
        <Users />
        <span className="sr-only @[36rem]:not-sr-only">{joined}</span>
      </Badge>
    </Tooltip>
  )
  const detail = record?.lastError
    ? `Last error: ${record.lastError}`
    : status === "synced"
      ? `Synced to HQ Workshop${record?.mode === "upload" ? " (Sarvam transcription)" : ""}`
      : shown.label

  return (
    <>
      <Tooltip label={detail}>
        <Badge tone={shown.tone} size="sm">
          <Icon className={busy ? "motion-safe:animate-spin" : undefined} />
          <span className="sr-only @[26rem]:not-sr-only">{shown.label}</span>
        </Badge>
      </Tooltip>
      {joinedBadge}
      {!busy && status === "failed" && (
        <Tooltip label="Retry sending to HQ">
          <Button variant="ghost" size="sm" className="px-1.5" aria-label="Retry sending to HQ" onClick={() => sync()}>
            <RotateCw />
            <span className="sr-only @[26rem]:not-sr-only">Retry</span>
          </Button>
        </Tooltip>
      )}
    </>
  )
}

/** The HQ actions, as entries of a dropdown menu. */
export function HqSyncMenuItems({ hq }: { hq: HqSync }) {
  const { record, call, busy, targets, targetsError, updateMeta, sync, setPrivate } = hq
  const status = record?.status
  return (
    <>
      <DropdownMenuLabel>HQ Workshop</DropdownMenuLabel>
      <DropdownMenuItem disabled={busy} onSelect={() => sync()}>
        {status === "synced" ? "Send transcript again" : "Send to HQ"}
      </DropdownMenuItem>
      <DropdownMenuCheckboxItem
        checked={call?.private ?? false}
        disabled={busy || !call}
        onCheckedChange={(v) => setPrivate(v === true)}
      >
        Keep separate from teammates' recordings
      </DropdownMenuCheckboxItem>
      {(["project", "lead"] as const).map((kind) => {
        const items = (targets ?? []).filter((t) => t.kind === kind)
        const title = kind === "project" ? "Send to a project" : "Send to a lead"
        return (
          <DropdownMenuSub key={kind}>
            <DropdownMenuSubTrigger>{title}</DropdownMenuSubTrigger>
            <DropdownMenuSubContent className="max-h-72 max-w-xs overflow-y-auto">
              {targets === null && !targetsError && <DropdownMenuItem disabled>Loading…</DropdownMenuItem>}
              {targetsError && <DropdownMenuItem disabled title={targetsError}>Could not load from HQ</DropdownMenuItem>}
              {targets !== null && items.length === 0 && <DropdownMenuItem disabled>None available</DropdownMenuItem>}
              {items.map((t) => (
                <DropdownMenuItem key={t.id} disabled={busy} onSelect={() => sync(undefined, t)} className="truncate">{t.label}</DropdownMenuItem>
              ))}
            </DropdownMenuSubContent>
          </DropdownMenuSub>
        )
      })}
      <DropdownMenuSeparator />
      <DropdownMenuSub>
        <DropdownMenuSubTrigger>Move to folder</DropdownMenuSubTrigger>
        <DropdownMenuSubContent>
          {FOLDERS.map((f) => (
            <DropdownMenuItem key={f.id} onSelect={() => updateMeta({ platform: f.id })}>{f.label}</DropdownMenuItem>
          ))}
        </DropdownMenuSubContent>
      </DropdownMenuSub>
      <DropdownMenuSub>
        <DropdownMenuSubTrigger>Meeting type</DropdownMenuSubTrigger>
        <DropdownMenuSubContent>
          {MEETING_TYPES.map((t) => (
            <DropdownMenuItem key={t.id} onSelect={() => updateMeta({ meetingType: t.id })}>{t.label}</DropdownMenuItem>
          ))}
        </DropdownMenuSubContent>
      </DropdownMenuSub>
      <DropdownMenuSeparator />
      <DropdownMenuLabel className="font-normal">Transcribe the recording with Sarvam</DropdownMenuLabel>
      {SARVAM_LANGUAGES.map((l) => (
        <DropdownMenuItem key={l.code} disabled={busy} onSelect={() => sync(l.code)}>{l.name}</DropdownMenuItem>
      ))}
    </>
  )
}
