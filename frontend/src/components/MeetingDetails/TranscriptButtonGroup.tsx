"use client";

import { useState, useCallback } from 'react';
import { Copy, FolderOpen, Maximize2, Minimize2, RefreshCw } from 'lucide-react';
import Analytics from '@/lib/analytics';
import { RetranscribeDialog } from './RetranscribeDialog';
import { useConfig } from '@/contexts/ConfigContext';
import { DropdownMenuItem, DropdownMenuSeparator } from '@/components/ui/dropdown-menu';
import { HqSyncMenuItems, HqSyncStatus, useHqSync } from '@/components/hq/HqSyncButton'; // AIWAH
import { MoreMenu, PanelHeader, ToolbarButton } from './PanelHeader';

interface TranscriptButtonGroupProps {
  transcriptCount: number;
  onCopyTranscript: () => void;
  onOpenMeetingFolder: () => Promise<void>;
  meetingId: string;
  meetingFolderPath?: string | null;
  onRefetchTranscripts?: () => Promise<void>;
  /** AIWAH: transcript shown full width (summary hidden). */
  focused?: boolean;
  onToggleFocus?: () => void;
}

export function TranscriptButtonGroup({
  transcriptCount,
  onCopyTranscript,
  onOpenMeetingFolder,
  meetingId,
  meetingFolderPath,
  onRefetchTranscripts,
  focused = false,
  onToggleFocus,
}: TranscriptButtonGroupProps) {
  const { betaFeatures } = useConfig();
  const [showRetranscribeDialog, setShowRetranscribeDialog] = useState(false);
  const hq = useHqSync(meetingId); // AIWAH
  const canEnhance = betaFeatures.importAndRetranscribe && !!meetingFolderPath;

  const handleRetranscribeComplete = useCallback(async () => {
    // Refetch transcripts to show the updated data
    if (onRefetchTranscripts) {
      await onRefetchTranscripts();
    }
  }, [onRefetchTranscripts]);

  return (
    <>
      <PanelHeader title="Transcript">
        <HqSyncStatus hq={hq} />
        <ToolbarButton
          label="Copy transcript"
          disabled={transcriptCount === 0}
          onClick={() => {
            Analytics.trackButtonClick('copy_transcript', 'meeting_details');
            onCopyTranscript();
          }}
        >
          <Copy />
        </ToolbarButton>
        {onToggleFocus && (
          <ToolbarButton
            label={focused ? 'Show summary' : 'Focus transcript'}
            aria-pressed={focused}
            className="hidden md:inline-flex"
            onClick={() => {
              Analytics.trackButtonClick(focused ? 'unfocus_transcript' : 'focus_transcript', 'meeting_details');
              onToggleFocus();
            }}
          >
            {focused ? <Minimize2 /> : <Maximize2 />}
          </ToolbarButton>
        )}
        <MoreMenu onOpenChange={(open) => { if (open) void hq.loadTargets(); }}>
          <DropdownMenuItem
            onSelect={() => {
              Analytics.trackButtonClick('open_recording_folder', 'meeting_details');
              void onOpenMeetingFolder();
            }}
          >
            <FolderOpen />
            Open recording folder
          </DropdownMenuItem>
          {canEnhance && (
            <DropdownMenuItem
              onSelect={() => {
                Analytics.trackButtonClick('enhance_transcript', 'meeting_details');
                setShowRetranscribeDialog(true);
              }}
            >
              <RefreshCw />
              Enhance transcript
            </DropdownMenuItem>
          )}
          <DropdownMenuSeparator />
          <HqSyncMenuItems hq={hq} />
        </MoreMenu>
      </PanelHeader>

      {canEnhance && meetingFolderPath && (
        <RetranscribeDialog
          open={showRetranscribeDialog}
          onOpenChange={setShowRetranscribeDialog}
          meetingId={meetingId}
          meetingFolderPath={meetingFolderPath}
          onComplete={handleRetranscribeComplete}
        />
      )}
    </>
  );
}
