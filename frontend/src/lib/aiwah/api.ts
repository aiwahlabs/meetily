// AIWAH: typed bridge to the Rust side of the Aiwah Minutes features
// (src-tauri/src/autorec/*, src-tauri/src/hq/*). Every Aiwah screen talks to
// the backend through this file, so the contract lives in one place.

import { invoke } from "@tauri-apps/api/core"
import { listen, type UnlistenFn } from "@tauri-apps/api/event"

// ── Account (Google sign-in, restricted to the company domain) ────────────────

export const ALLOWED_DOMAIN = "aiwahlabs.com"

export interface AccountStatus {
  signedIn: boolean
  email: string | null
  name: string | null
  /** Google profile photo URL, if any. */
  picture: string | null
  /** The signed-in email belongs to ALLOWED_DOMAIN. */
  domainOk: boolean
  /** A Google OAuth client is built in (or configured). False = sign-in cannot work yet. */
  hasClientId: boolean
}

export const account = {
  status: () => invoke<AccountStatus>("account_status"),
  /** Opens the browser for Google sign-in and waits (up to 5 min). Rejects with a
   *  user-facing message, e.g. "Use your @aiwahlabs.com Google account". */
  signIn: () => invoke<AccountStatus>("account_sign_in"),
  signOut: () => invoke<AccountStatus>("account_sign_out"),
}

// ── Calendar (same Google sign-in, read-only) ─────────────────────────────────

export interface EventAttendee {
  email: string
  name: string | null
  isSelf: boolean
  /** Google's answer to the invite. */
  response?: "accepted" | "declined" | "tentative" | "needsAction" | null
  isOrganizer?: boolean
  optional?: boolean
}

export interface CalendarEvent {
  id: string
  title: string
  /** ISO 8601 */
  start: string
  end: string
  meetingUrl: string | null
  attendees: EventAttendee[]
  organizerEmail: string | null
  selfResponse: string | null
  description: string | null
  /** All-day event: start/end are UTC midnight of the first day and the day after the last. */
  allDay?: boolean
  /** Opens the event in Google Calendar. */
  htmlLink?: string | null
}

export const calendar = {
  upcoming: (hoursAhead = 24) => invoke<CalendarEvent[]>("calendar_list_events", { hoursAhead }),
  /** Timed and all-day events between two instants (up to 100 days). */
  range: (start: Date, end: Date) =>
    invoke<CalendarEvent[]>("calendar_list_range", { start: start.toISOString(), end: end.toISOString() }),
}

// ── Call detection / auto-record settings ─────────────────────────────────────

export interface AutoRecSettings {
  /** Ask with a pop-up when another app starts a call (mic turns on). */
  promptOnMic: boolean
  /** Pop-up 1 minute before a calendar meeting with a video link. */
  notifyCalendar: boolean
  /** Start recording a Google Meet calendar meeting without asking. Off by default. */
  autoRecordCalendar: boolean
  autoRecordMeet: boolean
  /** Stop as soon as the call ends (its app lets go of the microphone, or its Meet tab is gone). */
  autoStop: boolean
  /** Small "Recording" pill while recording, when Aiwah Minutes is not in front. */
  showRecordingPill: boolean
  /** Remind to tell participants the call is recorded. */
  consentReminder: boolean
  /** Delete the local audio once the meeting is in HQ. */
  deleteAudioAfterSync: boolean
  /** Comma-separated app/platform names that never get a pop-up (e.g. "WhatsApp, Discord"). */
  excludedApps: string
  /** Comma-separated words; calendar events with these in the title are ignored. */
  excludedKeywords: string
  /** Launch quietly in the tray at sign-in, so calls are detected. */
  startAtLogin: boolean
  /** Start at login was switched on once for installs from before 0.8.3. */
  loginStartDefaultApplied: boolean
  gemma4SwitchDone: boolean
  /** After a meeting, detect English vs an Indian language (needs the language-detection model). */
  detectLanguage: boolean
  /** Indian languages this person speaks in meetings, e.g. ["ml", "ta"]. They go to Sarvam. */
  indicLanguages: string[]
  /** Write the summary on its own once a call's transcript is ready (follows the auto-summary switch). */
  autoSummary: boolean
}

