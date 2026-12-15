// Typed wrappers around Tauri invoke() for every IPC command.

import { invoke, convertFileSrc } from "@tauri-apps/api/core";
import type {
  AcknowledgementsText,
  Album,
  ArtistInfo,
  CacheStats,
  CastPlayerRef,
  CastStatusPayload,
  ConnectionStatusPayload,
  DownloadsOverview,
  FilterChoice,
  GenreMetadata,
  GenreTreeResponse,
  LibrarySection,
  LyricsFetchResult,
  CrateEstimate,
  CrateUpdate,
  CrateRecipe,
  Playlist,
  PlaylistItem,
  PlexServer,
  BookmarkDownloadEstimate,
  PlaylistDownloadEstimate,
  SearchResponse,
  Settings,
  SmartFilter,
  SpectrumLayout,
  Track,
  UltraBlurColors,
} from "./types";
import type { AlbumFilterParamsIPC } from "./filters";
import type { VibrantPalette } from "./vibrantColor";

export type { AlbumFilterParamsIPC } from "./filters";

// --- Auth ---

export const startOauth = () => invoke<string>("start_oauth");

export const pollOauth = (pinId: number) => invoke<boolean>("poll_oauth", { pinId });

export const discoverServers = () => invoke<PlexServer[]>("discover_servers");

export const testServer = (machineIdentifier: string) =>
  invoke<{ connected: boolean; uri?: string; local?: boolean; isHttp?: boolean }>("test_server", {
    machineIdentifier,
  });

export const connectToDiscovered = (machineIdentifier: string) =>
  invoke<{ uri: string; local: boolean; isHttp: boolean }>("connect_to_discovered", {
    machineIdentifier,
  });

export const connectManualUrl = (url: string) => invoke<boolean>("connect_manual_url", { url });

export const findMusicLibraries = () => invoke<LibrarySection[]>("find_music_libraries");

export const finalizeOnboarding = (
  machineIdentifier: string,
  libraryKey: string,
  serverUrl: string,
) => invoke<void>("finalize_onboarding", { machineIdentifier, libraryKey, serverUrl });

export const isAuthenticated = () => invoke<boolean>("is_authenticated");

export const logout = () => invoke<void>("logout");

// --- Library ---

export const getGenreTree = () => invoke<GenreTreeResponse>("get_genre_tree");

export const getAlbumsForGenre = (genre: string) =>
  invoke<Album[]>("get_albums_for_genre", { genre });

export const getAlbumsForGenreNames = (genres: string[]) =>
  invoke<Album[]>("get_albums_for_genre_names", { genres });

export const getAllAlbums = () => invoke<Album[]>("get_all_albums");

export const getAlbumsForArtist = (sourceId: string) =>
  invoke<Album[]>("get_albums_for_artist", { sourceId });

export const getAlbumsForArtistName = (name: string) =>
  invoke<Album[]>("get_albums_for_artist_name", { name });

export const getAlbumsForYear = (year: number) => invoke<Album[]>("get_albums_for_year", { year });

export const getTracksForAlbum = (sourceId: string) =>
  invoke<Track[]>("get_tracks_for_album", { sourceId });

export const getTrack = (sourceId: string) => invoke<Track | null>("get_track", { sourceId });

export const getAllArtists = () => invoke<ArtistInfo[]>("get_all_artists");

export const getFilteredGenreTree = (filters: AlbumFilterParamsIPC) =>
  invoke<GenreTreeResponse>("get_filtered_genre_tree", { filters });

/**
 * Random album matching `filters`, skipping `exclude` (rating keys of the
 * most recently suggested albums, newest first). The backend trims the
 * exclusion list against the post-filter pool, so passing more than a small
 * pool can hold is safe — it can never starve the draw.
 */
export const getFilteredRandomAlbum = (filters: AlbumFilterParamsIPC, exclude: string[] = []) =>
  invoke<Album | null>("get_filtered_random_album", { filters, exclude });

export const toggleAlbumFavourite = (sourceId: string, favourite: boolean) =>
  invoke<void>("toggle_album_favourite", { sourceId, favourite });

export const toggleTrackFavourite = (sourceId: string, favourite: boolean) =>
  invoke<void>("toggle_track_favourite", { sourceId, favourite });

