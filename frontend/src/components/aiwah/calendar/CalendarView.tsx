'use client'

// AIWAH: the Calendar page body. Week (default), Month and Agenda views of the Google
// Calendar, fetched for whatever range is on screen.

import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useRouter } from 'next/navigation'
import { addDays, addMonths, addWeeks, endOfMonth, format, startOfWeek } from 'date-fns'
import { CalendarDays, ChevronLeft, ChevronRight, RefreshCw } from 'lucide-react'
import { account, calendar, type CalendarEvent } from '@/lib/aiwah/api'
import { Button, IconButton } from '@/components/ui/button'
import { EmptyState } from '@/components/ui/empty-states'
import { SegmentedControl } from '@/components/ui/segmented-control'
import { Skeleton } from '@/components/ui/state'
import { MonthGrid } from './MonthGrid'
import { ScheduleList } from './ScheduleList'
import { WeekGrid } from './WeekGrid'
import { evStart, monthDays, sortEvents, weekStartsOn } from './layout'

type View = 'week' | 'month' | 'agenda'
const VIEWS: { value: View; label: string }[] = [
  { value: 'week', label: 'Week' },
  { value: 'month', label: 'Month' },
  { value: 'agenda', label: 'Agenda' },
]
const VIEW_KEY = 'aiwah-calendar-view'

