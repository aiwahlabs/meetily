'use client'

// AIWAH: week view. Events sit at their time, overlaps side by side, all-day events in a strip
// above the hours, and a line at the current time.

import { useEffect, useMemo, useRef } from 'react'
import { format, isSameDay } from 'date-fns'
import type { CalendarEvent } from '@/lib/aiwah/api'
import { cn } from '@/lib/utils'
import { EventPopover } from './EventPopover'
import { eventClass } from './eventStyle'
import { clock, evEnd, onDay, placeDay, sortEvents } from './layout'

const HOUR = 48 // px per hour
const GUTTER = 'grid-cols-[56px_repeat(var(--days),minmax(0,1fr))]'

export function WeekGrid({
  days,
  events,
  now,
  onRecord,
}: {
  days: Date[]
  events: CalendarEvent[]
  now: number
  onRecord: () => void
}) {
  const scroller = useRef<HTMLDivElement>(null)
  const nowDate = new Date(now)
  const allDay = useMemo(() => sortEvents(events.filter((e) => e.allDay)), [events])
  const placed = useMemo(() => days.map((d) => placeDay(events, d)), [days, events])
  const weekKey = +days[0]
  const style = { '--days': days.length } as React.CSSProperties

  // Start the view around the current time (this week) or the working day (other weeks).
  useEffect(() => {
    const el = scroller.current
    if (!el) return
    const hasToday = days.some((d) => isSameDay(d, new Date()))
    const hour = hasToday ? Math.max(0, new Date().getHours() - 1.5) : 8
    el.scrollTop = hour * HOUR
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [weekKey])

  return (
    <div ref={scroller} className="min-h-0 flex-1 overflow-y-auto" style={style}>
      <div className="sticky top-0 z-20 bg-card">
        <div className={cn('grid border-b border-border', GUTTER)}>
          <div />
          {days.map((d) => {
            const today = isSameDay(d, nowDate)
            return (
              <div key={+d} className="flex items-center justify-center gap-2 border-l border-border py-2">
                <span className={cn('text-meta font-medium', today ? 'text-accent-foreground' : 'text-muted-foreground')}>
                  {format(d, 'EEE')}
                </span>
                <span
                  className={cn(
                    'grid size-7 place-items-center rounded-full text-body font-semibold tabular-nums',
                    today ? 'bg-primary text-primary-foreground' : 'text-foreground',
                  )}
                  aria-label={today ? `${format(d, 'EEEE d MMMM')}, today` : undefined}
                >
                  {format(d, 'd')}
                </span>
              </div>
            )
          })}
        </div>
        {allDay.length > 0 && (
          <div className={cn('grid border-b border-border', GUTTER)}>
            <div className="px-2 py-1.5 text-right text-meta text-muted-foreground">All day</div>
            {days.map((d) => (
              <div key={+d} className="flex min-w-0 flex-col gap-0.5 border-l border-border p-1">
                {allDay
                  .filter((e) => onDay(e, d))
                  .map((e) => (
                    <EventPopover key={e.id} event={e} onRecord={onRecord}>
                      <button type="button" className={cn(eventClass(e, now), 'truncate px-1.5 py-0.5 text-left text-meta')}>
                        {e.title}
                      </button>
                    </EventPopover>
                  ))}
              </div>
            ))}
          </div>
        )}
      </div>

      <div className={cn('relative grid', GUTTER)} style={{ height: HOUR * 24 }}>
        <div aria-hidden className="pointer-events-none absolute inset-0">
          {Array.from({ length: 24 }, (_, h) => (
            <div key={h} className="absolute inset-x-0 border-t border-border/70" style={{ top: h * HOUR }} />
          ))}
        </div>
        <div className="relative">
          {Array.from({ length: 23 }, (_, i) => (
            <span
              key={i}
              className="absolute right-2 -translate-y-1/2 text-meta tabular-nums text-muted-foreground"
              style={{ top: (i + 1) * HOUR }}
            >
              {clock(new Date(2000, 0, 1, i + 1))}
            </span>
          ))}
        </div>
        {days.map((d, di) => {
          const today = isSameDay(d, nowDate)
          const nowTop = ((nowDate.getHours() * 60 + nowDate.getMinutes()) / 60) * HOUR
          return (
            <div key={+d} className={cn('relative border-l border-border', today && 'bg-primary/[0.03]')}>
              {placed[di].map((p) => {
                const h = Math.max((p.height / 60) * HOUR - 2, 18)
                return (
                  <div
                    key={`${p.event.id}-${p.col}`}
                    className="absolute px-px"
                    style={{ top: (p.top / 60) * HOUR + 1, height: h, left: `${(p.col / p.cols) * 100}%`, width: `${100 / p.cols}%` }}
                  >
                    <EventPopover event={p.event} onRecord={onRecord} side="right">
                      <button
                        type="button"
                        className={cn(eventClass(p.event, now), 'flex size-full flex-col overflow-hidden px-1.5 py-0.5 text-left')}
                      >
                        <span className="truncate text-meta font-medium leading-tight">{p.event.title}</span>
                        {h >= 36 && (
                          <span className="truncate text-meta leading-tight text-muted-foreground tabular-nums">
                            {clock(new Date(p.event.start))} – {clock(evEnd(p.event))}
                          </span>
                        )}
                      </button>
                    </EventPopover>
                  </div>
                )
              })}
              {today && (
                <div aria-hidden className="pointer-events-none absolute inset-x-0 z-10" style={{ top: nowTop }}>
                  <div className="h-px bg-primary" />
                  <span className="absolute -top-[3px] -left-1 size-[7px] rounded-full bg-primary" />
                </div>
              )}
            </div>
          )
        })}
      </div>
    </div>
  )
}