export const getFavouriteTracks = () => invoke<Track[]>("get_favourite_tracks");

export const getAlbumGenres = (sourceId: string) =>
  invoke<string[]>("get_album_genres", { sourceId });

export const getAlbum = (sourceId: string) => invoke<Album | null>("get_album", { sourceId });

/** Unfiltered counterpart of `getFilteredRandomAlbum`; same exclusion rules. */
export const getRandomAlbum = (exclude: string[] = []) =>
  invoke<Album | null>("get_random_album", { exclude });

/**
 * Canonical album-art size tiers. Every surface that loads album art must
 * pick one of these; adding a fourth tier adds a fourth cached copy per
 * album on disk.
 *
 * - SMALL  (72):   search result rows, queue track thumbnails
 * - MEDIUM (300):  album grid tiles, album detail header
 * - LARGE  (1200): compact Now Playing panel, focus Now Playing, suggestion view
 */
export const ART_SIZE = {
  SMALL: 72,
  MEDIUM: 300,
  LARGE: 1200,
} as const;

// Coalesce concurrent art lookups for the same (thumb, size). Without this,
// every queue row / grid tile that mounts with the same artwork fires its
// own IPC + Plex fetch — and Plex's per-client concurrent cap serialises
// them, so identical images appear one-by-one on slow links.
const inFlightArt = new Map<string, Promise<string>>();

// Fixed-concurrency limiter for distinct art fetches. A single screen can
// mount hundreds of thumbnails at once (e.g. the Up Next list after a
// shuffle-all over a large favourites set), each firing its own IPC + Plex
// request. The images are tiny so total cost is trivial, but slamming the
// bridge and server with the whole burst simultaneously is needlessly
// greedy. This funnels them through a fixed number of slots; the rest wait
// in line and drain as slots free up. Coalesced duplicates (above) never
// reach here, so only genuinely distinct fetches consume a slot.
const ART_MAX_CONCURRENT = 6;
let artInFlight = 0;
const artWaiters: Array<() => void> = [];

function acquireArtSlot(): Promise<void> {
  if (artInFlight < ART_MAX_CONCURRENT) {
    artInFlight++;
    return Promise.resolve();
  }
  return new Promise((resolve) => artWaiters.push(resolve));
}

function releaseArtSlot(): void {
  const next = artWaiters.shift();
  // Hand the slot straight to the next waiter (count stays put); only
  // decrement when no one is waiting.
  if (next) next();
  else artInFlight--;
}

export const getArtUrl = (thumb: string, size?: number): Promise<string> => {
  const key = `${size ?? 300}::${thumb}`;
  const existing = inFlightArt.get(key);
  if (existing) return existing;
  const pending = (async () => {
    await acquireArtSlot();
    try {
      const filePath = await invoke<string>("get_art_url", { thumb, size });
      return convertFileSrc(filePath);
    } finally {
      // Drop the coalescing entry BEFORE freeing the slot. Releasing the
      // slot can hand it straight to a queued waiter, so the map must
      // already be clean — otherwise a same-key call racing in at that
      // instant could latch onto this settled (possibly post-flush stale)
      // promise instead of starting a fresh fetch.
      inFlightArt.delete(key);
      releaseArtSlot();
    }
  })();
  inFlightArt.set(key, pending);
  return pending;
};

export const getAlbumColors = (sourceId: string) =>
  invoke<{ colors: UltraBlurColors | null; palette: VibrantPalette | null }>("get_album_colors", {
    sourceId,
  });

export const setAlbumPalette = (sourceId: string, palette: VibrantPalette) =>
  invoke<void>("set_album_palette", { sourceId, palette });

/** Saves corner colours computed from an album's decoded cover, tagged with
 * the thumb they came from, for the iOS home-screen widget. */
export const setAlbumArtColors = (sourceId: string, thumb: string, colors: UltraBlurColors) =>
  invoke<void>("set_album_art_colors", { sourceId, colors: { thumb, colors } });

export const getCacheStats = () => invoke<CacheStats>("get_cache_stats");

export const getDistinctCountries = () => invoke<string[]>("get_distinct_countries");

export const getAllCollectionNames = () => invoke<string[]>("get_all_collection_names");

