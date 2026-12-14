//! Android `MpvPlayer` implementation that delegates to the Kotlin
//! `MpvBridgePlugin` via Tauri mobile IPC.
//!
//! Playback runs on libmpv via `LibmpvSimplePlayer` (a Media3
//! `SimpleBasePlayer` wrapping `dev.jdtech.mpv.MPVLib`), so the engine
//! matches the desktop and iOS paths and the `mpv*` IPC names describe
//! the real engine on every platform. `crate::mpv_mobile::register_mpv_listeners`
//! wires libmpv property events back into `MpvCallbacks` — identical
//! plumbing to iOS.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use tauri::{AppHandle, Runtime};
use tauri_plugin_ramus_ios_bridge::{
    LoadFileArgs, LoadFileAtArgs, LoadPlaylistArgs, RamusIosBridgeExt,
};

use ramus_core::playback::mpv::{LoadMode, MpvCallbacks, MpvPlayer};

use crate::mpv_mobile::register_mpv_listeners;

pub struct AndroidMpvPlayer<R: Runtime> {
    app: AppHandle<R>,
    shutdown: Arc<AtomicBool>,
    cached_volume: AtomicU64,
}

impl<R: Runtime> AndroidMpvPlayer<R> {
    pub fn new(app: AppHandle<R>, callbacks: Arc<MpvCallbacks>) -> Result<Self, String> {
        // Register channels before mpv_init so any property-change events
        // that fire during `mpv_initialize` aren't dropped.
        register_mpv_listeners(&app, callbacks)
            .map_err(|e| format!("failed to register mpv listeners: {e}"))?;

        // Same ordering as iOS for consistency. Android's audio focus
        // path doesn't have the AVAudioSession sample-rate quirk; matching
        // the order keeps the platforms easy to reason about, and
        // `init_audio` on Android is a no-op (Media3 owns audio focus).
        let ca_file = ramus_core::playback::ca_bundle::mpv_ca_file()
            .and_then(|p| p.to_str().map(str::to_owned));
        app.ramus_ios_bridge()
            .mpv_init(tauri_plugin_ramus_ios_bridge::MpvInitArgs { ca_file })
            .map_err(|e| format!("failed to init mpv: {e}"))?;
        app.ramus_ios_bridge()
            .init_audio()
            .map_err(|e| format!("failed to init audio session: {e}"))?;

        Ok(Self {
            app,
            shutdown: Arc::new(AtomicBool::new(false)),
            cached_volume: AtomicU64::new(100.0_f64.to_bits()),
        })
    }

    fn bridge(&self) -> &tauri_plugin_ramus_ios_bridge::RamusIosBridge<R> {
        self.app.ramus_ios_bridge()
    }
}

impl<R: Runtime> MpvPlayer for AndroidMpvPlayer<R> {
    fn load_file(&self, url: &str, mode: LoadMode, options: Option<&str>) {
        if let Err(e) = self.bridge().mpv_load_file(LoadFileArgs {
            url: url.to_string(),
            mode: mode.as_str().to_string(),
            options: options.map(|s| s.to_string()),
        }) {
            log::error!("mpv_load_file failed: {e}");
        }
    }

    // One bridge call per batch: `LibmpvSimplePlayer` rebuilds and the
    // MediaSession republishes the whole timeline on every playlist change.
    // Per-file options are dropped, as `mpvLoadFile` drops them.
    fn load_playlist(&self, entries: &[(String, Option<String>)]) {
        let urls = entries.iter().map(|(url, _)| url.clone()).collect();
        if let Err(e) = self.bridge().mpv_load_playlist(LoadPlaylistArgs { urls }) {
            log::error!("mpv_load_playlist failed: {e}");
        }
    }

    fn append_files(&self, urls: &[String]) {
        if let Err(e) = self.bridge().mpv_append_files(LoadPlaylistArgs {
            urls: urls.to_vec(),
        }) {
            log::error!("mpv_append_files failed: {e}");
        }
    }

    fn load_file_at(&self, url: &str, index: i64, options: Option<&str>) {
        if let Err(e) = self.bridge().mpv_load_file_at(LoadFileAtArgs {
            url: url.to_string(),
            index,
            options: options.map(|s| s.to_string()),
        }) {
            log::error!("mpv_load_file_at failed: {e}");
        }
    }

    fn playlist_play_index(&self, index: i64) {
        let _ = self.bridge().mpv_playlist_play_index(index);
    }

    fn playlist_remove(&self, index: i64) {
        let _ = self.bridge().mpv_playlist_remove(index);
    }

    fn playlist_move(&self, from: i64, to: i64) {
        let _ = self.bridge().mpv_playlist_move(from, to);
    }

    fn seek(&self, position: f64) {
        let _ = self.bridge().mpv_seek(position);
    }

    fn set_pause(&self, paused: bool) {
        let _ = self.bridge().mpv_set_pause(paused);
    }

    fn set_volume(&self, volume: f64) {
        self.cached_volume
            .store(volume.to_bits(), Ordering::Relaxed);
        let _ = self.bridge().mpv_set_volume(volume);
    }

    fn get_volume(&self) -> f64 {
        f64::from_bits(self.cached_volume.load(Ordering::Relaxed))
    }

    fn set_audio_filters(&self, value: &str) {
        let _ = self.bridge().mpv_set_audio_filters(value);
    }

    fn stop(&self) {
        let _ = self.bridge().mpv_stop();
    }

    fn is_shutdown(&self) -> bool {
        self.shutdown.load(Ordering::Acquire)
    }

    fn demuxer_cache_time(&self) -> Option<f64> {
        // Real value via libmpv's `demuxer-cache-time` property. Polled at
        // 500ms by `prefetch::wait_for_source_drain` while the live transcode
        // session is draining — so worst case ~2/sec, negligible. With
        // ExoPlayer this fell through to None and the ceiling absorbed the
        // wait; libmpv unlocks the real drain detection.
        match self.bridge().mpv_demuxer_cache_time() {
            Ok(v) => v,
            Err(e) => {
                log::debug!("mpv_demuxer_cache_time bridge call failed: {e}");
                None
            }
        }
    }
}
