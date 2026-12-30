// AIWAH: the one bar every top-right pop-up is drawn on: our mark, two lines of text, then
// the actions. The recording control is the same surface, smaller.

import { cn } from "@/lib/utils"

/** Surface shared by every pop-up. Each window adds its own shadow, sized to its margin. */
export const POPUP_SURFACE = "relative rounded-full border border-border bg-card text-foreground"

/** The Aiwah mark, as an SVG so it stays sharp on every screen. */
export function PopupMark({ className }: { className?: string }) {
  return (
    <img
      src="/aiwah-mark.svg"
      alt="Aiwah Minutes"
      draggable={false}
      className={cn("w-[30px] shrink-0", className)}
    />
  )
}

export function PopupCard({
  title,
  subtitle,
  actions,
  role = "status",
  label,
}: {
  title: string
  subtitle?: string | null
  actions?: React.ReactNode
  role?: "status" | "dialog"
  label?: string
}) {
  return (
    <div
      className={cn(POPUP_SURFACE, "flex h-16 w-max min-w-[320px] max-w-[520px] items-center gap-3.5 pl-5 pr-3 shadow-float")}
      role={role}
      aria-label={label}
    >
      <PopupMark />
      <div className="min-w-0 flex-1 pr-2">
        <p className="truncate text-body font-medium leading-tight">{title}</p>
        {subtitle && (
          <p className="mt-1 truncate text-meta leading-tight text-muted-foreground" title={subtitle}>
            {subtitle}
          </p>
        )}
      </div>
      {actions && <div className="flex shrink-0 items-center gap-1">{actions}</div>}
    </div>
  )
}
