'use client'

// AIWAH: one-time offer on Home to install the small language-detection model, which lets the
// app tell Indian-language meetings (transcribed online by Sarvam, written in English) from
// English ones. Hidden once installed or dismissed ("Not now" is remembered on this device).

import { useEffect, useState } from 'react'
import { Languages } from 'lucide-react'
import { useRouter } from 'next/navigation'
import { Button } from '@/components/ui/button'
import { Progress } from '@/components/ui/progress'
import { DETECTION_MODEL_SIZE, useIndicPack } from '@/components/aiwah/settings/IndianLanguagesSection'

const DISMISS_KEY = 'aiwah.indicPackOffer.dismissed'
const mb = (bytes: number) => `${Math.round(bytes / 1024 ** 2)} MB`

export function IndicPackCard() {
  const router = useRouter()
  const pack = useIndicPack()
  const [dismissed, setDismissed] = useState(true) // hidden until we know

  useEffect(() => {
    try {
      setDismissed(localStorage.getItem(DISMISS_KEY) === '1')
    } catch {
      setDismissed(false)
    }
  }, [])

  const downloading = !!pack.status?.downloading || !!pack.progress
  if (!pack.status || pack.status.installed || !pack.status.transcriptionReady || (dismissed && !downloading)) return null

  const dismiss = () => {
    try {
      localStorage.setItem(DISMISS_KEY, '1')
    } catch {
      /* private window: the card just reappears next time */
    }
    setDismissed(true)
  }

  return (
    <section
      aria-labelledby="indic-offer"
      className="flex items-start gap-3.5 rounded-xl border border-border bg-card p-4"
    >
      <span className="flex size-9 shrink-0 items-center justify-center rounded-lg bg-accent text-primary">
        <Languages className="size-5" aria-hidden />
      </span>
      <div className="min-w-0 flex-1">
        <h2 id="indic-offer" className="text-title font-semibold text-foreground">
          Meetings in Malayalam, Tamil, Hindi and more
        </h2>
        <p className="mt-1 text-body text-muted-foreground">
          After the call, these meetings are transcribed online by Sarvam and written in English. To tell them from
          English meetings on its own, the app needs one small model ({DETECTION_MODEL_SIZE}). You can also choose the
          language yourself for each meeting.
        </p>
        {downloading ? (
          <div className="mt-3 flex max-w-sm flex-col gap-2">
            <Progress
              size="sm"
              label="Downloading"
              value={pack.progress?.total ? pack.progress.downloaded : null}
              max={pack.progress?.total || 1}
              formatValue={(v, max) => `${mb(v)} of ${mb(max)}`}
            />
            <div>
              <Button size="sm" variant="ghost" onClick={pack.cancel}>
                Cancel
              </Button>
            </div>
          </div>
        ) : (
          <div className="mt-3 flex items-center gap-2">
            <Button size="sm" onClick={pack.download}>
              Download
            </Button>
            <Button size="sm" variant="ghost" onClick={dismiss}>
              Not now
            </Button>
            <Button size="sm" variant="ghost" onClick={() => router.push('/settings#indian-languages')}>
              Choose languages
            </Button>
          </div>
        )}
      </div>
    </section>
  )
}
