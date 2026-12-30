'use client'

// AIWAH: meetings grouped by day, laid out like the home "Coming up" card. Row = platform
// tile, title, time and length, who was invited, and whether it is in HQ. The arrow opens
// the guest list; the menu renames, moves, retypes or deletes.

import { useMemo, useState } from 'react'
import { ChevronDown, MoreHorizontal, Pencil, Trash2 } from 'lucide-react'
import {
  MEETING_TYPES,
  PLATFORMS,
  type EventAttendee,
  type HqLink,
  type MeetingType,
  type Platform,
} from '@/lib/aiwah/api'
import { PlatformIcon } from '@/components/aiwah/PlatformIcon'
import { AttendeeList } from '@/components/aiwah/calendar/ScheduleList'
import { clock } from '@/components/aiwah/calendar/layout'
import { Avatar } from '@/components/ui/avatar'
import { Badge } from '@/components/ui/badge'
import { IconButton } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { ConfirmDialog } from '@/components/ui/dialog'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu'
import { cn } from '@/lib/utils'

export type HqState =
  | { state: 'added'; link?: HqLink }
  | { state: 'waiting' }
  | { state: 'failed'; reason: string | null }
  | { state: 'absent' }

export interface MeetingRow {
  id: string
  title: string
  /** When the recording began, ISO 8601. */
  startedAt?: string
  durationSeconds?: number | null
  platform: Platform
  meetingType?: MeetingType
  attendees: EventAttendee[]
  hq: HqState
}

interface Props {
  items: MeetingRow[]
  onOpen: (id: string) => void
  onRename: (id: string, title: string) => void | Promise<void>
  onDelete: (id: string) => void | Promise<void>
  onMovePlatform: (id: string, platform: Platform) => void | Promise<void>
  onSetType: (id: string, type: MeetingType) => void | Promise<void>
}

const DAY = 86_400_000

const midnight = (d: Date) => new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime()

function dayHeading(d: Date, now: Date) {
  const base = d.toLocaleDateString([], {
    weekday: 'long',
    day: 'numeric',
    month: 'short',
    year: d.getFullYear() === now.getFullYear() ? undefined : 'numeric',
  })
  // Rounded, so a 23 or 25 hour day still counts as one.
  const ago = Math.round((midnight(now) - midnight(d)) / DAY)
  if (ago === 0) return `Today · ${base}`
  if (ago === 1) return `Yesterday · ${base}`
  return base
}

function timeRange(m: MeetingRow) {
  if (!m.startedAt) return null
  const start = new Date(m.startedAt)
  if (!m.durationSeconds) return clock(start)
  return `${clock(start)} – ${clock(new Date(start.getTime() + m.durationSeconds * 1000))}`
}

function length(seconds: number | null | undefined) {
  if (!seconds) return null
  return seconds < 60 ? 'Under 1 min' : `${Math.round(seconds / 60)} min`
}

/** Everyone invited apart from you and meeting rooms. Teammates without a name on the
 *  invite go by the first part of their address, outsiders by the whole address. */
function guests(attendees: EventAttendee[]) {
  const ownDomain = attendees.find((a) => a.isSelf)?.email.split('@')[1]
  return attendees
    .filter((a) => !a.isSelf && !a.email.endsWith('resource.calendar.google.com'))
    .map((a) => {
      if (a.name) return { email: a.email, name: a.name }
      const [local, domain] = a.email.split('@')
      const teammate = domain && domain === ownDomain
      return { email: a.email, name: teammate ? local.charAt(0).toUpperCase() + local.slice(1) : a.email }
    })
}

