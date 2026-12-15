import type { ReactNode } from "react";
import { usePlaybackStore } from "../stores/playbackStore";

/** Steps the ring moves in: fine enough to look continuous at its size,
 * coarse enough that most position ticks re-render nothing. */
const STEPS = 240;

/** Box the ring is drawn in, in CSS px (matches `.mobile-miniplayer-ring`). */
const SIZE = 56;
const RADIUS = 24.5;
/** The ring is an arc open at the bottom, sweeping this far either side of
 * the top. */
const HALF_SWEEP_DEG = 135;
const ARC_LENGTH = (2 * HALF_SWEEP_DEG * Math.PI * RADIUS) / 180;

function arcPath(): string {
  const a = (HALF_SWEEP_DEG * Math.PI) / 180;
  const c = SIZE / 2;
  const x = RADIUS * Math.sin(a);
  const y = RADIUS * Math.cos(a);
  return `M${c - x} ${c - y}A${RADIUS} ${RADIUS} 0 1 1 ${c + x} ${c - y}`;
}

const ARC = arcPath();

/**
 * An open ring around its child that fills with the track's progress.
 * Stands in for the seek bar where the mini-player has no room for one.
 */
export default function MiniProgressRing({ children }: { children: ReactNode }) {
  const progress = usePlaybackStore((s) =>
    s.duration > 0 ? Math.round(Math.min(1, s.position / s.duration) * STEPS) / STEPS : 0,
  );
  return (
    <div className="mobile-miniplayer-ring">
      <svg viewBox={`0 0 ${SIZE} ${SIZE}`} aria-hidden="true">
        <path className="mobile-miniplayer-ring-rest" d={ARC} />
        {progress > 0 && (
          <path
            className="mobile-miniplayer-ring-played"
            d={ARC}
            strokeDasharray={`${progress * ARC_LENGTH} ${ARC_LENGTH}`}
          />
        )}
      </svg>
      {children}
    </div>
  );
}
