"use client"

// AIWAH: the call pop-up window (its own frameless, always-on-top window, label "floating").
// Content only: the Rust side shows, hides and positions the window; this page reports its
// rendered size through floating.resize(). States: prompt | starting | recording | saved | update.

import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react"
import { motion, useReducedMotion } from "framer-motion"
import { AppWindow, BellOff, Loader2, Mic, MoreHorizontal, Square, X } from "lucide-react"
import { Button, IconButton } from "@/components/ui/button"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { PlatformIcon } from "@/components/aiwah/PlatformIcon"
import { POPUP_SURFACE, PopupCard } from "@/components/aiwah/PopupCard"
import { floating, type FloatingAction, type FloatingState } from "@/lib/aiwah/api"
import { cn } from "@/lib/utils"

// Transparent space around the bar, so its shadow is not cut off by the window edge.
const MARGIN = { top: 10, side: 16, bottom: 28 }
// Extra room while the overflow menu is open, so the (portaled) menu is not clipped by the window.
const MENU_ROOM = 130

const act = (a: FloatingAction) => {
  floating.act(a).catch((e) => console.error("floating action failed", e))
}

function useNow(active: boolean) {
  const [now, setNow] = useState(() => Date.now())
  useEffect(() => {
    if (!active) return
    setNow(Date.now())
    const t = setInterval(() => setNow(Date.now()), 1000)
    return () => clearInterval(t)
  }, [active])
  return now
}

function formatElapsed(startedAt: string | null, now: number) {
  const t = startedAt ? Date.parse(startedAt) : NaN
  const s = Number.isNaN(t) ? 0 : Math.max(0, Math.floor((now - t) / 1000))
  const h = Math.floor(s / 3600)
  const m = Math.floor((s % 3600) / 60)
  const sec = String(s % 60).padStart(2, "0")
  return h > 0 ? `${h}:${String(m).padStart(2, "0")}:${sec}` : `${String(m).padStart(2, "0")}:${sec}`
}

function formatTime(iso: string | null) {
  if (!iso) return null
  const d = new Date(iso)
  if (Number.isNaN(d.getTime())) return null
  return d.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })
}

/** Slide in from the right (200ms). Instant when the user prefers reduced motion. */
function SlideIn({ children }: { children: React.ReactNode }) {
  const reduce = useReducedMotion()
  return (
    <motion.div
      initial={reduce ? false : { x: 28, opacity: 0 }}
      animate={{ x: 0, opacity: 1 }}
      transition={{ duration: reduce ? 0 : 0.2, ease: [0.22, 1, 0.36, 1] }}
    >
      {children}
    </motion.div>
  )
}

/** Close button. When the pop-up expires on its own, a thin ring around it runs down the time left. */
function Close({ label, expiresAt }: { label: string; expiresAt: string | null }) {
  const reduce = useReducedMotion()
  const [span] = useState(() => {
    const end = expiresAt ? Date.parse(expiresAt) : NaN
    return Number.isNaN(end) ? null : { end, total: Math.max(1, end - Date.now()) }
  })
  const remaining = span ? Math.max(0, span.end - Date.now()) : 0
  return (
    <span className="relative flex size-8 shrink-0 items-center justify-center">
      <IconButton
        size="sm"
        shape="pill"
        label={label}
        title={label}
        onClick={() => act("dismiss")}
        className="text-muted-foreground"
      >
        <X />
      </IconButton>
      {span && !reduce && (
        <svg aria-hidden viewBox="0 0 32 32" className="pointer-events-none absolute inset-0 size-8 -rotate-90 text-primary">
          <motion.circle
            cx="16"
            cy="16"
            r="15"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.5"
            initial={{ pathLength: remaining / span.total }}
            animate={{ pathLength: 0 }}
            transition={{ duration: remaining / 1000, ease: "linear" }}
          />
        </svg>
      )}
    </span>
  )
}

const ACTION = "px-4 active:scale-[0.97]"

// ── prompt ─────────────────────────────────────────────────────────────────────

