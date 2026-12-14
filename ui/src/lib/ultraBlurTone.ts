import { CHROMA_CAP } from "./blurArt";
import { isHDR } from "./hdr";
import { hexToRgb } from "./vibrantColor";
import type { Rgb } from "./ultraBlurField";

/**
 * The backdrop's baked tone adjustments. Saturation is a per-channel blend
 * away from the RGB mean (sRGB grey, not perceptually uniform, but
 * deterministic). Brightness is a scalar multiply clamped to [0, 255].
 * Order: saturation then brightness. Shared by the page's own backdrop and
 * the colours sent to the native visualiser.
 */
export const BRIGHTNESS = isHDR ? 0.9 : 1.0;

/*
 * Saturation follows a vibrance curve: the boost falls linearly from
 * SATURATION_DULL for a colour with no chroma to SATURATION_VIVID at the
 * extraction's CHROMA_CAP and beyond. Busy or pale covers average to dull
 * tans and browns, which a flat boost barely moves; colours already near
 * the cap get the smaller boost so they stay clear of neon. Grey has no
 * chroma to multiply, so it stays grey.
 */
export const SATURATION_DULL = 1.9;
export const SATURATION_VIVID = 1.3;

/** The saturation boost for a colour of chroma `chroma` (0..1). */
export function saturationFor(chroma: number): number {
  const t = Math.min(1, chroma / CHROMA_CAP);
  return SATURATION_DULL + (SATURATION_VIVID - SATURATION_DULL) * t;
}

export function adjustedRgb(hex: string): Rgb {
  const [r, g, b] = hexToRgb(hex);
  const grey = (r + g + b) / 3;
  const saturation = saturationFor((Math.max(r, g, b) - Math.min(r, g, b)) / 255);
  const clamp = (c: number) =>
    Math.max(0, Math.min(255, Math.round((grey + (c - grey) * saturation) * BRIGHTNESS)));
  return [clamp(r), clamp(g), clamp(b)];
}

/** Overall dim, from `--ultrablur-opacity` (raised on SDR screens). */
export function readUltraBlurOpacity(el: Element = document.documentElement): number {
  const v = parseFloat(getComputedStyle(el).getPropertyValue("--ultrablur-opacity"));
  return Number.isFinite(v) ? v : 0.8;
}
