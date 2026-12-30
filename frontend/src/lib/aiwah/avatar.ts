"use client"

// AIWAH: the user's chosen avatar. Kept on this computer (localStorage, one key per account);
// nothing is uploaded. No choice stored = the Google photo (or the drawn face).
//   "preset:<id>"      a generated style (initials tile or small illustration)
//   "data:image/..."   an uploaded photo, centre-cropped to 256 px

import { useCallback, useSyncExternalStore } from "react"

const EVENT = "aiwah-avatar-changed"
export const AVATAR_SIZE = 256

export interface AvatarPreset {
  id: string
  label: string
  kind: "initials" | "scene"
  /** initials: tile colour. scene: unused. */
  color?: string
  svg?: (n: string) => string
}

const INITIALS: AvatarPreset[] = [
  { id: "teal", label: "Teal", color: "#0b7f6e" },
  { id: "ink", label: "Ink", color: "#1f2937" },
  { id: "clay", label: "Clay", color: "#a4502f" },
  { id: "olive", label: "Olive", color: "#5e6b2e" },
  { id: "plum", label: "Plum", color: "#7a3e65" },
  { id: "steel", label: "Steel", color: "#3a6b8c" },
].map((p) => ({ ...p, id: `initials-${p.id}`, kind: "initials" as const }))

const scene = (id: string, label: string, body: string): AvatarPreset => ({
  id: `scene-${id}`,
  label,
  kind: "scene",
  svg: () => body,
})

const SCENES: AvatarPreset[] = [
  scene(
    "hills",
    "Hills",
    `<rect width="100" height="100" fill="#e6f2ee"/><circle cx="68" cy="32" r="10" fill="#f2c46b"/>` +
      `<path d="M0 70Q30 48 60 66T100 60V100H0Z" fill="#7fb8a6"/><path d="M0 82Q35 62 70 80T100 76V100H0Z" fill="#0b7f6e"/>`,
  ),
  scene(
    "sun",
    "Sun",
    `<rect width="100" height="100" fill="#fbebd3"/><circle cx="50" cy="50" r="34" fill="#e8924a" opacity=".25"/>` +
      `<circle cx="50" cy="50" r="22" fill="#e8924a"/>`,
  ),
  scene(
    "moon",
    "Moon",
    `<rect width="100" height="100" fill="#1f2937"/><circle cx="46" cy="52" r="24" fill="#f1e8c8"/>` +
      `<circle cx="58" cy="45" r="22" fill="#1f2937"/><circle cx="74" cy="28" r="2" fill="#f1e8c8"/>` +
      `<circle cx="24" cy="26" r="1.6" fill="#f1e8c8"/><circle cx="80" cy="70" r="1.6" fill="#f1e8c8"/>`,
  ),
  scene(
    "leaf",
    "Leaf",
    `<rect width="100" height="100" fill="#eaf1e3"/><path d="M28 72C28 42 48 24 74 26C76 52 62 74 28 72Z" fill="#5e8c3a"/>` +
      `<path d="M28 72L58 42" stroke="#eaf1e3" stroke-width="2.5" stroke-linecap="round" fill="none"/>`,
  ),
  scene(
    "wave",
    "Waves",
    `<rect width="100" height="100" fill="#e4eef5"/><path d="M0 48Q12 38 25 48T50 48T75 48T100 48V100H0Z" fill="#a8cbe0"/>` +
      `<path d="M0 62Q12 52 25 62T50 62T75 62T100 62V100H0Z" fill="#5c9cc2"/>` +
      `<path d="M0 76Q12 66 25 76T50 76T75 76T100 76V100H0Z" fill="#3a6b8c"/>`,
  ),
  scene(
    "peak",
    "Peak",
    `<rect width="100" height="100" fill="#f1e7e1"/><path d="M8 80L42 32L58 56L68 44L94 80Z" fill="#a4502f"/>` +
      `<path d="M42 32L33 46L42 42L49 49Z" fill="#f1e7e1"/>`,
  ),
]

export const AVATAR_PRESETS: AvatarPreset[] = [...INITIALS, ...SCENES]

export function initialsOf(name: string | null | undefined, email?: string | null): string {
  const words = (name || (email ?? "").split("@")[0] || "").split(/[\s._-]+/).filter(Boolean)
  if (words.length === 0) return "?"
  const s = words.length > 1 ? words[0][0] + words[words.length - 1][0] : words[0].slice(0, 2)
  return s.toUpperCase()
}

const toDataUrl = (svg: string) => `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`