function Prompt({ s, onMenuOpen }: { s: FloatingState; onMenuOpen: (open: boolean) => void }) {
  const calendar = s.kind === "calendar"
  const canJoin = calendar && !!s.meetingUrl
  const primary: FloatingAction = canJoin ? "join" : "record"
  const primaryLabel = canJoin ? "Join & record" : "Record"
  const who = s.appName || s.platformLabel || "this app"
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault()
        act("dismiss")
      } else if (e.key === "Enter") {
        const el = e.target as HTMLElement | null
        // Buttons and menu items handle Enter themselves.
        if (el && el.closest("button, [role=menuitem]")) return
        e.preventDefault()
        act(primary)
      }
    }
    window.addEventListener("keydown", onKey)
    return () => window.removeEventListener("keydown", onKey)
  }, [primary])

  const people = s.attendeeCount > 0 ? `${s.attendeeCount} ${s.attendeeCount === 1 ? "person" : "people"}` : null
  const headline = s.headline ?? "Call detected"

  // A calendar meeting leads with its name; a detected call leads with what was detected.
  let title = headline
  let sub: string
  if (calendar) {
    const when = headline.replace(/^Meeting /, "")
    const whenText = when.charAt(0).toUpperCase() + when.slice(1)
    title = s.title || headline
    sub = [s.title ? whenText : null, formatTime(s.startsAt), people].filter(Boolean).join(" · ")
  } else {
    sub = s.title ? `${s.title} · ${who}` : `${who} is using your microphone`
  }

  return (
    <SlideIn>
      <PopupCard
        role="dialog"
        label={headline}
        title={title}
        subtitle={sub}
        actions={
          <>
            <Button size="sm" shape="pill" className={ACTION} onClick={() => act(primary)}>
              {primaryLabel}
            </Button>
            <DropdownMenu onOpenChange={onMenuOpen}>
              <DropdownMenuTrigger asChild>
                <IconButton size="sm" shape="pill" label="More options" className="text-muted-foreground">
                  <MoreHorizontal />
                </IconButton>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end">
                {canJoin && (
                  <DropdownMenuItem onSelect={() => act("record")}>
                    <Mic />
                    Record only
                  </DropdownMenuItem>
                )}
                <DropdownMenuItem onSelect={() => act("mute_app")}>
                  <BellOff />
                  {`Don't ask for ${s.appName || s.platformLabel || "this app"}`}
                </DropdownMenuItem>
                <DropdownMenuItem onSelect={() => act("open")}>
                  <AppWindow />
                  Open Aiwah Minutes
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
            <Close key={s.expiresAt ?? "none"} label="Not now" expiresAt={s.expiresAt} />
          </>
        }
      />
    </SlideIn>
  )
}

// ── starting ───────────────────────────────────────────────────────────────────

function Starting({ s }: { s: FloatingState }) {
  return (
    <SlideIn>
      <PopupCard
        title="Starting recording…"
        subtitle={s.title}
        actions={<Loader2 className="mr-3 size-4 animate-spin text-primary" aria-hidden />}
      />
    </SlideIn>
  )
}

// ── recording ──────────────────────────────────────────────────────────────────

function Recording({ s }: { s: FloatingState }) {
  const now = useNow(true)
  const started = s.startedAt ? Date.parse(s.startedAt) : NaN
  const early = !Number.isNaN(started) && now - started < 60_000
  const showConsent = s.consentReminder && early
  const showSource = s.source === "calendar" && early
  const title = s.title || s.platformLabel || "Recording"

  return (
    <SlideIn>
      <div className="w-[320px]">
        <div className={cn(POPUP_SURFACE, "flex h-10 items-center gap-2.5 p-1.5 pl-3.5 shadow-float")} role="status">
          <span className="relative flex size-2.5 shrink-0" aria-hidden>
            <span className="absolute inline-flex size-full rounded-full bg-destructive opacity-60 motion-safe:animate-ping" />
            <span className="relative inline-flex size-2.5 rounded-full bg-destructive" />
          </span>
          <span className="font-mono text-body font-semibold tabular-nums" aria-label="Recording time">
            {formatElapsed(s.startedAt, now)}
          </span>
          <PlatformIcon platform={s.platform} size={20} />
          <button
            type="button"
            onClick={() => act("open")}
            title={`${title} — open Aiwah Minutes`}
            className="min-w-0 flex-1 truncate rounded-md text-left text-body text-muted-foreground outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
          >
            {title}
          </button>
          <button
            type="button"
            aria-label="Stop recording"
            onClick={() => act("stop")}
            className="flex size-7 shrink-0 items-center justify-center rounded-full bg-destructive/10 text-destructive outline-none transition-colors hover:bg-destructive/20 focus-visible:ring-2 focus-visible:ring-ring"
          >
            <Square className="size-2.5 fill-current" />
          </button>
        </div>
        {(showConsent || showSource) && (
          <motion.div
            initial={{ opacity: 0, y: -4 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.18 }}
            className={cn(POPUP_SURFACE, "mt-1.5 px-3 py-1.5 shadow-float")}
          >
            {showConsent && (
              <p className="text-meta font-medium text-warning">Let everyone know this call is recorded.</p>
            )}
            {showSource && <p className="text-meta text-muted-foreground">From your calendar</p>}
          </motion.div>
        )}
      </div>
    </SlideIn>
  )
}