export const getAlbumCollections = (sourceId: string) =>
  invoke<string[]>("get_album_collections", { sourceId });

/** Resolves false when the album was already in the collection. */
export const addAlbumToCollection = (sourceId: string, collectionName: string) =>
  invoke<boolean>("add_album_to_collection", { sourceId, collectionName });

/** Resolves false when the album wasn't in the collection. */
export const removeAlbumFromCollection = (sourceId: string, collectionName: string) =>
  invoke<boolean>("remove_album_from_collection", { sourceId, collectionName });

// --- Playlists (server-first; mirror served when offline) ---

export const getPlaylists = () => invoke<Playlist[]>("get_playlists");

export const getPlaylistItems = (sourceId: string) =>
  invoke<PlaylistItem[]>("get_playlist_items", { sourceId });

export const createPlaylist = (title: string, trackIds: string[]) =>
  invoke<Playlist>("create_playlist", { title, trackIds });

/** Create a smart playlist — the server stores the filter and recomputes
 * the track list on every read. */
export const createSmartPlaylist = (title: string, filter: SmartFilter) =>
  invoke<Playlist>("create_smart_playlist", { title, filter });

/** Selectable values for a smart-filter tag field (curated backend
 * allowlist: "album.genre", "track.audioCodec"). */
export const getSmartFilterChoices = (field: string) =>
  invoke<FilterChoice[]>("get_smart_filter_choices", { field });

/** Append tracks; resolves to the refreshed entry list. */
export const addTracksToPlaylist = (sourceId: string, trackIds: string[]) =>
  invoke<PlaylistItem[]>("add_tracks_to_playlist", { sourceId, trackIds });

/** Remove one entry by its per-item id; resolves to the refreshed list. */
export const removePlaylistItem = (sourceId: string, playlistItemId: number) =>
  invoke<PlaylistItem[]>("remove_playlist_item", { sourceId, playlistItemId });

/** Move one entry after another (`null` = to the front); refreshed list. */
export const movePlaylistItem = (
  sourceId: string,
  playlistItemId: number,
  afterItemId: number | null,
) => invoke<PlaylistItem[]>("move_playlist_item", { sourceId, playlistItemId, afterItemId });

export const renamePlaylist = (sourceId: string, title: string) =>
  invoke<Playlist>("rename_playlist", { sourceId, title });

export const deletePlaylist = (sourceId: string) => invoke<void>("delete_playlist", { sourceId });

export const getGenreSuggestions = (query: string, limit = 200) =>
  invoke<string[]>("get_genre_suggestions", { query, limit });

// --- Generated playlists (crates) ---

/** Preview what a recipe would produce, without creating anything. */
export const estimateCrate = (recipe: CrateRecipe) =>
  invoke<CrateEstimate>("estimate_crate", { recipe });

/** Build a crate and store it as an ordinary playlist carrying its recipe.
 * The title is derived from the recipe in Rust, not passed in. */
export const createCratePlaylist = (recipe: CrateRecipe) =>
  invoke<Playlist>("create_crate_playlist", { recipe });

/** A playlist's recipe, or null when it isn't a crate. */
export const getCrateRecipe = (sourceId: string) =>
  invoke<CrateRecipe | null>("get_crate_recipe", { sourceId });

/** Re-run a crate's recipe and replace its tracks. */
export const regenerateCratePlaylist = (sourceId: string) =>
  invoke<PlaylistItem[]>("regenerate_crate_playlist", { sourceId });

/** Store a new recipe on a crate, regenerate its tracks under it, and rename
 * it to the new derived title. */
export const updateCratePlaylist = (sourceId: string, recipe: CrateRecipe) =>
  invoke<CrateUpdate>("update_crate_playlist", { sourceId, recipe });

export const expandGenreToLibraryTags = (genre: string) =>
  invoke<string[]>("expand_genre_to_library_tags", { genre });

// --- Playback ---

export const playTracks = (tracks: Track[], startAt: number) =>
  invoke<void>("play_tracks", { tracks, startAt });

export const togglePlayPause = () => invoke<void>("toggle_play_pause");

export const nextTrack = () => invoke<void>("next_track");

export const previousTrack = () => invoke<void>("previous_track");

export const seek = (position: number) => invoke<void>("seek", { position });

