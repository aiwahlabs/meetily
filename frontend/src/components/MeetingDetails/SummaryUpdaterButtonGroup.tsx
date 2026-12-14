"use client";

import { Copy, Save, Loader2 } from 'lucide-react';
import Analytics from '@/lib/analytics';
import { ToolbarButton } from './PanelHeader';

interface SummaryUpdaterButtonGroupProps {
  isSaving: boolean;
  isDirty: boolean;
  onSave: () => Promise<void>;
  onCopy: () => Promise<void>;
}

// AIWAH: quiet icon actions; Save is highlighted only while there are unsaved edits.
export function SummaryUpdaterButtonGroup({
  isSaving,
  isDirty,
  onSave,
  onCopy,
}: SummaryUpdaterButtonGroupProps) {
  return (
    <>
      <ToolbarButton
        label={isSaving ? 'Saving' : 'Save changes'}
        variant={isDirty ? 'secondary' : 'ghost'}
        disabled={isSaving}
        onClick={() => {
          Analytics.trackButtonClick('save_changes', 'meeting_details');
          void onSave();
        }}
      >
        {isSaving ? <Loader2 className="motion-safe:animate-spin" /> : <Save />}
      </ToolbarButton>
      <ToolbarButton
        label="Copy summary"
        onClick={() => {
          Analytics.trackButtonClick('copy_summary', 'meeting_details');
          void onCopy();
        }}
      >
        <Copy />
      </ToolbarButton>
    </>
  );
}
