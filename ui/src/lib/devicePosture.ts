import { useSyncExternalStore } from "react";
import { reportHinge } from "./commands";
import { SPLIT_QUERY } from "./useMediaQuery";

/**
 * How a folding phone is being held, as far as layout cares:
 *
 * - `flat`: closed, fully open, or a device with no fold.
 * - `tabletop`: the inner screen, part open, with the fold running across
 *   the viewport, so one half stands up and the other lies flat.
 *
 * The host sends the fold's state as a `ramus-hinge` page event
 * (`{ status, angle }`, angle in degrees); which screen is lit and which way
 * it is turned are read from the viewport. Only a folding iPhone sends the
 * event, so everywhere else the posture stays `flat`.
 */
export type Posture = "flat" | "tabletop";

type HingeStatus = "none" | "closed" | "partial" | "open";

/** The outer screen's shorter side is under this; the inner screen's is
 * well over it (466 and 669 CSS pixels on the one folding iPhone). */
const OUTER_QUERY = "(max-width: 499px), (max-height: 499px)";
const LANDSCAPE_QUERY = "(orientation: landscape)";
/** The fold counts as part open between these angles, in degrees. Nearer
 * shut than the first is a closed phone held loosely; nearer flat than the
 * second is an open one. */
const PARTED_MIN_ANGLE = 25;
const PARTED_MAX_ANGLE = 160;

let status: HingeStatus = "none";
let angle = 0;
let posture: Posture = "flat";
const listeners = new Set<() => void>();

const outer = window.matchMedia(OUTER_QUERY);
const landscape = window.matchMedia(LANDSCAPE_QUERY);

export function postureFor(
  hinge: HingeStatus,
  degrees: number,
  outerScreen: boolean,
  isLandscape: boolean,
): Posture {
  if (hinge === "none") return "flat";
  if (degrees < PARTED_MIN_ANGLE || degrees > PARTED_MAX_ANGLE) return "flat";
  if (outerScreen || isLandscape) return "flat";
  return "tabletop";
}

function recompute(): void {
  const next = postureFor(status, angle, outer.matches, landscape.matches);
  if (next === posture) return;
  posture = next;
  for (const l of listeners) l();
}

window.addEventListener("ramus-hinge", (e) => {
  const detail = (e as CustomEvent<{ status?: HingeStatus; angle?: number } | null>).detail;
  status = detail?.status ?? "none";
  angle = detail?.angle ?? 0;
  recompute();
});
outer.addEventListener("change", recompute);
landscape.addEventListener("change", recompute);

/**
 * A side edge of the screen the system draws over: its status items run
 * down the edge to `top` CSS pixels, and the rest of the strip is free for
 * the page's own controls. The host sends it as a `ramus-strip` page event
 * (`{ edge, top, axis }`). It is published to CSS as
 * `html[data-strip="left|right"]`, `--strip-top` and `--strip-axis`, the
 * distance from the strip's own screen edge to the line the system's items
 * are centred on (the camera is not in the middle of the strip).
 *
 * The page uses it on the two layouts that have a place for it: the
 * phone-width screen (`html[data-strip-phone]` as well), where the strip
 * takes a fifth of the width, and the two-pane screen. A phone turned to
 * landscape matches neither.
 *
 * With the screen upright the same items sit in a top corner instead
 * (`corner` in the event): the top safe area spans the width, but only
 * `span` pixels of it at that side are drawn over. That is published as
 * `html[data-corner="left|right"]`, `--corner-w` and `--corner-h`, and the
 * page's top bar moves up beside the system's items.
 */
type StripEdge = "none" | "left" | "right";

const NARROW_QUERY = "(max-width: 499px)";
/** Strip height below the system's items that fits the toolbar and the
 * mini-player at full size, home indicator included. */
