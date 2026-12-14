// AIWAH: date maths and event placement for the Calendar views (no React here).

import { addDays, endOfDay, isSameDay, startOfDay } from 'date-fns'
import type { CalendarEvent } from '@/lib/aiwah/api'

/** First day of the week for this locale (0 = Sunday); Monday when the browser cannot say. */
export function weekStartsOn(): 0 | 1 | 6 {
  try {
    const info = (new Intl.Locale(navigator.language) as any).getWeekInfo?.() ?? (new Intl.Locale(navigator.language) as any).weekInfo
    const d = info?.firstDay as number | undefined // 1 = Monday ... 7 = Sunday
    if (d === 7) return 0
    if (d === 6) return 6
  } catch {
    /* fall through */
  }
  return 1
}

/** All-day events carry UTC midnights; show them on the same calendar date in local time. */
function dayFromUtc(iso: string) {
  const d = new Date(iso)
  return new Date(d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate())
}

/** Time of day in the system's 12/24-hour style. */
export const clock = (d: Date) => d.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' })

export const evStart = (e: CalendarEvent) => (e.allDay ? dayFromUtc(e.start) : new Date(e.start))
/** Exclusive end for all-day events (the day after the last). */
export const evEnd = (e: CalendarEvent) => (e.allDay ? dayFromUtc(e.end) : new Date(e.end))

/** Does the event touch this calendar day? */
export function onDay(e: CalendarEvent, day: Date) {
  const s = evStart(e)
  const en = evEnd(e)
  const from = startOfDay(day)
  const to = addDays(from, 1)
  return s < to && (en > from || (en.getTime() === s.getTime() && isSameDay(s, day)))
}

export function sortEvents(list: CalendarEvent[]) {
  return [...list].sort(
    (a, b) =>
      Number(!!b.allDay) - Number(!!a.allDay) || +evStart(a) - +evStart(b) || +evEnd(b) - +evEnd(a),
  )
}

export interface Placed {
  event: CalendarEvent
  /** Minutes from the start of the day. */
  top: number
  height: number
  col: number
  cols: number
}

const MIN_HEIGHT = 22 // minutes: keeps a 5-minute event clickable

/** Timed events of one day with side-by-side columns for overlaps. */
export function placeDay(events: CalendarEvent[], day: Date): Placed[] {
  const dayStart = startOfDay(day).getTime()
  const dayEnd = endOfDay(day).getTime() + 1
  const items = events
    .filter((e) => !e.allDay && onDay(e, day))
    .map((event) => {
      const s = Math.max(+evStart(event), dayStart)
      const en = Math.min(+evEnd(event), dayEnd)
      const top = (s - dayStart) / 60_000
      return { event, top, end: top + Math.max((en - s) / 60_000, MIN_HEIGHT) }
    })
    .sort((a, b) => a.top - b.top || b.end - a.end)

  const out: Placed[] = []
  let cluster: { item: (typeof items)[number]; col: number }[] = []
  let clusterEnd = -1
  const flush = () => {
    const cols = Math.max(1, ...cluster.map((c) => c.col + 1))
    for (const c of cluster) {
      out.push({ event: c.item.event, top: c.item.top, height: c.item.end - c.item.top, col: c.col, cols })
    }
    cluster = []
  }
  const colEnds: number[] = []
  for (const item of items) {
    if (item.top >= clusterEnd) {
      flush()
      colEnds.length = 0
    }
    let col = colEnds.findIndex((end) => end <= item.top)
    if (col === -1) col = colEnds.length
    colEnds[col] = item.end
    cluster.push({ item, col })
    clusterEnd = Math.max(clusterEnd, item.end)
  }
  flush()
  return out
}

/** The 6-week (or 5) grid of days shown for a month, starting on the locale's first weekday. */
export function monthDays(anchor: Date, first: 0 | 1 | 6): Date[] {
  const start = startOfDay(new Date(anchor.getFullYear(), anchor.getMonth(), 1))
  const lead = (start.getDay() - first + 7) % 7
  const gridStart = addDays(start, -lead)
  const last = new Date(anchor.getFullYear(), anchor.getMonth() + 1, 0)
  const weeks = Math.ceil((lead + last.getDate()) / 7)
  return Array.from({ length: weeks * 7 }, (_, i) => addDays(gridStart, i))
}
