"use client"

// AIWAH: the update the Rust side found (autorec::update), kept live.

import { useEffect, useState } from "react"
import { appUpdate, type AppUpdateState } from "@/lib/aiwah/api"

export function useAppUpdate(): AppUpdateState | null {
  const [state, setState] = useState<AppUpdateState | null>(null)
  useEffect(() => {
    let alive = true
    appUpdate
      .state()
      .then((s) => alive && s && setState(s))
      .catch(() => {})
    const un = appUpdate.onState((s) => alive && setState(s))
    return () => {
      alive = false
      un.then((f) => f()).catch(() => {})
    }
  }, [])
  return state
}

/** What the update button says at each step. */
export function updateLabel(s: AppUpdateState): string {
  if (s.phase === "downloading") return "Downloading update"
  if (s.phase === "waiting") return "Updates after this call"
  if (s.phase === "installing") return "Restarting"
  if (s.phase === "failed") return "Update failed, retry"
  return `Update to ${s.version}`
}
