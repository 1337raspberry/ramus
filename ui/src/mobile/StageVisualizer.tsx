import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { usePlaybackStore } from "../stores/playbackStore";
import { useSettingsStore } from "../stores/settingsStore";
import { useBlurColors } from "../lib/useBlurColors";
import { useSpectrumTap } from "../lib/useSpectrumTap";
import type { NativeVisualizerFrame } from "../lib/commands";
import {
  closeNativeVisualizer,
  nativeBackdrop,
  openNativeVisualizer,
  updateNativeVisualizerState,
} from "../lib/nativeVisualizer";
import FocusVisualizer from "../components/FocusVisualizer";

function frameOf(el: HTMLElement): NativeVisualizerFrame {
  const r = el.getBoundingClientRect();
  return { x: r.left, y: r.top, width: r.width, height: r.height };
}

/**
 * The ridge visualiser as one part of a layout: it fills its parent, with
 * the rest of the page live around it. On iOS the native view is placed
 * over this element's rectangle and follows it as the layout moves;
 * elsewhere, or where the native view can't draw, the page draws the ridge
 * itself. A tap calls `onTap` either way (the native view reports its taps
 * as `visualizer-dismiss`).
 *
 * Only one native view exists, so this must not be mounted while the
 * full-screen visualiser is open.
 */
export default function StageVisualizer({ onTap }: { onTap: () => void }) {
  const ref = useRef<HTMLDivElement>(null);
  const playing = usePlaybackStore((s) => s.status === "playing");
  const colors = useBlurColors();
  const spectrumDisabled = useSettingsStore((s) => s.disableSpectrum);
  const [renderer, setRenderer] = useState<"pending" | "native" | "web">("pending");
  const colorsRef = useRef(colors);
  colorsRef.current = colors;
  const playingRef = useRef(playing);
  playingRef.current = playing;
  const onTapRef = useRef(onTap);
  onTapRef.current = onTap;

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    let live = true;
    openNativeVisualizer(colorsRef.current, playingRef.current, frameOf(el)).then((ok) => {
      if (live) setRenderer(ok ? "native" : "web");
    });
    return () => {
      live = false;
      closeNativeVisualizer();
    };
  }, []);

  // The native view is placed in page coordinates once, so every change to
  // this element's box has to be sent after it: a fold, a rotation, the
  // safe area moving, an ancestor sliding into place. No observer reports a
  // box moved by an ancestor's transform, so the box is read once a frame
  // and sent only when it differs.
  useEffect(() => {
    const el = ref.current;
    if (!el || renderer !== "native") return;
    let last = "";
    let raf = 0;
    const follow = () => {
      const frame = frameOf(el);
      const key = `${frame.x},${frame.y},${frame.width},${frame.height}`;
      if (key !== last) {
        last = key;
        updateNativeVisualizerState({ frame });
      }
      raf = requestAnimationFrame(follow);
    };
    follow();
    return () => cancelAnimationFrame(raf);
  }, [renderer]);

  useEffect(() => {
    if (renderer === "native") updateNativeVisualizerState({ backdrop: nativeBackdrop(colors) });
  }, [renderer, colors]);

  useEffect(() => {
    if (renderer === "native") updateNativeVisualizerState({ playing });
  }, [renderer, playing]);

  useSpectrumTap(renderer === "native" && !spectrumDisabled);

  useEffect(() => {
    const unlisten = listen("visualizer-dismiss", () => onTapRef.current());
    return () => {
      unlisten.then((fn) => fn());
    };
  }, []);

  return (
    <div
      ref={ref}
      className="stage-visualizer"
      role="button"
      aria-label="Show album art"
      onClick={onTap}
    >
      {renderer === "web" && <FocusVisualizer mode="ridge" subdued={false} fullScreen />}
    </div>
  );
}
