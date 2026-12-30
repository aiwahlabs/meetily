import { describe, expect, test } from 'bun:test';
import {
  type InterruptedRecording,
  audioLength,
  isRecordingEntry,
  recordingFolder,
  recoveryList,
} from '../../src/lib/aiwah/interruptedRecordings';

const NOW = Date.UTC(2026, 0, 15, 12);
const MINUTE = 60_000;

const onDisk = (over: Partial<InterruptedRecording> = {}): InterruptedRecording => ({
  folderPath: '/recordings/Sample call',
  title: 'Sample call',
  startedAt: NOW - 50 * MINUTE,
  endedAt: NOW - 11 * MINUTE,
  durationSeconds: 2340,
  finished: false,
  ...over,
});

const stored = (over: Record<string, unknown> = {}) => ({
  meetingId: 'meeting-1',
  title: 'Stored call',
  startTime: NOW - 30 * MINUTE,
  lastUpdated: NOW - 20 * MINUTE,
  transcriptCount: 4,
  savedToSQLite: false,
  ...over,
});

describe('recovery list', () => {
  test('offers a cut-off recording that has no transcripts yet', () => {
    const [entry] = recoveryList([], [onDisk()], NOW);
    expect(isRecordingEntry(entry.meetingId)).toBe(true);
    expect(recordingFolder(entry.meetingId)).toBe('/recordings/Sample call');
    expect(entry.startTime).toBe(NOW - 50 * MINUTE);
    expect(entry.recording?.durationSeconds).toBe(2340);
  });

  test('does not list a finished recording, which is saved without asking', () => {
    expect(recoveryList([], [onDisk({ finished: true })], NOW)).toEqual([]);
  });

  test('ignores a stored entry without transcripts', () => {
    expect(recoveryList([stored({ transcriptCount: 0 })], [], NOW)).toEqual([]);
  });

  test('shows one entry when the folder is both stored and on disk', () => {
    const list = recoveryList([stored({ folderPath: '/recordings/Sample call' })], [onDisk()], NOW);
    expect(list).toHaveLength(1);
    expect(isRecordingEntry(list[0].meetingId)).toBe(true);
  });

  test('keeps older stored transcripts for seven days, newest first', () => {
    const week = 7 * 24 * 60 * MINUTE;
    const list = recoveryList(
      [stored(), stored({ meetingId: 'old', lastUpdated: NOW - week - 1 })],
      [onDisk()],
      NOW,
    );
    expect(list.map(m => m.title)).toEqual(['Sample call', 'Stored call']);
  });
});

describe('audio length', () => {
  test('reads in minutes', () => {
    expect(audioLength(2340)).toBe('About 39 min of audio');
    expect(audioLength(20)).toBe('Under a minute of audio');
  });
});
