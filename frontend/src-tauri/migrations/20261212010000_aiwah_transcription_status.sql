-- AIWAH: where each meeting's post-call transcription stands, so a failure (or a run cut short
-- by closing the app) still shows a Retry on the meeting page after a restart.
-- state: running | done | failed
CREATE TABLE IF NOT EXISTS aiwah_transcription_status (
    meeting_id TEXT PRIMARY KEY,
    state TEXT NOT NULL,
    message TEXT,
    updated_at TEXT NOT NULL
);