/** Image URL for a preset; initials styles draw the person's initials. */
export function presetSrc(preset: AvatarPreset, initials: string): string {
  const inner =
    preset.kind === "initials"
      ? `<rect width="100" height="100" fill="${preset.color}"/>` +
        `<text x="50" y="50" text-anchor="middle" dominant-baseline="central" fill="#fff" font-family="Inter,Segoe UI,Arial,sans-serif" font-size="40" font-weight="600">${initials.replace(/[&<>"]/g, "")}</text>`
      : preset.svg!(initials)
  return toDataUrl(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">${inner}</svg>`)
}

// ── Storage ─────────────────────────────────────────────────────────────────────

const keyOf = (email: string | null | undefined) => `aiwah-avatar:${(email ?? "").toLowerCase()}`

function read(email: string | null | undefined): string | null {
  try {
    return localStorage.getItem(keyOf(email))
  } catch {
    return null
  }
}

/** Save a choice; `null` goes back to the Google photo. Throws if the browser store is full. */
export function saveAvatarChoice(email: string | null | undefined, choice: string | null) {
  const k = keyOf(email)
  if (choice === null) localStorage.removeItem(k)
  else localStorage.setItem(k, choice)
  window.dispatchEvent(new Event(EVENT))
}

function subscribe(cb: () => void) {
  window.addEventListener(EVENT, cb)
  window.addEventListener("storage", cb) // another window
  return () => {
    window.removeEventListener(EVENT, cb)
    window.removeEventListener("storage", cb)
  }
}

export interface AvatarOwner {
  email: string | null
  name: string | null
  /** Google profile photo URL. */
  picture: string | null
}

/** The stored choice for this account: "preset:<id>", a photo data URL, or null (Google). */
export function useAvatarChoice(email: string | null | undefined) {
  return useSyncExternalStore(
    subscribe,
    useCallback(() => read(email), [email]),
    () => null,
  )
}

export function resolveAvatarSrc(choice: string | null, owner: AvatarOwner): string | undefined {
  if (choice?.startsWith("data:image/")) return choice
  if (choice?.startsWith("preset:")) {
    const preset = AVATAR_PRESETS.find((p) => p.id === choice.slice(7))
    if (preset) return presetSrc(preset, initialsOf(owner.name, owner.email))
  }
  return owner.picture ?? undefined
}

/** Image URL to show for "me" everywhere: the chosen avatar, else the Google photo. */
export function useMyAvatarSrc(owner: AvatarOwner | null | undefined): string | undefined {
  const choice = useAvatarChoice(owner?.email)
  return owner ? resolveAvatarSrc(choice, owner) : undefined
}

// ── Upload: decode, centre-crop, resize ─────────────────────────────────────────

export const MAX_UPLOAD_BYTES = 20 * 1024 * 1024

export async function decodeImage(file: File): Promise<HTMLImageElement> {
  if (!file.type.startsWith("image/")) throw new Error("Choose an image file (JPG, PNG, WebP or GIF).")
  if (file.size > MAX_UPLOAD_BYTES) throw new Error("That image is over 20 MB. Choose a smaller one.")
  const url = URL.createObjectURL(file)
  try {
    const img = new Image()
    img.src = url
    await img.decode()
    return img
  } catch {
    throw new Error("Couldn't read that image. Try a JPG or PNG.")
  } finally {
    URL.revokeObjectURL(url)
  }
}

export interface Crop {
  /** 1 = the largest square that fits; higher zooms in. */
  zoom: number
  /** Centre of the square in image pixels. */
  cx: number
  cy: number
}

export function centreCrop(img: HTMLImageElement): Crop {
  return { zoom: 1, cx: img.naturalWidth / 2, cy: img.naturalHeight / 2 }
}

/** Side of the square taken from the source, in source pixels. */
export const cropSide = (img: HTMLImageElement, zoom: number) => Math.min(img.naturalWidth, img.naturalHeight) / zoom

export function clampCrop(img: HTMLImageElement, c: Crop): Crop {
  const s = cropSide(img, c.zoom)
  return {
    zoom: c.zoom,
    cx: Math.min(Math.max(c.cx, s / 2), img.naturalWidth - s / 2),
    cy: Math.min(Math.max(c.cy, s / 2), img.naturalHeight - s / 2),
  }
}

export function drawCrop(canvas: HTMLCanvasElement, img: HTMLImageElement, crop: Crop) {
  const ctx = canvas.getContext("2d")
  if (!ctx) return
  const c = clampCrop(img, crop)
  const s = cropSide(img, c.zoom)
  ctx.fillStyle = "#fff" // transparent PNGs
  ctx.fillRect(0, 0, canvas.width, canvas.height)
  ctx.imageSmoothingQuality = "high"
  ctx.drawImage(img, c.cx - s / 2, c.cy - s / 2, s, s, 0, 0, canvas.width, canvas.height)
}

/** The cropped square as a 256 px JPEG data URL. */
export function cropToDataUrl(img: HTMLImageElement, crop: Crop): string {
  const canvas = document.createElement("canvas")
  canvas.width = canvas.height = AVATAR_SIZE
  drawCrop(canvas, img, crop)
  return canvas.toDataURL("image/jpeg", 0.88)
}
