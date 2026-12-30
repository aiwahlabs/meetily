import React from 'react';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from './ui-legacy/dialog';
import { Button } from './ui-legacy/button';
import { UpdateInfo } from '@/services/updateService';
// AIWAH: the Rust side downloads and installs, and waits for recordings to finish.
import { appUpdate } from '@/lib/aiwah/api';
import { updateLabel, useAppUpdate } from '@/components/aiwah/useAppUpdate';

interface UpdateDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  updateInfo: UpdateInfo | null;
}

export function UpdateDialog({ open, onOpenChange, updateInfo }: UpdateDialogProps) {
  const update = useAppUpdate();
  const phase = update?.phase ?? 'idle';
  const working = phase === 'downloading' || phase === 'waiting' || phase === 'installing';

  if (!updateInfo?.available) {
    return null;
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-[420px]">
        <DialogHeader>
          <DialogTitle>Update available</DialogTitle>
          <DialogDescription>
            {phase === 'failed'
              ? 'The update did not install. Try again.'
              : `Version ${updateInfo.version} is ready. You have ${updateInfo.currentVersion}. The app restarts to finish, never during a recording.`}
          </DialogDescription>
        </DialogHeader>
        <DialogFooter>
          <Button variant="outline" onClick={() => onOpenChange(false)}>
            {working ? 'Close' : 'Later'}
          </Button>
          <Button disabled={working} onClick={() => appUpdate.install()}>
            {working && update ? updateLabel(update) : 'Update now'}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