function HqColumn({ hq }: { hq: HqState }) {
  if (hq.state === 'added') {
    const under = hq.link
      ? [hq.link.project, hq.link.lead && `Lead · ${hq.link.lead}`].filter(Boolean)
      : null
    return (
      <>
        <Badge tone="success" size="sm" dot>
          In HQ
        </Badge>
        {under &&
          (under.length > 0 ? under : ['No project']).map((line) => (
            <span key={line as string} title={line as string} className="max-w-full truncate text-meta text-muted-foreground">
              {line}
            </span>
          ))}
      </>
    )
  }
  if (hq.state === 'waiting') {
    return (
      <Badge tone="warning" size="sm" dot>
        Waiting for HQ
      </Badge>
    )
  }
  const noTranscript = hq.state === 'failed' && !!hq.reason?.includes('no transcript')
  if (hq.state === 'failed' && !noTranscript) {
    return (
      <Badge tone="destructive" size="sm" dot title={hq.reason ?? undefined}>
        Upload failed
      </Badge>
    )
  }
  return (
    <>
      <Badge tone="outline" size="sm">
        Not in HQ
      </Badge>
      {noTranscript && <span className="text-meta text-muted-foreground">No transcript</span>}
    </>
  )
}

export function MeetingList({ items, onOpen, onRename, onDelete, onMovePlatform, onSetType }: Props) {
  const [renaming, setRenaming] = useState<string | null>(null)
  const [draft, setDraft] = useState('')
  const [deleting, setDeleting] = useState<MeetingRow | null>(null)
  const [expanded, setExpanded] = useState<string | null>(null)

  const groups = useMemo(() => {
    const now = new Date()
    const by = new Map<string, MeetingRow[]>()
    for (const m of [...items].sort((a, b) => +new Date(b.startedAt ?? 0) - +new Date(a.startedAt ?? 0))) {
      const k = m.startedAt ? dayHeading(new Date(m.startedAt), now) : 'No date'
      by.set(k, [...(by.get(k) ?? []), m])
    }
    return [...by].map(([label, rows]) => ({ label, items: rows }))
  }, [items])

  const commit = (m: MeetingRow) => {
    const next = draft.trim()
    if (next && next !== m.title) void onRename(m.id, next)
    setRenaming(null)
  }

  return (
    <div className="h-full overflow-y-auto pb-6">
      <div className="rounded-xl border border-border bg-card">
        {groups.map((g, gi) => (
          <section key={g.label} aria-label={g.label}>
            <h2
              className={cn(
                'sticky top-0 z-10 border-b border-border bg-muted px-4 py-1.5 text-meta font-medium text-muted-foreground',
                gi === 0 ? 'rounded-t-xl' : 'border-t',
              )}
            >
              {g.label}
            </h2>
            <ul className="divide-y divide-border">
              {g.items.map((m) => {
                const people = guests(m.attendees)
                const open = expanded === m.id
                const panelId = `guests-${m.id}`
                const type = MEETING_TYPES.find((t) => t.id === m.meetingType)?.label
                return (
                  <li key={m.id} className="group/row px-4 py-3">
                    {renaming === m.id ? (
                      <Input
                        size="sm"
                        autoFocus
                        aria-label="Meeting title"
                        value={draft}
                        onChange={(e) => setDraft(e.target.value)}
                        onFocus={(e) => e.currentTarget.select()}
                        onBlur={() => commit(m)}
                        onKeyDown={(e) => {
                          if (e.key === 'Enter') {
                            e.preventDefault()
                            commit(m)
                          } else if (e.key === 'Escape') {
                            e.preventDefault()
                            setRenaming(null)
                          }
                        }}
                      />
                    ) : (
                      <div className="flex items-center gap-2">
                        <button
                          type="button"
                          onClick={() => onOpen(m.id)}
                          className="flex min-w-0 flex-1 cursor-pointer items-center gap-3 rounded-lg text-left outline-none focus-visible:ring-2 focus-visible:ring-primary/50"
                        >
                          <PlatformIcon platform={m.platform} size={32} />
                          <span className="min-w-0 flex-1">
                            <span className="block truncate text-body font-medium text-foreground group-hover/row:text-primary">
                              {m.title || 'Untitled meeting'}
                            </span>
                            <span className="block truncate text-meta text-muted-foreground tabular-nums">
                              {[timeRange(m), length(m.durationSeconds), type].filter(Boolean).join(' · ')}
                            </span>
                            <span className="mt-0.5 flex min-w-0 items-center gap-1.5 text-meta text-muted-foreground">
                              {people.length > 0 && (
                                <span aria-hidden className="flex shrink-0 gap-0.5">
                                  {people.slice(0, 3).map((p) => (
                                    <Avatar key={p.email} seed={p.email} name={p.name} size={18} fallback="initials" />
                                  ))}
                                </span>
                              )}
                              <span className="truncate">
                                {people.length > 0
                                  ? people.map((p) => p.name).join(', ')
                                  : m.attendees.length > 0
                                    ? 'Only you invited'
                                    : 'No guest list'}
                              </span>
                            </span>
                          </span>
                          <span className="flex w-28 shrink-0 flex-col items-end gap-1 text-right lg:w-48">
                            <HqColumn hq={m.hq} />
                          </span>
                        </button>
                        {m.attendees.length > 0 ? (
                          <IconButton
                            label={`${open ? 'Hide' : 'Show'} guests for ${m.title}`}
                            variant="ghost"
                            size="sm"
                            aria-expanded={open}
                            aria-controls={panelId}
                            onClick={() => setExpanded(open ? null : m.id)}
                            className="text-muted-foreground"
                          >
                            <ChevronDown className={cn('transition-transform duration-150', open && 'rotate-180')} />
                          </IconButton>
                        ) : (
                          <span aria-hidden className="w-8 shrink-0" />
                        )}
                        <DropdownMenu>
                          <DropdownMenuTrigger asChild>
                            <IconButton
                              label={`Options for ${m.title}`}
                              variant="ghost"
                              size="sm"
                              className={cn(
                                'text-muted-foreground opacity-0 transition-opacity',
                                'group-hover/row:opacity-100 focus-visible:opacity-100 data-[state=open]:opacity-100 [@media(hover:none)]:opacity-100',
                              )}
                            >
                              <MoreHorizontal />
                            </IconButton>
                          </DropdownMenuTrigger>
                          <DropdownMenuContent align="end" className="min-w-[190px]">
                            <DropdownMenuItem
                              onSelect={() => {
                                setDraft(m.title)
                                setRenaming(m.id)
                              }}
                            >
                              <Pencil />
                              Rename
                            </DropdownMenuItem>
                            <DropdownMenuSub>
                              <DropdownMenuSubTrigger>Move to folder</DropdownMenuSubTrigger>
                              <DropdownMenuSubContent>
                                {PLATFORMS.map((p) => (
                                  <DropdownMenuItem key={p.id} onSelect={() => void onMovePlatform(m.id, p.id)}>
                                    {p.label}
                                  </DropdownMenuItem>
                                ))}
                              </DropdownMenuSubContent>
                            </DropdownMenuSub>
                            <DropdownMenuSub>
                              <DropdownMenuSubTrigger>Meeting type</DropdownMenuSubTrigger>
                              <DropdownMenuSubContent>
                                {MEETING_TYPES.map((t) => (
                                  <DropdownMenuItem key={t.id} onSelect={() => void onSetType(m.id, t.id)}>
                                    {t.label}
                                  </DropdownMenuItem>
                                ))}
                              </DropdownMenuSubContent>
                            </DropdownMenuSub>
                            <DropdownMenuSeparator />
                            <DropdownMenuItem danger onSelect={() => setDeleting(m)}>
                              <Trash2 />
                              Delete
                            </DropdownMenuItem>
                          </DropdownMenuContent>
                        </DropdownMenu>
                      </div>
                    )}
                    {open && (
                      <div id={panelId} className="mt-3 ml-11 rounded-lg bg-muted/50 p-3">
                        <AttendeeList attendees={m.attendees} />
                      </div>
                    )}
                  </li>
                )
              })}
            </ul>
          </section>
        ))}
      </div>

      <ConfirmDialog
        open={deleting !== null}
        onOpenChange={(o) => {
          if (!o) setDeleting(null)
        }}
        title="Delete this meeting?"
        description={deleting ? `“${deleting.title}” and its transcript and notes will be removed. This can't be undone.` : undefined}
        actionLabel="Delete meeting"
        onConfirm={async () => {
          if (deleting) await onDelete(deleting.id)
        }}
      />
    </div>
  )
}