// ── saved ──────────────────────────────────────────────────────────────────────

function Saved({ s }: { s: FloatingState }) {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault()
        act("dismiss")
      } else if (e.key === "Enter") {
        if ((e.target as HTMLElement | null)?.closest("button")) return
        e.preventDefault()
        act("open_meeting")
      }
    }
    window.addEventListener("keydown", onKey)
    return () => window.removeEventListener("keydown", onKey)
  }, [])

  return (
    <SlideIn>
      <PopupCard
        title="Recording saved"
        subtitle={s.title}
        actions={
          <>
            <Button size="sm" shape="pill" className={ACTION} onClick={() => act("open_meeting")}>
              Open notes
            </Button>
            <Close key={s.expiresAt ?? "none"} label="Close" expiresAt={s.expiresAt} />
          </>
        }
      />
    </SlideIn>
  )
}

// ── update ─────────────────────────────────────────────────────────────────────

function Update({ s }: { s: FloatingState }) {
  return (
    <SlideIn>
      <PopupCard
        title="Update available"
        subtitle={`Version ${s.title ?? ""} is ready. It won't interrupt a recording.`}
        actions={
          <>
            <Button size="sm" shape="pill" className={ACTION} onClick={() => act("update")}>
              Update
            </Button>
            <Close key={s.expiresAt ?? "none"} label="Later" expiresAt={s.expiresAt} />
          </>
        }
      />
    </SlideIn>
  )
}

// ── page ───────────────────────────────────────────────────────────────────────

export default function FloatingPage() {
  const [state, setState] = useState<FloatingState | null>(null)
  const [menuOpen, setMenuOpen] = useState(false)
  const rootRef = useRef<HTMLDivElement>(null)

  useEffect(() => {
    let alive = true
    floating
      .state()
      .then((s) => alive && setState(s))
      .catch(() => {})
    const un = floating.onState((s) => setState(s))
    return () => {
      alive = false
      un.then((f) => f()).catch(() => {})
    }
  }, [])

  const mode = state?.mode ?? "hidden"
  const visible = mode !== "hidden"

  useEffect(() => {
    if (mode !== "prompt") setMenuOpen(false)
  }, [mode])

  // Report the rendered size to the native window.
  const lastSize = useRef("")
  const report = useCallback(() => {
    const el = rootRef.current
    if (!el) return
    const r = el.getBoundingClientRect()
    const w = Math.ceil(r.width)
    const h = Math.ceil(r.height)
    const key = `${w}x${h}`
    if (w < 2 || h < 2 || key === lastSize.current) return
    lastSize.current = key
    floating.resize(w, h).catch(() => {})
  }, [])

  useLayoutEffect(() => {
    lastSize.current = ""
    const el = rootRef.current
    if (!el || !visible) return
    report()
    const ro = new ResizeObserver(report)
    ro.observe(el)
    return () => ro.disconnect()
  }, [visible, mode, report])

  if (!state || !visible) return null

  return (
    <div
      ref={rootRef}
      className="inline-block select-none"
      style={{ padding: `${MARGIN.top}px ${MARGIN.side}px ${MARGIN.bottom + (menuOpen ? MENU_ROOM : 0)}px` }}
    >
      {mode === "prompt" && <Prompt s={state} onMenuOpen={setMenuOpen} />}
      {mode === "starting" && <Starting s={state} />}
      {mode === "recording" && <Recording s={state} />}
      {mode === "saved" && <Saved s={state} />}
      {mode === "update" && <Update s={state} />}
    </div>
  )
}
