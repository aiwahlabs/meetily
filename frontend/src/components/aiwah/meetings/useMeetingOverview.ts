'use client'

// AIWAH: the facts the Meetings list shows next to each title. Recording lengths and
// upload status are local and quick; project and lead names come from HQ and follow.

import { useEffect, useState } from 'react'
import { hq, meetings, type HqLink, type HqSyncRecord, type MeetingTiming } from '@/lib/aiwah/api'

/** HQ is asked again after this long, or sooner when a new meeting has been uploaded. */
const LINKS_FRESH_MS = 5 * 60_000

// Kept between visits to the page so going back to it does not ask HQ again.
let linkCache: { at: number; links: Record<string, HqLink> } | null = null

function byMeeting<T extends { meetingId: string }>(rows: T[] | null | undefined): Record<string, T> {
  return Object.fromEntries((rows ?? []).map((r) => [r.meetingId, r]))
}

export function useMeetingOverview(refreshKey: unknown) {
  const [timings, setTimings] = useState<Record<string, MeetingTiming>>({})
  const [sync, setSync] = useState<Record<string, HqSyncRecord>>({})
  const [links, setLinks] = useState<Record<string, HqLink>>(() => linkCache?.links ?? {})
  const [syncTick, setSyncTick] = useState(0)

  useEffect(() => {
    let alive = true
    meetings
      .timings()
      .then((rows) => alive && setTimings(byMeeting(rows)))
      .catch((e) => console.warn('Could not read recording lengths', e))
    hq.syncRecords()
      .then((rows) => alive && setSync(byMeeting(rows)))
      .catch((e) => console.warn('Could not read HQ upload status', e))
    return () => {
      alive = false
    }
  }, [refreshKey, syncTick])

  useEffect(() => {
    const unlisten = hq.onSyncChange(() => setSyncTick((n) => n + 1))
    return () => {
      unlisten.then((off) => off()).catch(() => {})
    }
  }, [])

  const uploaded = Object.values(sync)
    .filter((r) => r.status === 'synced')
    .map((r) => r.meetingId)
    .sort()
    .join()

  useEffect(() => {
    if (!uploaded) return
    const cached = linkCache
    const fresh = cached && Date.now() - cached.at < LINKS_FRESH_MS
    if (fresh && uploaded.split(',').every((id) => cached.links[id])) return
    let alive = true
    hq.meetingLinks()
      .then((rows) => {
        linkCache = { at: Date.now(), links: byMeeting(rows) }
        if (alive) setLinks(linkCache.links)
      })
      .catch((e) => console.warn('Could not read HQ projects', e))
    return () => {
      alive = false
    }
  }, [uploaded])

  return { timings, sync, links }
}