export const setVolume = (volume: number) => invoke<void>("set_volume", { volume });

export const getVolume = () => invoke<number>("get_volume");

export const appendToQueue = (tracks: Track[]) => invoke<void>("append_to_queue", { tracks });

export const insertNext = (tracks: Track[]) => invoke<void>("insert_next", { tracks });

export const removeFromQueue = (index: number) => invoke<void>("remove_from_queue", { index });

export const moveQueueItem = (from: number, to: number) =>
  invoke<void>("move_queue_item", { from, to });

export const jumpToQueueIndex = (index: number) => invoke<void>("jump_to_queue_index", { index });

export const getQueue = () => invoke<Track[]>("get_queue");

export const clearQueue = () => invoke<void>("clear_queue");

export const flushQueueState = () => invoke<void>("flush_queue_state");

export const applyEqualizer = (enabled: boolean, bands: number[]) =>
  invoke<void>("apply_equalizer", { enabled, bands });

export interface EqConfig {
  frequencies: number[];
  minGain: number;
  maxGain: number;
}

export const getEqConfig = () => invoke<EqConfig>("get_eq_config");

export const fetchLyrics = (ratingKey: string) =>
  invoke<LyricsFetchResult>("fetch_lyrics", { ratingKey });

export const getWaveform = (ratingKey: string) =>
  invoke<number[] | null>("get_waveform", { ratingKey });

// Push the current UI accent colour (0–255 sRGB) down to the OS media
// widget. Android tints the lock-screen notification with it; desktop
// + iOS accept the call and no-op.
export const setMediaAccent = (r: number, g: number, b: number) =>
  invoke<void>("set_media_accent", { r, g, b });

// Focus-mode live visualiser: install (true) or remove (false) the
// spectrum tap in mpv's audio filter chain. Frames then stream over the
// `spectrum-frames` event. A no-op on mobile and while the visualiser is
// disabled in settings; the backend applies that veto itself.
export const setSpectrumTap = (enabled: boolean) => invoke<void>("set_spectrum_tap", { enabled });
// The tap's frame layout: band count, frame rate and each band's filter
// lag. Fixed for the life of the app.
export const getSpectrumLayout = () => invoke<SpectrumLayout>("get_spectrum_layout");
// Spectral tilt the backend applies to every band before mapping it to a
// bar height, in dB per octave. A development tuning control; a release
// build rejects it.
export const setSpectrumTilt = (dbPerOctave: number) =>
  invoke<void>("set_spectrum_tilt", { dbPerOctave });

// --- Search ---

export const search = (query: string, sectionLimit?: number) =>
  invoke<SearchResponse>("search", { query, sectionLimit });

export const searchAlbumsForGrid = (query: string) =>
  invoke<Album[]>("search_albums_for_grid", { query });

// --- Sync ---

export const startFullSync = () => invoke<void>("start_full_sync");

export const startIncrementalSync = () => invoke<void>("start_incremental_sync");

// --- Settings ---

export const getSettings = () => invoke<Settings>("get_settings");

export const updateSettings = (settings: Settings) => invoke<void>("update_settings", { settings });

export const importCustomGenres = (text: string) =>
  invoke<string[]>("import_custom_genres", { text });

/** Import a richer genre tree from JSON; returns the total genre count across all depths. */
export const importCustomGenresJson = (text: string) =>
  invoke<number>("import_custom_genres_json", { text });

/** Display metadata for a genre, or null when the active tree carries none. */
export const getGenreMetadata = (name: string) =>
  invoke<GenreMetadata | null>("get_genre_metadata", { name });

export const removeCustomGenres = () => invoke<void>("remove_custom_genres");

export const hasCustomGenres = () => invoke<boolean>("has_custom_genres");

export const flushImageCache = () => invoke<void>("flush_image_cache");

export const getImageCacheStats = () =>
  invoke<{
    entryCount: number;
    totalSizeBytes: number;
    pinnedCount: number;
    pinnedSizeBytes: number;
  }>("get_image_cache_stats");

export const clearAudioCache = () => invoke<void>("clear_audio_cache");

export const getAudioCacheStats = () =>
  invoke<{ entryCount: number; totalSizeBytes: number }>("get_audio_cache_stats");

// --- Debug ---