export const autorec = {
  getSettings: () => invoke<AutoRecSettings>("autorec_get_settings"),
  saveSettings: (settings: AutoRecSettings) => invoke<AutoRecSettings>("autorec_save_settings", { settings }),
  detectNow: () => invoke<DetectionReport>("autorec_detect_now"),
  refreshCalendar: () => invoke<void>("autorec_refresh_calendar"),
  /** Record a calendar event with its title, guests and platform ("Join & record"). */
  recordEvent: (eventId: string) => invoke<void>("autorec_record_event", { eventId }),
}

// ── Language routing and speakers ─────────────────────────────────────────────

/** After-call transcription of a saved meeting. Nothing is transcribed during the call. */
export interface RoutingState {
  meetingId: string
  state: "pending" | "detecting" | "transcribing" | "done" | "failed"
  language: string | null
  engine: "cohere" | "sarvam" | "whisper" | "parakeet" | null
  message: string | null
  /** 0-100 while transcribing. */
  progress: number | null
}

export interface TranscriptSpeakers {
  names: { me: string; them: string }
  /** transcript line id -> "me" | "them" */
  sides: Record<string, "me" | "them">
}

export const transcriptInfo = {
  routingState: (meetingId: string) => invoke<RoutingState | null>("aiwah_routing_state", { meetingId }),
  language: (meetingId: string) => invoke<[string | null, string | null]>("aiwah_meeting_language", { meetingId }),
  /** Transcribe the saved audio again after a failure; the summary and HQ sync follow. */
  retry: (meetingId: string) => invoke<void>("aiwah_retry_transcription", { meetingId }),
  speakers: (meetingId: string) => invoke<TranscriptSpeakers>("aiwah_transcript_speakers", { meetingId }),
}

/** Event emitted while a saved meeting is routed / re-transcribed. */
export const ROUTING_EVENT = "aiwah-language-routing"

// ── Indian languages: language-detection model and Sarvam ─────────────────────

export interface IndicPackStatus {
  /** The language-detection model (Whisper base) is on this device. */
  installed: boolean
  bytesOnDisk: number
  /** Download size in bytes (0 when installed). */
  downloadBytes: number
  downloading: boolean
  /** This build has Sarvam keys, so Indian-language meetings can be transcribed. */
  transcriptionReady: boolean
}

export interface SarvamKeyUsage {
  /** "Key 1 · …abcd" */
  label: string
  monthMinutes: number
  totalMinutes: number
  requests: number
  status: "ok" | "no_credits" | "invalid" | "rate_limited" | null
  lastUsed: string | null
  monthCostInr: number
  totalCostInr: number
}

export interface SarvamUsage {
  configured: boolean
  pricePerMinuteInr: number
  keys: SarvamKeyUsage[]
  monthMinutes: number
  totalMinutes: number
  monthCostInr: number
  totalCostInr: number
}

/** Sarvam has no usage API, so the app counts what it sends. */
export const sarvam = {
  usage: () => invoke<SarvamUsage>("aiwah_sarvam_usage"),
}

/** Mirror the "auto summary" switch (stored in the page) so the app can honour it after a call. */
export const setAutoSummary = (enabled: boolean) => invoke<void>("aiwah_set_auto_summary", { enabled })

export const INDIC_LANGUAGES: { code: string; name: string }[] = [
  { code: "ml", name: "Malayalam" },
  { code: "ta", name: "Tamil" },
  { code: "hi", name: "Hindi" },
  { code: "te", name: "Telugu" },
  { code: "kn", name: "Kannada" },
  { code: "bn", name: "Bengali" },
  { code: "mr", name: "Marathi" },
  { code: "gu", name: "Gujarati" },
  { code: "pa", name: "Punjabi" },
  { code: "or", name: "Odia" },
  { code: "as", name: "Assamese" },
  { code: "ur", name: "Urdu" },
]

export const indicPack = {
  status: () => invoke<IndicPackStatus>("indic_pack_status"),
  download: () => invoke<void>("indic_pack_download"),
  cancel: () => invoke<void>("indic_pack_cancel"),
  remove: () => invoke<IndicPackStatus>("indic_pack_delete"),
}

/** Progress event while the language-detection model downloads: { downloaded, total } in bytes. */
export const INDIC_PROGRESS_EVENT = "indic-pack-progress"

export interface DetectedCall {
  platform: Platform
  appName: string
  appId: string
  /** Meet tab title, or the window title the call was recognised from. */
  windowTitle: string | null
  /** "browser tab" | "app window" | "window title" */
  via: string | null
  tabsChecked: boolean
}