export function CalendarView({ onRecord }: { onRecord: () => void }) {
  const router = useRouter()
  const [view, setView] = useState<View>('week')
  const [anchor, setAnchor] = useState(() => new Date())
  const [firstDay, setFirstDay] = useState<0 | 1 | 6>(1)
  const [signedIn, setSignedIn] = useState<boolean | null>(null)
  const [events, setEvents] = useState<CalendarEvent[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [loading, setLoading] = useState(false)
  const [now, setNow] = useState(() => Date.now())
  const request = useRef(0)

  useEffect(() => {
    setFirstDay(weekStartsOn())
    try {
      const v = localStorage.getItem(VIEW_KEY)
      if (v === 'week' || v === 'month' || v === 'agenda') setView(v)
    } catch {
      /* ignore */
    }
    account
      .status()
      .then((s) => setSignedIn(s.signedIn))
      .catch(() => setSignedIn(true)) // unknown: let the calendar call report the problem
    const t = setInterval(() => setNow(Date.now()), 60_000)
    return () => clearInterval(t)
  }, [])

  const changeView = (v: View) => {
    setView(v)
    try {
      localStorage.setItem(VIEW_KEY, v)
    } catch {
      /* ignore */
    }
  }

  const weekDays = useMemo(() => {
    const s = startOfWeek(anchor, { weekStartsOn: firstDay })
    return Array.from({ length: 7 }, (_, i) => addDays(s, i))
  }, [anchor, firstDay])

  // Month and Agenda cover the whole grid of the month, so the leading and trailing days fill in.
  const range = useMemo(() => {
    if (view === 'week') return { start: weekDays[0], end: addDays(weekDays[6], 1) }
    const days = monthDays(anchor, firstDay)
    return { start: days[0], end: addDays(days[days.length - 1], 1) }
  }, [view, weekDays, anchor, firstDay])
  const rangeKey = `${+range.start}-${+range.end}`

  const load = useCallback(() => {
    if (!signedIn) return
    const id = ++request.current
    setLoading(true)
    setError(null)
    calendar
      .range(range.start, range.end)
      .then((e) => {
        if (id !== request.current) return
        setEvents(e)
        setNow(Date.now())
      })
      .catch((e) => {
        if (id === request.current) setError(typeof e === 'string' ? e : e instanceof Error ? e.message : 'Could not load the calendar.')
      })
      .finally(() => {
        if (id === request.current) setLoading(false)
      })
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [signedIn, rangeKey])

  useEffect(load, [load])

  const step = (dir: 1 | -1) => setAnchor((a) => (view === 'week' ? addWeeks(a, dir) : addMonths(a, dir)))

  const title =
    view === 'week'
      ? weekDays[0].getMonth() === weekDays[6].getMonth()
        ? `${format(weekDays[0], 'd')} – ${format(weekDays[6], 'd MMMM yyyy')}`
        : `${format(weekDays[0], 'd MMM')} – ${format(weekDays[6], 'd MMM yyyy')}`
      : format(anchor, 'MMMM yyyy')

  const shown = useMemo(() => {
    if (!events) return []
    const sorted = sortEvents(events)
    if (view !== 'agenda') return sorted
    const first = new Date(anchor.getFullYear(), anchor.getMonth(), 1)
    const last = endOfMonth(anchor)
    return sorted.filter((e) => evStart(e) >= first && evStart(e) <= last).sort((a, b) => +evStart(a) - +evStart(b))
  }, [events, view, anchor])

  const toolbar = (
    <div className="flex flex-wrap items-center justify-between gap-3 border-b border-border px-4 py-3">
      <div className="flex items-center gap-2">
        <Button size="sm" variant="outline" onClick={() => setAnchor(new Date())}>
          Today
        </Button>
        <IconButton size="sm" variant="ghost" label="Previous" onClick={() => step(-1)}>
          <ChevronLeft />
        </IconButton>
        <IconButton size="sm" variant="ghost" label="Next" onClick={() => step(1)}>
          <ChevronRight />
        </IconButton>
        <h2 className="ml-1 font-display text-title font-semibold tracking-tight text-foreground" aria-live="polite">
          {title}
        </h2>
      </div>
      <div className="flex items-center gap-2">
        <SegmentedControl label="Calendar view" size="sm" value={view} onChange={changeView} options={VIEWS} />
        <IconButton size="sm" variant="ghost" label="Refresh calendar" onClick={load} disabled={loading || !signedIn}>
          <RefreshCw className={loading ? 'animate-spin' : undefined} />
        </IconButton>
      </div>
    </div>
  )

  let body: React.ReactNode
  if (signedIn === false) {
    body = (
      <EmptyState
        size="sm"
        illustration={<CalendarDays className="size-8 text-muted-foreground" />}
        title="Calendar isn't connected"
        description="Sign in with your Google account to see your meetings here."
        primaryAction={{ label: 'Open settings', onClick: () => router.push('/settings#account') }}
      />
    )
  } else if (error && events === null) {
    body = (
      <EmptyState
        size="sm"
        illustration={<CalendarDays className="size-8 text-muted-foreground" />}
        title="Couldn't load your calendar"
        description={error}
        primaryAction={{ label: 'Try again', onClick: load }}
        secondaryAction={{ label: 'Open settings', onClick: () => router.push('/settings#account') }}
      />
    )
  } else if (signedIn === null || events === null) {
    body = (
      <div className="flex flex-col gap-3 p-4" aria-busy>
        <Skeleton className="h-9 w-full" />
        <Skeleton className="h-9 w-4/5" />
        <Skeleton className="h-9 w-3/5" />
      </div>
    )
  } else if (view === 'week') {
    body = <WeekGrid days={weekDays} events={shown} now={now} onRecord={onRecord} />
  } else if (view === 'month') {
    body = (
      <MonthGrid
        anchor={anchor}
        firstDay={firstDay}
        events={shown}
        now={now}
        onRecord={onRecord}
        onOpenDay={(d) => {
          setAnchor(d)
          changeView('week')
        }}
      />
    )
  } else if (shown.length === 0) {
    body = (
      <EmptyState
        size="sm"
        illustration={<CalendarDays className="size-8 text-muted-foreground" />}
        title="No meetings this month"
        description="Events on your Google Calendar show up here."
      />
    )
  } else {
    body = (
      <div className="min-h-0 flex-1 overflow-y-auto">
        <ScheduleList events={shown} now={now} onRecord={onRecord} />
      </div>
    )
  }

  return (
    <section className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-xl border border-border bg-card" aria-label="Calendar">
      {toolbar}
      {error && events !== null && (
        <p role="alert" className="border-b border-border bg-muted/50 px-4 py-2 text-sub text-muted-foreground">
          Couldn&apos;t refresh: {error}{' '}
          <button type="button" onClick={load} className="font-medium text-foreground underline underline-offset-2">
            Try again
          </button>
        </p>
      )}
      {body}
    </section>
  )
}