export type DebugPhase = "stopped" | "paused" | "opening" | "buffering" | "playing" | "stalled";

export interface DebugInfo {
  source: string;
  resolvedUrl: string | null;
  serverUrl: string | null;
  isRemote: boolean;
  /** Platform network monitor reports a cellular path; always false on desktop. */
  isCellular: boolean;
  playbackMode: string;
  queueLen: number;
  queueIndex: number;
  lookaheadDepth: number;
  cachedInLookahead: number;
  cachedInLookaheadTranscoded: number;
  cachedInLookaheadDirect: number;
  totalInLookahead: number;
  codec: string | null;
  bitrate: number | null;
  fileSizeBytes: number | null;
  phase: DebugPhase;
  /**
   * The link is up and delivering, but too slowly to sustain this stream
   * (repeated rebuffering). Distinct from `phase: "stalled"`, which a dead
   * socket also produces.
   */
  starving: boolean;
  /** Bitrate forced by the adaptive layer, or null under the user's policy. */
  degradedToKbps: number | null;
  /**
   * mpv's raw `demuxer-cache-time` — seconds buffered ahead. Climbing during
   * a stall means bytes are still arriving; frozen means a dead socket.
   */
  demuxerCacheTime: number | null;
  /** Completed rebuffer episodes inside the starvation window. */
  starvationEpisodes: number;
  /**
   * mpv holds the whole track. A frozen `demuxerCacheTime` means the healthy
   * end state here, and a stopped source mid-stream when this is false.
   */
  sourceDrained: boolean;
  /** Seconds since the last `time-pos` update, or `null` if none yet. */
  secondsSincePositionUpdate: number | null;
  /** Seconds since the current track was loaded. */
  secondsSinceLoad: number | null;
  /** Last unrecoverable mpv END_FILE error (already URL-redacted). */
  lastLoadError: string | null;
}

export const getDebugInfo = () => invoke<DebugInfo>("get_debug_info");

/**
 * Ask the backend to re-emit the authoritative playback + connection
 * snapshot (and re-evaluate the connection if the app woke up offline or
 * with playback interrupted). Fired on foreground transitions — a
 * suspended webview may have dropped every event that fired while the OS
 * had the app asleep, and the stores are pure event replay.
 */
export const foregroundResync = () => invoke<void>("foreground_resync");
export const setWebviewVisible = (visible: boolean) =>
  invoke<void>("set_webview_visible", { visible });

// --- Cast ---

export const listCastPlayers = () => invoke<CastPlayerRef[]>("list_cast_players");

export const startCast = (playerId: string) => invoke<void>("start_cast", { playerId });

/** Hand playback back to this device. */
export const stopCast = () => invoke<void>("stop_cast");

export const getCastStatus = () => invoke<CastStatusPayload>("get_cast_status");

// --- Acknowledgements / licenses ---

export const getAcknowledgementsText = () =>
  invoke<AcknowledgementsText>("get_acknowledgements_text");

export const openExternalUrl = (url: string) => invoke<void>("open_external_url", { url });

// --- Platform ---

export const dismissKeyboard = () => invoke<void>("dismiss_keyboard");

/** Play a named haptic effect (iOS; a no-op elsewhere). Call it through
 * `lib/haptics.ts`, which owns the effect names. */
export const playHaptic = (effect: string, value?: number) =>
  invoke<void>("haptic", { effect, value });

/** Enter or leave the full-screen visualiser's native presentation (iOS:
 * landscape, status bar and home indicator out of the way, and the screen
 * kept awake while `keepAwake`; a repeat enter updates just that). A no-op
 * on other platforms. */
export const setVisualizerPresentation = (active: boolean, keepAwake: boolean) =>
  invoke<void>("set_visualizer_presentation", { active, keepAwake });

/** The backdrop sent to the native visualiser: each corner `[r, g, b]`,
 * already toned (`adjustedRgb`), and the dim (`--ultrablur-opacity`). */
export interface NativeBackdropPayload {
  topLeft: readonly [number, number, number];
  topRight: readonly [number, number, number];
  bottomLeft: readonly [number, number, number];
  bottomRight: readonly [number, number, number];
  opacity: number;
}

/** A page rectangle for the native visualiser to cover, in CSS pixels from
 * the viewport's top-left corner. */