export interface BrowserReport {
  browser: string
  tabsReadable: boolean
  windowCount: number
  tabCount: number
  meetTab: string | null
  via: string | null
}

export interface DetectionReport {
  micUsers: { appId: string; displayName: string }[]
  detected: DetectedCall | null
  /** Every app on the microphone, most likely call first. */
  calls: DetectedCall[]
  browsers: BrowserReport[]
  perAppSupported: boolean
}

// ── Platforms and meeting folders ─────────────────────────────────────────────

export type Platform = "google_meet" | "zoom" | "teams" | "slack" | "whatsapp" | "other"

export const PLATFORMS: { id: Platform; label: string }[] = [
  { id: "google_meet", label: "Google Meet" },
  { id: "slack", label: "Slack" },
  { id: "whatsapp", label: "WhatsApp" },
  { id: "zoom", label: "Zoom" },
  { id: "teams", label: "Microsoft Teams" },
  { id: "other", label: "Other" },
]

export type MeetingType = "hiring" | "discovery" | "demo" | "client" | "internal" | "other"

export const MEETING_TYPES: { id: MeetingType; label: string }[] = [
  { id: "hiring", label: "Hiring screen" },
  { id: "discovery", label: "Discovery call" },
  { id: "demo", label: "Demo" },
  { id: "client", label: "Client call" },
  { id: "internal", label: "Internal" },
  { id: "other", label: "Other" },
]

export interface MeetingMeta {
  meetingId: string
  platform: Platform
  meetingType: MeetingType
  source: "manual" | "prompt" | "calendar"
  appName: string | null
  calendarEventId: string | null
  attendees: EventAttendee[]
}

export interface MeetingSummary {
  id: string
  title: string
  /** ISO 8601 */
  created_at?: string
}

/** How long a meeting was recorded for, and when recording began. */
export interface MeetingTiming {
  meetingId: string
  durationSeconds: number | null
  /** ISO 8601. Null for meetings saved before this was kept. */
  startedAt: string | null
}

export const meetings = {
  list: () => invoke<MeetingSummary[]>("api_get_meetings"),
  timings: () => invoke<MeetingTiming[]>("aiwah_meeting_timings"),
  meta: () => invoke<MeetingMeta[]>("autorec_list_meeting_meta"),
  updateMeta: (meetingId: string, patch: { platform?: Platform; meetingType?: MeetingType }) =>
    invoke<void>("autorec_update_meeting_meta", { meetingId, ...patch }),
}

// ── The call pop-up / recording pill window (label "floating") ─────────────────

export type FloatingMode = "hidden" | "prompt" | "starting" | "recording" | "saved" | "update"

export interface FloatingState {
  mode: FloatingMode
  /** prompt only: "calendar" = scheduled meeting about to start (solid accent bar),
   *  "adhoc" = a call was detected from the microphone (dashed accent bar). */
  kind: "calendar" | "adhoc" | null
  /** prompt only: "Meeting detected", "Huddle detected", "Call detected", "Meeting starts in 1 min". */
  headline: string | null
  platform: Platform | null
  platformLabel: string | null
  /** App using the microphone, e.g. "Slack", "Chrome". */
  appName: string | null
  /** Calendar event title or the recording title. */
  title: string | null
  /** prompt (calendar): event start; recording: when recording began. ISO 8601. */
  startsAt: string | null
  startedAt: string | null
  /** prompt only: when the pop-up hides itself (ISO 8601). */
  expiresAt: string | null
  /** prompt (calendar): the video link, for "Join & record". */
  meetingUrl: string | null
  attendeeCount: number
  /** recording only. */
  source: "manual" | "prompt" | "calendar" | null
  consentReminder: boolean
  /** saved only: the meeting that was just saved. */
  meetingId: string | null
}

export type FloatingAction =
  | "record" // start recording the prompted call
  | "join" // calendar prompt: open the meeting link and start recording
  | "dismiss" // not now (until this app releases the mic)
  | "mute_app" // never ask for this app again (adds it to excludedApps)
  | "stop" // stop recording
  | "pause" // pause the recording
  | "resume" // resume a paused recording
  | "open" // bring the main window to front
  | "open_meeting" // saved: open the saved meeting in the main window
  | "update" // update: download the new version and restart when idle

