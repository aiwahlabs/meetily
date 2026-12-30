'use client'

// AIWAH: the small card that opens when an event is clicked in the week or month view.

import type { ReactNode } from 'react'
import { format, isSameDay } from 'date-fns'
import { ExternalLink } from 'lucide-react'
import { toast } from 'sonner'
import { autorec, platformFromUrl, platformLabel, system, type CalendarEvent } from '@/lib/aiwah/api'
import { PlatformIcon } from '@/components/aiwah/PlatformIcon'
import { Button } from '@/components/ui/button'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'
import { AttendeeList } from './ScheduleList'
import { clock, evEnd, evStart } from './layout'

export function whenLabel(e: CalendarEvent) {
  const s = evStart(e)
  const en = evEnd(e)
  if (e.allDay) {
    const last = new Date(en.getFullYear(), en.getMonth(), en.getDate() - 1)
    return isSameDay(s, last) ? `${format(s, 'EEEE, d MMM')} · All day` : `${format(s, 'd MMM')} – ${format(last, 'd MMM')} · All day`
  }
  return isSameDay(s, en)
    ? `${format(s, 'EEEE, d MMM')} · ${clock(s)} – ${clock(en)}`
    : `${format(s, 'd MMM')}, ${clock(s)} – ${format(en, 'd MMM')}, ${clock(en)}`
}

export function EventPopover({
  event: e,
  onRecord,
  children,
  side,
}: {
  event: CalendarEvent
  /** Fallback when the event cannot be attached: start a plain recording. */
  onRecord: () => void
  children: ReactNode
  side?: 'top' | 'right' | 'bottom' | 'left'
}) {
  const ended = evEnd(e).getTime() < Date.now()
  const platform = platformFromUrl(e.meetingUrl)
  const guests = e.attendees.filter((a) => !a.isSelf)

  // Record with this event's title, guests and platform; fall back to a plain recording.
  const recordThis = () =>
    autorec.recordEvent(e.id).catch((err) => {
      toast.message("Couldn't attach the calendar event", { description: String(err) })
      onRecord()
    })

  return (
    <Popover>
      <PopoverTrigger asChild>{children}</PopoverTrigger>
      <PopoverContent side={side} align="start" className="w-[340px] p-0">
        <div className="grid gap-3 p-4">
          <div>
            <h3 className="text-title font-semibold leading-snug text-foreground">{e.title || 'Untitled event'}</h3>
            <p className="mt-0.5 text-sub text-muted-foreground">{whenLabel(e)}</p>
          </div>

          {e.meetingUrl && (
            <div className="flex items-center gap-2.5">
              <PlatformIcon platform={platform ?? 'other'} size={28} />
              <div className="min-w-0">
                <p className="text-body font-medium text-foreground">{platform ? platformLabel(platform) : 'Video call'}</p>
                <p className="truncate text-meta text-muted-foreground">{e.meetingUrl.replace(/^https:\/\//, '')}</p>
              </div>
            </div>
          )}

          {guests.length > 0 && (
            <div className="max-h-44 overflow-y-auto rounded-lg bg-muted/50 p-2.5">
              <AttendeeList attendees={e.attendees} />
            </div>
          )}
        </div>

        <div className="flex items-center justify-between gap-2 border-t border-border px-3 py-2.5">
          {e.htmlLink ? (
            <Button size="sm" variant="ghost" onClick={() => system.openUrl(e.htmlLink!).catch(() => {})}>
              <ExternalLink /> Open in Google Calendar
            </Button>
          ) : (
            <span />
          )}
          {!e.allDay && !ended && (
            <Button
              size="sm"
              onClick={() => {
                if (e.meetingUrl) system.openUrl(e.meetingUrl).catch(() => {})
                recordThis()
              }}
            >
              {e.meetingUrl ? 'Join and record' : 'Record'}
            </Button>
          )}
        </div>
      </PopoverContent>
    </Popover>
  )
}
