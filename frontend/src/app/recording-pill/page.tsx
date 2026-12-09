"use client"

// AIWAH: the recording indicator (windows "recpill-<n>", one per screen). Logo, pause/resume
// and stop. Drag it by any spot that is not a button; Rust remembers where it was left.

import { useEffect, useState } from "react"
import { getCurrentWindow } from "@tauri-apps/api/window"
import { Pause, Play, Square } from "lucide-react"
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

const BTN =
  "flex size-8 shrink-0 items-center justify-center rounded-lg outline-none transition-colors focus-visible:ring-2 focus-visible:ring-ring"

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
        className="flex h-11 w-[132px] cursor-grab items-center gap-1.5 rounded-xl border border-white/10 bg-[#0e1c1a] px-1.5 shadow-float active:cursor-grabbing"
      >
        <span className="relative ml-0.5 size-8 shrink-0">
          <img src="/logo-collapsed.png" alt="Aiwah Minutes" draggable={false} className="size-8 rounded-lg" />
          <span
            aria-hidden
            className={cn(
              "absolute -right-0.5 -top-0.5 size-2.5 rounded-full ring-2 ring-[#0e1c1a]",
              paused ? "bg-amber-400" : "bg-red-500 motion-safe:animate-pulse",
            )}
          />
        </span>
        <span className="flex-1" />
        <button
          type="button"
          aria-label={paused ? "Resume recording" : "Pause recording"}
          title={paused ? "Resume" : "Pause"}
          onClick={() => act(paused ? "resume" : "pause")}
          className={cn(BTN, "text-white/85 hover:bg-white/10")}
        >
          {paused ? <Play className="size-4 fill-current" /> : <Pause className="size-4 fill-current" />}
        </button>
        <button
          type="button"
          aria-label="Stop recording"
          title="Stop"
          onClick={() => act("stop")}
          className={cn(BTN, "bg-red-500/15 text-red-400 hover:bg-red-500/25")}
        >
          <Square className="size-3 fill-current" />
        </button>
      </div>
    </div>
  )
}
