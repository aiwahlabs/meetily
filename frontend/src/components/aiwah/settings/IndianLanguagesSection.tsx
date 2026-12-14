"use client"

// AIWAH: Indian-language meetings. They are transcribed online by Sarvam after the call and
// written in English. The only model on this device is the small language-detection model
// (Whisper base); here: its download, which languages to detect, and Sarvam usage.

import { useCallback, useEffect, useState } from "react"
import { listen } from "@tauri-apps/api/event"
import { toast } from "sonner"
import { Check } from "lucide-react"
import { Badge, type BadgeTone } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Progress } from "@/components/ui/progress"
import { SettingsRow, SettingsSection } from "@/components/ui/settings-page"
import { Switch } from "@/components/ui/switch"
import { cn } from "@/lib/utils"
import {
  INDIC_LANGUAGES,
  INDIC_PROGRESS_EVENT,
  indicPack,
  sarvam,
  type IndicPackStatus,
  type SarvamKeyUsage,
  type SarvamUsage,
} from "@/lib/aiwah/api"
import type { AutoRecApi } from "./CallDetectionSection"

const msg = (e: unknown) => (e instanceof Error ? e.message : String(e))
/** Whisper base, the language-detection model. */
export const DETECTION_MODEL_SIZE = "142 MB"
const mb = (bytes: number) => `${Math.round(bytes / 1024 ** 2)} MB`
const rupees = (v: number) => `₹${v.toFixed(2)}`
const minutes = (v: number) => v.toFixed(1)

/** Language-detection model status plus download progress, shared by Settings and Home. */
export function useIndicPack() {
  const [status, setStatus] = useState<IndicPackStatus | null>(null)
  const [progress, setProgress] = useState<{ downloaded: number; total: number } | null>(null)

  const refresh = useCallback(() => {
    indicPack
      .status()
      .then(setStatus)
      .catch(() => setStatus(null))
  }, [])

  useEffect(() => {
    refresh()
    let unlisten: (() => void) | undefined
    let cancelled = false
    listen<{ downloaded: number; total: number }>(INDIC_PROGRESS_EVENT, (e) => setProgress(e.payload))
      .then((u) => (cancelled ? u() : (unlisten = u)))
      .catch(() => {})
    return () => {
      cancelled = true
      unlisten?.()
    }
  }, [refresh])

  const download = useCallback(async () => {
    setProgress({ downloaded: 0, total: status?.downloadBytes ?? 0 })
    setStatus((s) => (s ? { ...s, downloading: true } : s))
    try {
      await indicPack.download()
      toast.success("Language detection model installed")
    } catch (e) {
      const m = msg(e)
      if (!/cancel/i.test(m)) toast.error(`Download failed: ${m}`)
    } finally {
      setProgress(null)
      refresh()
    }
  }, [refresh, status?.downloadBytes])

  const cancel = useCallback(() => {
    indicPack.cancel().catch(() => {})
  }, [])

  const remove = useCallback(async () => {
    try {
      setStatus(await indicPack.remove())
      toast.message("Language detection model removed")
    } catch (e) {
      toast.error(`Could not remove it: ${msg(e)}`)
    }
  }, [])

  return { status, progress, download, cancel, remove, refresh }
}

const STATUS: Record<NonNullable<SarvamKeyUsage["status"]>, { label: string; tone: BadgeTone }> = {
  ok: { label: "OK", tone: "success" },
  no_credits: { label: "No credits", tone: "destructive" },
  invalid: { label: "Invalid key", tone: "destructive" },
  rate_limited: { label: "Rate limited", tone: "warning" },
}

function SarvamUsagePanel() {
  const [usage, setUsage] = useState<SarvamUsage | null>(null)
  const [failed, setFailed] = useState(false)

  const load = useCallback(() => {
    sarvam
      .usage()
      .then((u) => {
        setUsage(u)
        setFailed(false)
      })
      .catch(() => setFailed(true))
  }, [])

  useEffect(() => {
    load()
  }, [load])

  return (
    <div className="px-4 pb-4">
      <div className="mb-1 flex items-center justify-between gap-3">
        <p className="text-sm font-medium text-foreground">Sarvam usage</p>
        <Button size="sm" variant="ghost" onClick={load}>
          Refresh
        </Button>
      </div>
      <p className="mb-3 text-meta text-muted-foreground">
        Sarvam does not report remaining credits, so this counts the audio sent from this device
        {usage ? `, at an estimated ${rupees(usage.pricePerMinuteInr)} per minute` : ""}. Check your balance in the Sarvam dashboard.
      </p>
      {failed ? (
        <p className="text-sm text-muted-foreground">Could not read the usage. Try Refresh.</p>
      ) : !usage ? null : !usage.configured ? (
        <p className="text-sm text-muted-foreground">No Sarvam keys are set up in this build.</p>
      ) : (
        <div className="overflow-x-auto rounded-lg border border-border">
          <table className="w-full min-w-[34rem] text-left text-sm">
            <thead className="text-meta text-muted-foreground">
              <tr className="border-b border-border">
                <th scope="col" className="px-3 py-2 font-medium">Key</th>
                <th scope="col" className="px-3 py-2 font-medium">Last status</th>
                <th scope="col" className="px-3 py-2 text-right font-medium">Minutes, month / total</th>
                <th scope="col" className="px-3 py-2 text-right font-medium">Requests</th>
                <th scope="col" className="px-3 py-2 text-right font-medium">Cost, month / total</th>
              </tr>
            </thead>
            <tbody className="tabular-nums">
              {usage.keys.map((k) => {
                const st = k.status ? STATUS[k.status] : null
                return (
                  <tr key={k.label} className="border-b border-border last:border-0">
                    <td className="px-3 py-2 text-foreground">{k.label}</td>
                    <td className="px-3 py-2">
                      {st ? <Badge tone={st.tone} size="sm">{st.label}</Badge> : <span className="text-muted-foreground">Not used yet</span>}
                    </td>
                    <td className="px-3 py-2 text-right">{minutes(k.monthMinutes)} / {minutes(k.totalMinutes)}</td>
                    <td className="px-3 py-2 text-right">{k.requests}</td>
                    <td className="px-3 py-2 text-right">{rupees(k.monthCostInr)} / {rupees(k.totalCostInr)}</td>
                  </tr>
                )
              })}
            </tbody>
            {usage.keys.length > 1 && (
              <tfoot className="tabular-nums">
                <tr className="border-t border-border font-medium text-foreground">
                  <td className="px-3 py-2" colSpan={2}>All keys</td>
                  <td className="px-3 py-2 text-right">{minutes(usage.monthMinutes)} / {minutes(usage.totalMinutes)}</td>
                  <td className="px-3 py-2" />
                  <td className="px-3 py-2 text-right">{rupees(usage.monthCostInr)} / {rupees(usage.totalCostInr)}</td>
                </tr>
              </tfoot>
            )}
          </table>
        </div>
      )}
    </div>
  )
}

