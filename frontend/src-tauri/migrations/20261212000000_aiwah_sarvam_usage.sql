-- AIWAH: local usage of each compiled-in Sarvam key (Sarvam has no usage API). Keyed by the
-- last four characters of the key; the key itself is never stored.
CREATE TABLE IF NOT EXISTS aiwah_sarvam_usage (
    key_tail TEXT PRIMARY KEY,
    total_seconds REAL NOT NULL DEFAULT 0,
    month TEXT NOT NULL DEFAULT '',
    month_seconds REAL NOT NULL DEFAULT 0,
    requests INTEGER NOT NULL DEFAULT 0,
    last_status TEXT,
    last_at TEXT
);
