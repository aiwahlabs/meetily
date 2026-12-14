'use client'

// AIWAH: month view. A few events per day, "+N more" opens the rest of that day.

import { useMemo } from 'react'
import { format, isSameDay, isSameMonth } from 'date-fns'
import type { CalendarEvent } from '@/lib/aiwah/api'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'
import { cn } from '@/lib/utils'
import { EventPopover } from './EventPopover'
import { eventClass } from './eventStyle'
import { clock, evStart, monthDays, onDay, sortEvents } from './layout'

const MAX_SHOWN = 3

function Chip({ e, now, onRecord }: { e: CalendarEvent; now: number; onRecord: () => void }) {
  return (
    <EventPopover event={e} onRecord={onRecord}>
      <button type="button" className={cn(eventClass(e, now), 'flex items-center gap-1.5 truncate px-1.5 py-0.5 text-left text-meta')}>
        {!e.allDay && <span className="shrink-0 tabular-nums text-muted-foreground">{clock(evStart(e))}</span>}
        <span className="truncate font-medium">{e.title}</span>
      </button>
    </EventPopover>
  )
}

export function MonthGrid({
  anchor,
  firstDay,
  events,
  now,
  onRecord,
  onOpenDay,
}: {
  anchor: Date
  firstDay: 0 | 1 | 6
  events: CalendarEvent[]
  now: number
  onRecord: () => void
  onOpenDay: (d: Date) => void
}) {
  const days = useMemo(() => monthDays(anchor, firstDay), [anchor, firstDay])
  const sorted = useMemo(() => sortEvents(events), [events])
  const nowDate = new Date(now)
  const weeks = days.length / 7

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="grid grid-cols-7 border-b border-border">
        {days.slice(0, 7).map((d) => (
          <div key={+d} className="px-2 py-2 text-meta font-medium text-muted-foreground">
            {format(d, 'EEE')}
          </div>
        ))}
      </div>
      <div className="grid min-h-0 flex-1 grid-cols-7 overflow-y-auto" style={{ gridTemplateRows: `repeat(${weeks}, minmax(104px, 1fr))` }}>
        {days.map((d, i) => {
          const list = sorted.filter((e) => onDay(e, d))
          const shown = list.length > MAX_SHOWN ? list.slice(0, MAX_SHOWN - 1) : list
          const more = list.length - shown.length
          const today = isSameDay(d, nowDate)
          return (
            <div
              key={+d}
              className={cn(
                'flex min-w-0 flex-col gap-0.5 border-b border-border p-1',
                i % 7 !== 0 && 'border-l',
                !isSameMonth(d, anchor) && 'bg-muted/40',
              )}
            >
              <button
                type="button"
                onClick={() => onOpenDay(d)}
                aria-label={`Open ${format(d, 'EEEE d MMMM')} in week view`}
                className={cn(
                  'mb-0.5 ml-0.5 grid size-6 cursor-pointer place-items-center self-start rounded-full text-meta font-medium tabular-nums outline-none focus-visible:ring-2 focus-visible:ring-primary/60',
                  today
                    ? 'bg-primary text-primary-foreground'
                    : isSameMonth(d, anchor)
                      ? 'text-foreground hover:bg-accent'
                      : 'text-muted-foreground hover:bg-accent',
                )}
              >
                {format(d, 'd')}
              </button>
              {shown.map((e) => (
                <Chip key={e.id} e={e} now={now} onRecord={onRecord} />
              ))}
              {more > 0 && (
                <Popover>
                  <PopoverTrigger asChild>
                    <button
                      type="button"
                      className="cursor-pointer rounded-md px-1.5 py-0.5 text-left text-meta font-medium text-muted-foreground outline-none hover:bg-accent hover:text-foreground focus-visible:ring-2 focus-visible:ring-primary/60"
                    >
                      +{more} more
                    </button>
                  </PopoverTrigger>
                  <PopoverContent align="start" className="w-64 p-2">
                    <p className="px-1.5 pb-1.5 text-meta font-medium text-muted-foreground">{format(d, 'EEEE, d MMMM')}</p>
                    <div className="flex flex-col gap-0.5">
                      {list.map((e) => (
                        <Chip key={e.id} e={e} now={now} onRecord={onRecord} />
                      ))}
                    </div>
                  </PopoverContent>
                </Popover>
              )}
            </div>
          )
        })}
      </div>
    </div>
  )
}