export function IndianLanguagesSection({ api }: { api: AutoRecApi }) {
  const { settings: s, patch } = api
  const pack = useIndicPack()
  const installed = !!pack.status?.installed
  const downloading = !!pack.status?.downloading || !!pack.progress

  const toggleLanguage = (code: string) => {
    if (!s) return
    const has = s.indicLanguages.includes(code)
    const next = has ? s.indicLanguages.filter((c) => c !== code) : [...s.indicLanguages, code]
    patch({ indicLanguages: next })
  }

  return (
    <SettingsSection
      id="indian-languages"
      title="Indian languages"
      description="Meetings in Malayalam, Tamil, Hindi and other Indian languages are transcribed online by Sarvam after the call, and the transcript is written in English. English and other languages are transcribed on this device."
    >
      <SettingsRow
        label="Online transcription"
        description={
          pack.status?.transcriptionReady === false
            ? "Indian-language transcription isn't set up in this build, so these meetings cannot be transcribed."
            : "Audio of Indian-language meetings is sent to Sarvam to be transcribed. Nothing is sent during the call, and English meetings never leave this device."
        }
        keywords={["sarvam", "online", "english", "transcribe", "privacy"]}
      >
        {pack.status ? (
          <Badge tone={pack.status.transcriptionReady ? "success" : "warning"} size="sm">
            {pack.status.transcriptionReady ? "Ready" : "Not set up"}
          </Badge>
        ) : null}
      </SettingsRow>

      <SettingsRow
        label="Language detection model"
        description={
          installed
            ? `Installed · ${DETECTION_MODEL_SIZE}. Used to tell which language a meeting is in.`
            : `A small model (Whisper base, ${DETECTION_MODEL_SIZE}) that tells English from your Indian languages. The meeting language picker works without it.`
        }
        keywords={["detect", "language", "whisper", "download", "model"]}
      >
        {downloading ? (
          <div className="flex w-56 flex-col gap-1.5">
            <Progress
              size="sm"
              label="Downloading"
              value={pack.progress?.total ? pack.progress.downloaded : null}
              max={pack.progress?.total || 1}
              formatValue={(v, max) => `${mb(v)} of ${mb(max)}`}
            />
            <Button size="sm" variant="ghost" onClick={pack.cancel}>
              Cancel
            </Button>
          </div>
        ) : installed ? (
          <Button size="sm" variant="outline" onClick={pack.remove}>
            Remove
          </Button>
        ) : (
          <Button size="sm" onClick={pack.download}>
            Download
          </Button>
        )}
      </SettingsRow>

      {s && (
        <>
          <SettingsRow
            label="Detect the meeting language"
            htmlFor="detect-language"
            description={
              installed
                ? "After each meeting, listen to several samples from across the recording to tell English from your languages below. Mixed speech such as Tanglish or Hinglish counts as Indian when a quarter of the samples are. The meeting language picker overrides this."
                : "Needs the language detection model."
            }
            keywords={["auto", "language", "mixed", "tanglish", "manglish", "hinglish"]}
          >
            <Switch
              id="detect-language"
              checked={s.detectLanguage && installed}
              disabled={!installed}
              onCheckedChange={(v) => patch({ detectLanguage: v })}
            />
          </SettingsRow>

          <div className="px-4 pb-4">
            <p className="mb-2 text-sm font-medium text-foreground">Languages to detect</p>
            <p className="mb-3 text-meta text-muted-foreground">
              Detection only chooses between English and these, which makes it more accurate.
            </p>
            <div role="group" aria-label="Languages to detect" className="flex flex-wrap gap-2">
              {INDIC_LANGUAGES.map((l) => {
                const on = s.indicLanguages.includes(l.code)
                return (
                  <button
                    key={l.code}
                    type="button"
                    aria-pressed={on}
                    onClick={() => toggleLanguage(l.code)}
                    className={cn(
                      "inline-flex items-center gap-1.5 rounded-full border px-3 py-1 text-sm transition-colors outline-none focus-visible:ring-2 focus-visible:ring-primary/50",
                      on
                        ? "border-primary bg-accent text-foreground"
                        : "border-border bg-card text-muted-foreground hover:text-foreground",
                    )}
                  >
                    {on && <Check className="size-3.5 text-primary" aria-hidden />}
                    {l.name}
                  </button>
                )
              })}
            </div>
          </div>
        </>
      )}

      <SarvamUsagePanel />
    </SettingsSection>
  )
}
