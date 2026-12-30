-- AIWAH: keys that let HQ recognise the same call recorded by several teammates (calendar
-- identity, Meet code, exact recording times), the per-meeting "keep separate" switch, and what
-- HQ answered after the last send. All optional; old rows stay valid.
ALTER TABLE aiwah_meeting_meta ADD COLUMN ical_uid TEXT;
ALTER TABLE aiwah_meeting_meta ADD COLUMN instance_start TEXT;          -- RFC 3339 UTC
ALTER TABLE aiwah_meeting_meta ADD COLUMN conference_code TEXT;         -- Meet code or Zoom id
ALTER TABLE aiwah_meeting_meta ADD COLUMN meeting_url TEXT;
ALTER TABLE aiwah_meeting_meta ADD COLUMN organizer_email TEXT;
ALTER TABLE aiwah_meeting_meta ADD COLUMN recording_started_at TEXT;    -- RFC 3339 UTC, ms
ALTER TABLE aiwah_meeting_meta ADD COLUMN recording_ended_at TEXT;
ALTER TABLE aiwah_meeting_meta ADD COLUMN private INTEGER NOT NULL DEFAULT 0;
ALTER TABLE aiwah_meeting_meta ADD COLUMN hq_recording_id TEXT;
ALTER TABLE aiwah_meeting_meta ADD COLUMN hq_matched INTEGER;           -- NULL = HQ did not say
ALTER TABLE aiwah_meeting_meta ADD COLUMN hq_recordings_count INTEGER;
ALTER TABLE aiwah_meeting_meta ADD COLUMN hq_match_method TEXT;         -- conference | calendar | fuzzy
