'use client'

// AIWAH: follow the after-call transcription of a saved meeting. Nothing is transcribed during
// the call; the app transcribes the audio afterwards (Cohere on this device, or Sarvam for
// Indian languages), writes the summary and syncs to HQ on its own. The meeting page shows the
// progress, reloads the transcript and summary when it finishes, and offers Retry on failure.

import { useCallback, useEffect, useRef, useState } from 'react'
import { listen } from '@tauri-apps/api/event'
import { ROUTING_EVENT, transcriptInfo, type RoutingState } from '@/lib/aiwah/api'

const BUSY = new Set(['pending', 'detecting', 'transcribing'])

export function useLanguageRouting(meetingId: string | undefined, onFinished?: (s: RoutingState) => void) {
  const [state, setState] = useState<RoutingState | null>(null)
  const [checked, setChecked] = useState(false)
  const finishedRef = useRef(onFinished)
  finishedRef.current = onFinished

  useEffect(() => {
    if (!meetingId) return
    let cancelled = false
    let unlisten: (() => void) | undefined
    let wasBusy = false

    const apply = (s: RoutingState | null) => {
      if (cancelled) return
      setState(s)
      if (s && BUSY.has(s.state)) wasBusy = true
      else if (s && wasBusy) {
        wasBusy = false
        finishedRef.current?.(s)
      }
    }

    listen<RoutingState>(ROUTING_EVENT, (e) => {
      if (e.payload.meetingId === meetingId) apply(e.payload)
    })
      .then((u) => {
        if (cancelled) u()
        else unlisten = u
      })
      .catch(() => {})

    transcriptInfo
      .routingState(meetingId)
      .then(apply)
      .catch(() => {})
      .finally(() => !cancelled && setChecked(true))

    return () => {
      cancelled = true
      unlisten?.()
    }
  }, [meetingId])

  const retry = useCallback(async () => {
    if (!meetingId) return
    await transcriptInfo.retry(meetingId)
  }, [meetingId])

  const busy = !!state && BUSY.has(state.state)
  return { state, busy, failed: state?.state === 'failed', ready: checked && !busy, retry }
}
