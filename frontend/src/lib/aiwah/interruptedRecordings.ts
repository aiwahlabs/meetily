// AIWAH: recordings cut off by a quit, kill or crash, found on disk by the Rust side
// (audio/recovery.rs). They join the recovery list next to the older browser-stored entries.

import type { MeetingMetadata } from '@/services/indexedDBService';

export interface InterruptedRecording {
  folderPath: string;
  title: string;
  startedAt: number; // Unix ms
  endedAt: number;
  durationSeconds: number;
  /** Stopped properly (Quit) and only not saved: recovered without asking. */
  finished: boolean;
}

export interface RecoveredRecording {
  meetingId: string;
  title: string;
  /** Some audio could not be read; the original files were kept. */
  partial: boolean;
}

const PREFIX = 'recording:';

export const isRecordingEntry = (meetingId: string) => meetingId.startsWith(PREFIX);

export const recordingFolder = (meetingId: string) => meetingId.slice(PREFIX.length);

/** Browser-stored entries older than this are not offered. */
const STORED_RETENTION_MS = 7 * 24 * 60 * 60 * 1000;
/** Skips the meeting of a recording that has only just stopped. */
const STORED_SETTLE_MS = 2000;

/**
 * The recovery list. A stored entry is only useful with transcripts (none are written during a call
 * any more); where the same folder is also on disk, the disk entry wins.
 */
export function recoveryList(
  stored: MeetingMetadata[],
  onDisk: InterruptedRecording[],
  now = Date.now(),
): MeetingMetadata[] {
  const folders = new Set(onDisk.map(r => r.folderPath));
  const fromDisk: MeetingMetadata[] = onDisk
    .filter(r => !r.finished)
    .map(r => ({
      meetingId: PREFIX + r.folderPath,
      title: r.title,
      startTime: r.startedAt,
      lastUpdated: r.endedAt,
      transcriptCount: 0,
      savedToSQLite: false,
      folderPath: r.folderPath,
      recording: { durationSeconds: r.durationSeconds },
    }));
  const fromStore = stored.filter(m =>
    m.transcriptCount > 0 &&
    m.lastUpdated > now - STORED_RETENTION_MS &&
    m.lastUpdated < now - STORED_SETTLE_MS &&
    !(m.folderPath && folders.has(m.folderPath)));
  return [...fromDisk, ...fromStore].sort((a, b) => b.lastUpdated - a.lastUpdated);
}

export const audioLength = (seconds: number) =>
  seconds < 60 ? 'Under a minute of audio' : `About ${Math.round(seconds / 60)} min of audio`;
