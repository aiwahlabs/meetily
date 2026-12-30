"use client"

// AIWAH: change the profile picture: a style, an uploaded photo, or the Google photo again.
// Saved on this computer only (see lib/aiwah/avatar.ts).

import { useEffect, useRef, useState, type PointerEvent } from "react"
import { Check, Upload } from "lucide-react"
import { toast } from "sonner"
import { Avatar } from "@/components/ui/avatar"
import { Button } from "@/components/ui/button"
import { Dialog, DialogContent, DialogFooter } from "@/components/ui/dialog"
import {
  AVATAR_PRESETS,
  centreCrop,
  clampCrop,
  cropSide,
  cropToDataUrl,
  decodeImage,
  drawCrop,
  initialsOf,
  presetSrc,
  resolveAvatarSrc,
  saveAvatarChoice,
  useAvatarChoice,
  type AvatarOwner,
  type Crop,
} from "@/lib/aiwah/avatar"
import { cn } from "@/lib/utils"

const PREVIEW = 232

function Cropper({ img, onCancel, onUse }: { img: HTMLImageElement; onCancel: () => void; onUse: (c: Crop) => void }) {
  const canvas = useRef<HTMLCanvasElement>(null)
  const drag = useRef<{ x: number; y: number; crop: Crop } | null>(null)
  const [crop, setCrop] = useState<Crop>(() => centreCrop(img))

  useEffect(() => {
    if (canvas.current) drawCrop(canvas.current, img, crop)
  }, [img, crop])

  const down = (e: PointerEvent<HTMLCanvasElement>) => {
    e.currentTarget.setPointerCapture(e.pointerId)
    drag.current = { x: e.clientX, y: e.clientY, crop }
  }
  const move = (e: PointerEvent<HTMLCanvasElement>) => {
    const d = drag.current
    if (!d) return
    const k = cropSide(img, d.crop.zoom) / PREVIEW // source pixels per screen pixel
    setCrop(clampCrop(img, { ...d.crop, cx: d.crop.cx - (e.clientX - d.x) * k, cy: d.crop.cy - (e.clientY - d.y) * k }))
  }

  return (
    <div className="grid justify-items-center gap-4">
      <div className="overflow-hidden rounded-full ring-1 ring-border" style={{ width: PREVIEW, height: PREVIEW }}>
        <canvas
          ref={canvas}
          width={PREVIEW * 2}
          height={PREVIEW * 2}
          style={{ width: PREVIEW, height: PREVIEW }}
          className="cursor-grab touch-none active:cursor-grabbing"
          onPointerDown={down}
          onPointerMove={move}
          onPointerUp={() => (drag.current = null)}
          onPointerCancel={() => (drag.current = null)}
          aria-label="Drag to position your photo"
        />
      </div>
      <label className="flex w-full max-w-[232px] items-center gap-3 text-meta text-muted-foreground">
        Zoom
        <input
          type="range"
          min={1}
          max={4}
          step={0.01}
          value={crop.zoom}
          onChange={(e) => setCrop((c) => clampCrop(img, { ...c, zoom: Number(e.target.value) }))}
          className="h-1 flex-1 cursor-pointer accent-primary"
        />
      </label>
      <p className="text-meta text-muted-foreground">Drag to move the photo.</p>
      <DialogFooter className="w-full">
        <Button variant="ghost" onClick={onCancel}>
          Back
        </Button>
        <Button onClick={() => onUse(crop)}>Use this photo</Button>
      </DialogFooter>
    </div>
  )
}

export function AvatarEditor({
  open,
  onOpenChange,
  owner,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  owner: AvatarOwner
}) {
  const choice = useAvatarChoice(owner.email)
  const fileInput = useRef<HTMLInputElement>(null)
  const [img, setImg] = useState<HTMLImageElement | null>(null)
  const initials = initialsOf(owner.name, owner.email)
  const current = resolveAvatarSrc(choice, owner)

  useEffect(() => {
    if (!open) setImg(null)
  }, [open])

  const save = (value: string | null) => {
    try {
      saveAvatarChoice(owner.email, value)
    } catch {
      toast.error("Couldn't save the picture on this computer. Try a smaller photo.")
    }
  }

  const pick = async (file: File | undefined) => {
    if (!file) return
    try {
      setImg(await decodeImage(file))
    } catch (e) {
      toast.error(e instanceof Error ? e.message : "Couldn't read that image.")
    }
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent
        size="sm"
        title="Profile picture"
        description="Shown in the sidebar and your account. It stays on this computer."
      >
        {img ? (
          <Cropper
            img={img}
            onCancel={() => setImg(null)}
            onUse={(c) => {
              save(cropToDataUrl(img, c))
              setImg(null)
            }}
          />
        ) : (
          <div className="grid gap-5">
            <div className="flex items-center gap-4">
              <Avatar seed={owner.email ?? "me"} src={current} name={owner.name ?? undefined} size={64} />
              <div className="flex flex-wrap gap-2">
                <Button size="sm" variant="outline" onClick={() => fileInput.current?.click()}>
                  <Upload /> Upload photo
                </Button>
                {(choice !== null || owner.picture) && (
                  <Button size="sm" variant="ghost" disabled={choice === null} onClick={() => save(null)}>
                    {owner.picture ? "Use Google photo" : "Reset"}
                  </Button>
                )}
              </div>
              <input
                ref={fileInput}
                type="file"
                accept="image/*"
                className="hidden"
                onChange={(e) => {
                  pick(e.target.files?.[0])
                  e.target.value = "" // allow choosing the same file again
                }}
              />
            </div>
            <fieldset>
              <legend className="mb-2 text-meta font-medium text-muted-foreground">Or pick a style</legend>
              <div role="radiogroup" aria-label="Avatar style" className="grid grid-cols-6 gap-2">
                {AVATAR_PRESETS.map((p) => {
                  const selected = choice === `preset:${p.id}`
                  return (
                    <button
                      key={p.id}
                      type="button"
                      role="radio"
                      aria-checked={selected}
                      aria-label={p.label}
                      title={p.label}
                      onClick={() => save(`preset:${p.id}`)}
                      className={cn(
                        "relative aspect-square cursor-pointer rounded-full outline-none ring-offset-2 ring-offset-card transition-shadow",
                        "hover:ring-2 hover:ring-border focus-visible:ring-2 focus-visible:ring-primary/60",
                        selected && "ring-2 ring-primary hover:ring-primary",
                      )}
                    >
                      {/* eslint-disable-next-line @next/next/no-img-element */}
                      <img src={presetSrc(p, initials)} alt="" className="size-full rounded-full" draggable={false} />
                      {selected && (
                        <span className="absolute -right-0.5 -bottom-0.5 grid size-4 place-items-center rounded-full bg-primary text-primary-foreground ring-2 ring-card">
                          <Check className="size-2.5" aria-hidden />
                        </span>
                      )}
                    </button>
                  )
                })}
              </div>
            </fieldset>
            <DialogFooter>
              <Button onClick={() => onOpenChange(false)}>Done</Button>
            </DialogFooter>
          </div>
        )}
      </DialogContent>
    </Dialog>
  )
}
