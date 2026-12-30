"use client";

// AIWAH: shared header for the two meeting-details panes. Title on the left, quiet icon
// actions on the right, rarely used actions in a "more" menu. Container queries (@) need the
// pane root to be an @container.

import type { ReactNode } from 'react';
import { MoreHorizontal } from 'lucide-react';
import { IconButton, type IconButtonProps } from '@/components/ui/button';
import { Tooltip } from '@/components/ui/tooltip';
import { DropdownMenu, DropdownMenuContent, DropdownMenuTrigger } from '@/components/ui/dropdown-menu';

export function PanelHeader({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div className="flex h-12 shrink-0 items-center gap-1 border-b border-border bg-card px-3">
      <h2 className="mr-auto hidden truncate text-title font-semibold text-foreground md:block">{title}</h2>
      <div className="ml-auto flex items-center gap-1 md:ml-0">{children}</div>
    </div>
  );
}

/** An icon button that names itself in a tooltip. */
export function ToolbarButton({ label, ...props }: IconButtonProps) {
  return (
    <Tooltip label={label}>
      <IconButton size="sm" label={label} {...props} />
    </Tooltip>
  );
}

export function MoreMenu({
  children,
  onOpenChange,
}: {
  children: ReactNode;
  onOpenChange?: (open: boolean) => void;
}) {
  return (
    <DropdownMenu modal={false} onOpenChange={onOpenChange}>
      <Tooltip label="More">
        <DropdownMenuTrigger asChild>
          <IconButton size="sm" label="More actions">
            <MoreHorizontal />
          </IconButton>
        </DropdownMenuTrigger>
      </Tooltip>
      <DropdownMenuContent align="end" className="min-w-[200px]">
        {children}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
