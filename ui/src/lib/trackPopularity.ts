import type { Settings, Track } from "./types";

/**
 * Popularity marks for an album's track list. "hot" flags the most-rated
 * tracks with at least 2000 ratings, capped by album size (none on one or two
 * tracks, up to five past twelve); "chart" gives each track a bar width as a
 * percentage of the album's most-rated track, never below 1.
 */
export function trackPopularity(
  tracks: Track[],
  popularityDisplay: Settings["popularityDisplay"],
): { hotTrackKeys: Set<string>; chartWidths: Map<string, number> } {
  const hotTrackKeys = new Set<string>();
  const chartWidths = new Map<string, number>();
  const n = tracks.length;
  if (popularityDisplay === "hot") {
    const maxHot = n <= 2 ? 0 : n <= 3 ? 1 : n <= 4 ? 2 : n <= 8 ? 3 : n <= 12 ? 4 : 5;
    if (maxHot > 0) {
      const sorted = tracks
        .filter((t) => (t.ratingCount ?? 0) >= 2000)
        .sort((a, b) => (b.ratingCount ?? 0) - (a.ratingCount ?? 0))
        .slice(0, maxHot);
      for (const t of sorted) hotTrackKeys.add(t.ratingKey);
    }
  } else if (popularityDisplay === "chart") {
    const max = tracks.reduce((m, t) => Math.max(m, t.ratingCount ?? 0), 0);
    if (max > 0) {
      for (const t of tracks) {
        chartWidths.set(t.ratingKey, Math.max(1, ((t.ratingCount ?? 0) / max) * 100));
      }
    }
  }
  return { hotTrackKeys, chartWidths };
}
