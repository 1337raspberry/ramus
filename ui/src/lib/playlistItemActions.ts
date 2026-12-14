import type { Playlist, PlaylistItem, Track } from "./types";
import {
  getAlbum,
  getPlaylistItems,
  movePlaylistItem,
  playTracks,
  removePlaylistItem,
  renamePlaylist,
} from "./commands";
import { shuffleTracks } from "./shuffle";
import { useLibraryStore } from "../stores/libraryStore";
import { useDownloadsStore } from "../stores/downloadsStore";
import { useToastStore } from "../components/Toast";

/**
 * Row actions shared by the desktop and mobile playlist detail views. Edits
 * are optimistic: the local list changes first, the server's answer replaces
 * it, and on failure a toast shows and the list is refetched.
 */
export function playlistItemActions(
  sourceId: string | undefined,
  items: PlaylistItem[] | null,
  setItems: (items: PlaylistItem[]) => void,
) {
  const refetch = (id: string) => {
    getPlaylistItems(id)
      .then(setItems)
      .catch(() => {});
  };

  const reorder = (from: number, to: number) => {
    if (sourceId == null || !items) return;
    // Smart-playlist entries carry no per-item id (the handles aren't
    // rendered for them, so this is a type-level backstop).
    const movedId = items[from]?.playlistItemId;
    if (movedId == null) return;
    const next = [...items];
    const [moved] = next.splice(from, 1);
    next.splice(to, 0, moved);
    setItems(next);
    const afterItemId = to > 0 ? next[to - 1].playlistItemId : null;
    movePlaylistItem(sourceId, movedId, afterItemId)
      .then(setItems)
      .catch(() => {
        useToastStore.getState().show("Couldn't reorder playlist");
        refetch(sourceId);
      });
  };

  const play = (startAt: number) => {
    if (!items || items.length === 0) return;
    playTracks(
      items.map((i) => i.track),
      startAt,
    ).catch(() => {});
  };

  const shuffle = () => {
    if (!items || items.length === 0) return;
    playTracks(shuffleTracks(items.map((i) => i.track)), 0).catch(() => {});
  };

  const removeRow = (index: number) => {
    if (sourceId == null || !items) return;
    const item = items[index];
    if (item.playlistItemId == null) return;
    setItems(items.filter((_, i) => i !== index));
    removePlaylistItem(sourceId, item.playlistItemId)
      .then(setItems)
      .catch(() => {
        useToastStore.getState().show("Couldn't remove track");
        refetch(sourceId);
      });
  };

  const toggleFav = (index: number) => {
    if (!items) return;
    const track = items[index].track;
    // libraryStore owns the IPC + cross-store patches; mirror the flip into
    // this view's local copy so the menu label stays honest.
    void useLibraryStore.getState().toggleTrackFav(track);
    setItems(
      items.map((it, i) =>
        i === index ? { ...it, track: { ...it.track, isFavourite: !track.isFavourite } } : it,
      ),
    );
  };

  return { reorder, play, shuffle, removeRow, toggleFav };
}

/** Opens the album detail for a playlist entry's track, if it's in the library. */
export function goToTrackAlbum(track: Track) {
  if (!track.albumKey) return;
  getAlbum(track.albumKey)
    .then((album) => {
      if (album) void useLibraryStore.getState().openAlbumDetail(album);
      else useToastStore.getState().show("Album isn't in the library");
    })
    .catch(() => {});
}

/** Queues a playlist's tracks for download and toasts the outcome. */
export function startPlaylistDownloadWithToast(sourceId: string) {
  useDownloadsStore
    .getState()
    .startPlaylistDownload(sourceId)
    .then((n) => {
      useToastStore
        .getState()
        .show(n === 0 ? "No downloadable tracks" : `Queued ${n} track${n === 1 ? "" : "s"}`);
    })
    .catch(() => {
      useToastStore.getState().show("Couldn't start download");
    });
}

/**
 * Submits a playlist rename. An empty or unchanged name just closes the
 * editor. The detail view renders from `browsePlaylist`, and the revision
 * bump reaches any list mounted alongside it (the desktop sidebar holds its
 * own fetched copy).
 */
export function submitPlaylistRename(
  playlist: Playlist,
  value: string,
  busy: boolean,
  setRenaming: (renaming: boolean) => void,
  setBusy: (busy: boolean) => void,
) {
  const trimmed = value.trim();
  if (!trimmed || busy) return;
  if (trimmed === playlist.title) {
    setRenaming(false);
    return;
  }
  setBusy(true);
  renamePlaylist(playlist.sourceId, trimmed)
    .then((updated) => {
      useLibraryStore.setState({ browsePlaylist: updated });
      useLibraryStore.getState().bumpPlaylistsRevision();
      setRenaming(false);
      setBusy(false);
    })
    .catch(() => {
      useToastStore.getState().show("Couldn't rename playlist");
      setBusy(false);
    });
}
