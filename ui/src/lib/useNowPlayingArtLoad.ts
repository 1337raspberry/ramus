import { useCallback, useRef } from "react";
import { usePlaybackStore, applyUltraBlurColors } from "../stores/playbackStore";
import { setAlbumPalette, setAlbumArtColors } from "./commands";
import { extractPalette, accentFromPalette } from "./vibrantColor";
import { extractCornerColors } from "./blurArt";
import { applyAccent } from "./accent";
import type { Track } from "./types";

/**
 * `onLoad` handler for the now-playing art. Runs once per thumb: paints the
 * UltraBlur corners extracted from the decoded image and sets the accent,
 * from the cached palette when there is one, else from a fresh extraction.
 * Both results are written back to the album's cache row.
 */
export function useNowPlayingArtLoad(
  thumb: string | null,
  albumKey: Track["albumKey"] | undefined,
) {
  const lastAccentThumb = useRef<string | null>(null);

  return useCallback(
    (e: React.SyntheticEvent<HTMLImageElement>) => {
      const img = e.currentTarget;
      if (lastAccentThumb.current === thumb) return;
      lastAccentThumb.current = thumb;
      const capturedThumb = thumb;
      // Art-derived corner colours override the server-provided instant
      // paint the moment the art decodes (spatial extraction, see
      // lib/blurArt.ts). Independent of the palette cache below, which
      // only feeds the accent.
      const corners = extractCornerColors(img);
      if (corners) {
        applyUltraBlurColors(corners, "extracted");
        if (albumKey && capturedThumb) {
          setAlbumArtColors(albumKey, capturedThumb, corners).catch(() => {});
        }
      }
      // Skip extraction when a palette is already cached via getAlbumColors.
      const existing = usePlaybackStore.getState().vibrantPalette;
      if (existing) {
        const [r, g, b] = accentFromPalette(existing);
        applyAccent(r, g, b);
        return;
      }
      extractPalette(img).then((palette) => {
        if (!palette || lastAccentThumb.current !== capturedThumb) return;
        const [r, g, b] = accentFromPalette(palette);
        applyAccent(r, g, b);
        // Palette feeds the accent + DB cache only; the UltraBlur corners
        // come from the server-provided colours via getAlbumColors.
        usePlaybackStore.setState({ vibrantPalette: palette });
        if (albumKey) {
          setAlbumPalette(albumKey, palette).catch(() => {});
        }
      });
    },
    [thumb, albumKey],
  );
}
