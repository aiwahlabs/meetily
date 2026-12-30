// AIWAH: one look for events in the week and month views.

import type { CalendarEvent } from '@/lib/aiwah/api'
import { cn } from '@/lib/utils'
import { evEnd } from './layout'

/** Teal tint with a left edge; dashed when you have not replied, faded once it is over. */
export function eventClass(e: CalendarEvent, now: number) {
  const over = evEnd(e).getTime() <= now
  return cn(
    'block w-full cursor-pointer rounded-md border-l-[3px] text-foreground outline-none transition-colors',
    'focus-visible:ring-2 focus-visible:ring-primary/60',
    e.allDay ? 'bg-primary/25 hover:bg-primary/35' : 'bg-primary/12 hover:bg-primary/20',
    e.selfResponse === 'needsAction' || e.selfResponse === 'tentative' ? 'border-primary/50' : 'border-primary',
    over && 'opacity-60',
  )
}
