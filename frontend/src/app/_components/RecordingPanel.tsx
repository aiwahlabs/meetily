import { PermissionWarning } from '@/components/PermissionWarning';
import { useRecordingState } from '@/contexts/RecordingStateContext';
import { usePermissionCheck } from '@/hooks/usePermissionCheck';
import { useIsLinux } from '@/hooks/usePlatform';

/**
 * AIWAH: what the main window shows while a call is being recorded. Nothing is transcribed
 * during the call; the app writes the transcript from the saved audio afterwards, so this is a
 * quiet status instead of a live transcript.
 */
interface RecordingPanelProps {
  /** The recording has stopped and is being finalized or saved. */
  isFinishing: boolean;
}

export function RecordingPanel({ isFinishing }: RecordingPanelProps) {
  const { isRecording, isPaused } = useRecordingState();
  const { checkPermissions, isChecking, hasSystemAudio, hasMicrophone } = usePermissionCheck();
  const isLinux = useIsLinux();

  const live = isRecording && !isFinishing;
  const title = isFinishing ? 'Saving the recording' : isPaused ? 'Recording paused' : 'Recording';
  const detail = isFinishing
    ? 'The transcript appears on the meeting page once the recording is saved.'
    : isPaused
      ? 'Resume when the call carries on. The transcript is written after the call.'
      : 'The transcript is written after the call.';

  return (
    <div className="flex w-full flex-col items-center justify-center bg-white px-6">
      {!isRecording && !isChecking && !isLinux && (
        <div className="mb-6 flex justify-center">
          <PermissionWarning
            hasMicrophone={hasMicrophone}
            hasSystemAudio={hasSystemAudio}
            onRecheck={checkPermissions}
            isRechecking={isChecking}
          />
        </div>
      )}
      <div role="status" aria-live="polite" className="flex max-w-sm flex-col items-center gap-2 text-center">
        <span className="flex items-center gap-2.5">
          {live && !isPaused && <span aria-hidden className="size-2.5 rounded-full bg-red-500" />}
          <span className="font-display text-2xl font-semibold tracking-tight text-foreground">{title}</span>
        </span>
        <p className="text-body text-muted-foreground">{detail}</p>
      </div>
    </div>
  );
}