export interface NativeVisualizerFrame {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** Ask the host for the fold's state again; it answers with a `ramus-hinge`
 * page event on a folding iPhone and with nothing anywhere else. */
export const reportHinge = () => invoke<void>("report_hinge");

/** Show the full-screen visualiser natively (iOS). Rejects where it can't
 * draw (other platforms, no Metal), and the page draws its own instead. */
export const showNativeVisualizer = (
  params: object,
  backdrop: NativeBackdropPayload,
  playing: boolean,
  frame?: NativeVisualizerFrame,
) => invoke<void>("show_native_visualizer", { params, backdrop, playing, frame });

/** Change the native visualiser's colours or play state, or clear its
 * frames; a no-op while it isn't showing. */
export const updateNativeVisualizer = (update: {
  backdrop?: NativeBackdropPayload;
  playing?: boolean;
  clearFrames?: boolean;
  frame?: NativeVisualizerFrame;
}) => invoke<void>("update_native_visualizer", update);

/** Take the native visualiser down; a no-op when it isn't showing. */
export const hideNativeVisualizer = () => invoke<void>("hide_native_visualizer");

// The native search bar's show/hide commands are serialised. Each is an
// async command handled on its own runtime task, so a show issued straight
// after a hide (a remount of the search view) could otherwise be processed
// first and the hide would tear down the bar that was just presented.
let nativeSearchBarChain: Promise<unknown> = Promise.resolve();
const chainNativeSearchBar = (op: () => Promise<void>) => {
  const next = nativeSearchBarChain.then(op, op);
  nativeSearchBarChain = next.catch(() => {});
  return next;
};

// A hide is held for one microtask. React remounts the search view within a
// single synchronous commit (StrictMode's double mount in dev, a rotation
// across the two-pane breakpoint in production), which runs the old
// instance's hide and the new instance's show back to back; sent as-is,
// the bar and keyboard visibly drop and come back a frame later. The show
// cancels the held hide instead, and the native side re-places the bar it
// already has.
let hidePending = false;

/** `top`/`width` place the bar over the page's search view: its top edge in
 * CSS px from the top of the window (0 = the safe area) and its width (0 =
 * the full window). */
export const showNativeSearchBar = (initialQuery: string, top: number, width: number) => {
  hidePending = false;
  return chainNativeSearchBar(() =>
    invoke<void>("show_native_search_bar", { initialQuery, top, width }),
  );
};

export const hideNativeSearchBar = () => {
  hidePending = true;
  return new Promise<void>((resolve, reject) => {
    queueMicrotask(() => {
      if (!hidePending) return resolve();
      hidePending = false;
      chainNativeSearchBar(() => invoke<void>("hide_native_search_bar")).then(resolve, reject);
    });
  });
};

// --- Downloads ---

export const downloadTrack = (ratingKey: string) => invoke<void>("download_track", { ratingKey });

export const downloadAlbum = (albumRatingKey: string) =>
  invoke<number>("download_album", { albumRatingKey });

export const downloadPlaylist = (sourceId: string) =>
  invoke<number>("download_playlist", { sourceId });

export const estimatePlaylist = (sourceId: string) =>
  invoke<PlaylistDownloadEstimate>("estimate_playlist", { sourceId });

export const cancelDownload = (ratingKey: string) => invoke<void>("cancel_download", { ratingKey });

export const cancelAllDownloads = () => invoke<void>("cancel_all_downloads");

export const removeDownload = (ratingKey: string) => invoke<void>("remove_download", { ratingKey });

export const removeAlbumDownloads = (albumRatingKey: string) =>
  invoke<number>("remove_album_downloads", { albumRatingKey });

export const removeAllDownloads = () => invoke<number>("remove_all_downloads");

export const getDownloadsOverview = () => invoke<DownloadsOverview>("get_downloads_overview");

export const downloadBookmark = (filters: AlbumFilterParamsIPC) =>
  invoke<number>("download_bookmark", { filters });

export const estimateBookmark = (filters: AlbumFilterParamsIPC) =>
  invoke<BookmarkDownloadEstimate>("estimate_bookmark", { filters });

// --- Connection status / offline mode ---

export const getConnectionStatus = () => invoke<ConnectionStatusPayload>("get_connection_status");
