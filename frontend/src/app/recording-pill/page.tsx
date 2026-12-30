"use client"

// AIWAH: the recording indicator (windows "recpill-<n>", one per screen). Logo, pause/resume
// and stop. Drag it by any spot that is not a button; Rust remembers where it was left.

import { useEffect, useState } from "react"
import { getCurrentWindow } from "@tauri-apps/api/window"
import { Pause, Play, Square } from "lucide-react"
import { POPUP_SURFACE, PopupMark } from "@/components/aiwah/PopupCard"
import { IconButton } from "@/components/ui/button"
import { floating, pill, type FloatingAction, type PillState } from "@/lib/aiwah/api"
import { cn } from "@/lib/utils"

const act = (a: FloatingAction) => {
  floating.act(a).catch((e) => console.error("recording indicator action failed", e))
}

function useNow(active: boolean) {
  const [now, setNow] = useState(() => Date.now())
  useEffect(() => {
    if (!active) return
    const t = setInterval(() => setNow(Date.now()), 1000)
    return () => clearInterval(t)
  }, [active])
  return now
}

function elapsed(startedAt: string | null, now: number) {
  const t = startedAt ? Date.parse(startedAt) : NaN
  const s = Number.isNaN(t) ? 0 : Math.max(0, Math.floor((now - t) / 1000))
  const h = Math.floor(s / 3600)
  const m = String(Math.floor((s % 3600) / 60)).padStart(2, "0")
  const sec = String(s % 60).padStart(2, "0")
  return h > 0 ? `${h}:${m}:${sec}` : `${m}:${sec}`
}

export default function RecordingPillPage() {
  const [s, setS] = useState<PillState | null>(null)
  const now = useNow(!!s?.recording)

  useEffect(() => {
    let alive = true
    pill
      .state()
      .then((v) => alive && setS(v))
      .catch(() => {})
    const un = pill.onState(setS)
    return () => {
      alive = false
      un.then((f) => f()).catch(() => {})
    }
  }, [])

  if (!s?.recording) return null
  const paused = s.paused

  const startDrag = (e: React.MouseEvent) => {
    if (e.button !== 0 || (e.target as HTMLElement).closest("button")) return
    e.preventDefault()
    getCurrentWindow()
      .startDragging()
      .catch(() => {})
  }

  return (
    <div className="p-2 select-none" onMouseDown={startDrag}>
      <div
        role="status"
        aria-label={paused ? "Recording paused" : "Recording"}
        title={`${paused ? "Paused" : "Recording"} · ${elapsed(s.startedAt, now)} · drag to move`}
        className={cn(POPUP_SURFACE, "flex h-11 w-[132px] cursor-grab items-center gap-1 pl-3.5 pr-1.5 shadow-md active:cursor-grabbing")}
      >
        <span className="relative flex shrink-0">
          <PopupMark />
          <span
            aria-hidden
            className={cn(
              "absolute -right-1 -top-1.5 size-2 rounded-full ring-2 ring-card",
              paused ? "bg-amber-400" : "bg-red-500 motion-safe:animate-pulse",
            )}
          />
        </span>
        <span className="flex-1" />
        <IconButton
          size="sm"
          shape="pill"
          label={paused ? "Resume recording" : "Pause recording"}
          title={paused ? "Resume" : "Pause"}
          onClick={() => act(paused ? "resume" : "pause")}
          className="text-muted-foreground"
        >
          {paused ? <Play className="fill-current" /> : <Pause className="fill-current" />}
        </IconButton>
        <IconButton
          size="sm"
          shape="pill"
          label="Stop recording"
          title="Stop"
          onClick={() => act("stop")}
          className="bg-destructive/10 text-destructive hover:bg-destructive/20 [&_svg]:size-3"
        >
          <Square className="fill-current" />
        </IconButton>
      </div>
    </div>
  )
}