const STRIP_ROOMY_PX = 500;
const narrow = window.matchMedia(NARROW_QUERY);
const twoPane = window.matchMedia(SPLIT_QUERY);
let stripEdge: StripEdge = "none";
let stripTop = 0;
let stripAxis = 0;
let stripSpan = 0;
let stripCorner = false;
let sideStrip = false;

function applyStrip(): void {
  const root = document.documentElement;
  if (stripEdge !== "none" && stripCorner) {
    root.dataset.corner = stripEdge;
    root.style.setProperty("--corner-w", `${stripSpan}px`);
    root.style.setProperty("--corner-h", `${stripTop}px`);
  } else {
    delete root.dataset.corner;
    root.style.removeProperty("--corner-w");
    root.style.removeProperty("--corner-h");
  }
  const next = stripEdge !== "none" && !stripCorner && (narrow.matches || twoPane.matches);
  root.toggleAttribute("data-strip-phone", next && narrow.matches);
  if (next) {
    root.dataset.strip = stripEdge;
    root.style.setProperty("--strip-top", `${stripTop}px`);
    const fromEdge = stripEdge === "right" ? window.innerWidth - stripAxis : stripAxis;
    root.style.setProperty("--strip-axis", `${fromEdge}px`);
    // The system's part grows for a Live Activity; with little left, the
    // strip's own controls close up (`data-strip-tight`).
    root.toggleAttribute("data-strip-tight", window.innerHeight - stripTop < STRIP_ROOMY_PX);
  } else {
    delete root.dataset.strip;
    root.removeAttribute("data-strip-tight");
    root.style.removeProperty("--strip-top");
    root.style.removeProperty("--strip-axis");
  }
  if (next === sideStrip) return;
  sideStrip = next;
  for (const l of listeners) l();
}

window.addEventListener("ramus-strip", (e) => {
  const detail = (
    e as CustomEvent<{
      edge?: StripEdge;
      top?: number;
      axis?: number;
      span?: number;
      corner?: boolean;
    } | null>
  ).detail;
  stripEdge = detail?.edge ?? "none";
  stripTop = detail?.top ?? 0;
  stripAxis = detail?.axis ?? 0;
  stripSpan = detail?.span ?? 0;
  stripCorner = detail?.corner ?? false;
  applyStrip();
});
narrow.addEventListener("change", applyStrip);
twoPane.addEventListener("change", applyStrip);
// The centre line is measured from the window's edge, and on a rotation the
// host's report can land before the page has its new width.
window.addEventListener("resize", applyStrip);

// The host sends its events only on a change, so a page that has just
// loaded asks once for where things are now.
reportHinge().catch(() => {});

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** The current posture; re-renders when it changes. */
export function usePosture(): Posture {
  return useSyncExternalStore(subscribe, () => posture);
}

/**
 * How much of the top bar's width the system's items take at the right
 * when they sit in that corner, in CSS pixels; 0 when they do not.
 */
export function statusCornerRight(): number {
  return stripEdge === "right" && stripCorner ? stripSpan : 0;
}

/** Whether the page lays its secondary controls down a side strip. */
export function useSideStrip(): boolean {
  return useSyncExternalStore(subscribe, () => sideStrip);
}

/**
 * What the stood-up half shows in the tabletop posture: the album art or
 * the visualiser. Remembered on this device.
 */
export type Stage = "art" | "visualizer";

const STAGE_KEY = "ramus.posture.stage";
let stage: Stage = localStorage.getItem(STAGE_KEY) === "visualizer" ? "visualizer" : "art";
const stageListeners = new Set<() => void>();

export function setStage(next: Stage): void {
  if (next === stage) return;
  stage = next;
  try {
    localStorage.setItem(STAGE_KEY, next);
  } catch {
    // Storage full or unavailable: the choice lasts for this page only.
  }
  for (const l of stageListeners) l();
}

export function useStage(): Stage {
  return useSyncExternalStore(
    (l) => {
      stageListeners.add(l);
      return () => stageListeners.delete(l);
    },
    () => stage,
  );
}
