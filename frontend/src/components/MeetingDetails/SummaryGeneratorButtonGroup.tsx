"use client";

import { ModelConfig, ModelSettingsModal } from '@/components/ModelSettingsModal';
import {
  Dialog,
  DialogContent,
  DialogTitle,
} from "@/components/ui-legacy/dialog"
import { VisuallyHidden } from "@/components/ui-legacy/visually-hidden"
import { Button } from '@/components/ui/button';
import { Tooltip } from '@/components/ui/tooltip';
import {
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuSeparator,
} from '@/components/ui/dropdown-menu';
import { Sparkles, Settings, Square } from 'lucide-react';
import Analytics from '@/lib/analytics';
import { useState, useEffect, ReactNode } from 'react';
import { MoreMenu } from './PanelHeader';

interface SummaryGeneratorButtonGroupProps {
  modelConfig: ModelConfig;
  setModelConfig: (config: ModelConfig | ((prev: ModelConfig) => ModelConfig)) => void;
  onSaveModelConfig: (config?: ModelConfig) => Promise<void>;
  onGenerateSummary: (customPrompt: string) => Promise<void>;
  onStopGeneration: () => void;
  customPrompt: string;
  summaryStatus: 'idle' | 'processing' | 'summarizing' | 'regenerating' | 'completed' | 'error';
  availableTemplates: Array<{ id: string, name: string, description: string }>;
  selectedTemplate: string;
  onTemplateSelect: (templateId: string, templateName: string) => void;
  hasTranscripts?: boolean;
  hasSummary?: boolean;
  isModelConfigLoading?: boolean;
  onOpenModelSettings?: (openFn: () => void) => void;
  /** Icon actions shown between Generate and the "more" menu. */
  children?: ReactNode;
}

// AIWAH: Generate is the one labelled action; AI model and template live in the "more" menu.
export function SummaryGeneratorButtonGroup({
  modelConfig,
  setModelConfig,
  onSaveModelConfig,
  onGenerateSummary,
  onStopGeneration,
  customPrompt,
  summaryStatus,
  availableTemplates,
  selectedTemplate,
  onTemplateSelect,
  hasTranscripts = true,
  hasSummary = false,
  isModelConfigLoading = false,
  onOpenModelSettings,
  children,
}: SummaryGeneratorButtonGroupProps) {
  const [settingsDialogOpen, setSettingsDialogOpen] = useState(false);

  // Expose the function to open the modal via callback registration
  useEffect(() => {
    if (onOpenModelSettings) {
      onOpenModelSettings(() => setSettingsDialogOpen(true));
    }
  }, [onOpenModelSettings]);

  if (!hasTranscripts) {
    return <>{children}</>;
  }

  const isGenerating = summaryStatus === 'processing' || summaryStatus === 'summarizing' || summaryStatus === 'regenerating';
  const generateLabel = hasSummary ? 'Regenerate summary' : 'Generate summary';

  return (
    <>
      {isGenerating ? (
        <Tooltip label="Stop summary generation">
          <Button
            variant="outline"
            size="sm"
            onClick={() => {
              Analytics.trackButtonClick('stop_summary_generation', 'meeting_details');
              onStopGeneration();
            }}
          >
            <Square size={14} fill="currentColor" />
            <span className="sr-only @[24rem]:not-sr-only">Stop</span>
          </Button>
        </Tooltip>
      ) : (
        <Tooltip label={isModelConfigLoading ? 'Loading model configuration…' : generateLabel}>
          <Button
            variant={hasSummary ? 'outline' : 'primary'}
            size="sm"
            loading={isModelConfigLoading}
            onClick={() => {
              Analytics.trackButtonClick('generate_summary', 'meeting_details');
              void onGenerateSummary(customPrompt);
            }}
            disabled={isModelConfigLoading}
          >
            {!isModelConfigLoading && <Sparkles />}
            <span className="sr-only @[24rem]:not-sr-only">{generateLabel}</span>
          </Button>
        </Tooltip>
      )}

      {children}

      <MoreMenu>
        <DropdownMenuItem onSelect={() => setSettingsDialogOpen(true)}>
          <Settings />
          AI model
        </DropdownMenuItem>
        {availableTemplates.length > 0 && (
          <>
            <DropdownMenuSeparator />
            <DropdownMenuLabel>Summary template</DropdownMenuLabel>
            <DropdownMenuRadioGroup
              value={selectedTemplate}
              onValueChange={(id) => {
                const template = availableTemplates.find((t) => t.id === id);
                if (template) onTemplateSelect(template.id, template.name);
              }}
            >
              {availableTemplates.map((template) => (
                <DropdownMenuRadioItem key={template.id} value={template.id} title={template.description}>
                  {template.name}
                </DropdownMenuRadioItem>
              ))}
            </DropdownMenuRadioGroup>
          </>
        )}
      </MoreMenu>

      <Dialog open={settingsDialogOpen} onOpenChange={setSettingsDialogOpen}>
        <DialogContent
          aria-describedby={undefined}
        >
          <VisuallyHidden>
            <DialogTitle>Model Settings</DialogTitle>
          </VisuallyHidden>
          <ModelSettingsModal
            onSave={async (config) => {
              await onSaveModelConfig(config);
              setSettingsDialogOpen(false);
            }}
            modelConfig={modelConfig}
            setModelConfig={setModelConfig}
            skipInitialFetch={true}
            layout="dialog"
          />
        </DialogContent>
      </Dialog>
    </>
  );
}