export const floating = {
  state: () => invoke<FloatingState>("autorec_get_floating_state"),
  act: (action: FloatingAction) => invoke<void>("autorec_floating_action", { action }),
  /** Tell the native window how big the content is (CSS px). It stays anchored top-right. */
  resize: (width: number, height: number) => invoke<void>("autorec_floating_resize", { width, height }),
  onState: (cb: (s: FloatingState) => void): Promise<UnlistenFn> =>
    listen<FloatingState>("aiwah-floating-state", (e) => cb(e.payload)),
}

// ── In-app updates (src-tauri/src/autorec/update.rs) ───────────────────────────

export interface AppUpdateState {
  /** The newer version on our update server, or null. */
  version: string | null
  phase: "idle" | "downloading" | "waiting" | "installing" | "failed"
  /** False for builds without an update server (local builds). */
  enabled: boolean
}

export const appUpdate = {
  state: () => invoke<AppUpdateState>("aiwah_update_state"),
  check: () => invoke<AppUpdateState>("aiwah_update_check"),
  install: () => invoke<void>("aiwah_update_install"),
  onState: (cb: (s: AppUpdateState) => void): Promise<UnlistenFn> =>
    listen<AppUpdateState>("aiwah-update", (e) => cb(e.payload)),
}

/** The small recording indicator shown on every screen while recording. */
export interface PillState {
  recording: boolean
  paused: boolean
  startedAt: string | null
}

export const pill = {
  state: () => invoke<PillState>("autorec_pill_state"),
  onState: (cb: (s: PillState) => void): Promise<UnlistenFn> =>
    listen<PillState>("aiwah-pill-state", (e) => cb(e.payload)),
}

// ── HQ ─────────────────────────────────────────────────────────────────────────

export interface HqSettingsView {
  baseUrl: string
  hasApiKey: boolean
  apiKeyHint: string | null
  autoSync: boolean
  defaultProjectId: string | null
  userEmail: string | null
  userName: string | null
}

/** Where a meeting stands in the HQ upload queue. */
export interface HqSyncRecord {
  meetingId: string
  status: "pending" | "synced" | "failed" | "skipped"
  lastError: string | null
}

/** The project and lead an uploaded meeting sits under in HQ. */
export interface HqLink {
  meetingId: string
  project: string | null
  lead: string | null
}

export const hq = {
  syncRecords: () => invoke<HqSyncRecord[]>("hq_get_sync_status"),
  /** Asks HQ, so it takes a moment. A meeting HQ could not answer for is left out. */
  meetingLinks: () => invoke<HqLink[]>("hq_meeting_links"),
  onSyncChange: (cb: () => void): Promise<UnlistenFn> => listen("hq-sync-status", () => cb()),
  getSettings: () => invoke<HqSettingsView>("hq_get_settings"),
  /** apiKey: undefined keeps the stored key, "" clears it. Verifies the key against HQ. */
  saveSettings: (settings: { baseUrl?: string; apiKey?: string; autoSync?: boolean; defaultProjectId?: string }) =>
    invoke<HqSettingsView>("hq_save_settings", { settings }),
  testConnection: () => invoke<{ email: string | null; name: string | null }>("hq_test_connection"),
  syncPending: () => invoke<number>("hq_sync_pending"),
  /** "Combine with teammates' recordings of the same call" (on by default). Off sends every recording as private. */
  getCombineRecordings: () => invoke<boolean>("hq_get_combine_recordings"),
  setCombineRecordings: (enabled: boolean) => invoke<boolean>("hq_set_combine_recordings", { enabled }),
}

// ── System ──────────────────────────────────────────────────────────────────────

export const system = {
  /** Open an https link (e.g. a meeting link) in the default browser. */
  openUrl: (url: string) => invoke<void>("aiwah_open_url", { url }),
}

// ── Helpers ───────────────────────────────────────────────────────────────────

export function platformLabel(p: Platform | string | null | undefined): string {
  return PLATFORMS.find((x) => x.id === p)?.label ?? "Other"
}

export function platformFromUrl(url: string | null | undefined): Platform | null {
  if (!url) return null
  if (url.includes("meet.google.com")) return "google_meet"
  if (url.includes("zoom.us")) return "zoom"
  if (url.includes("teams.microsoft.com") || url.includes("teams.live.com")) return "teams"
  return null
}
