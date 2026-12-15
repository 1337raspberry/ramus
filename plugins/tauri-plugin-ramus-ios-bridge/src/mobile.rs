//! iOS plugin glue. Methods here forward to the corresponding Swift
//! methods on `MpvBridgePlugin` via `run_mobile_plugin`. Names match the
//! `@objc` Swift selectors.

use serde::de::DeserializeOwned;
use serde::Serialize;
use tauri::{
    ipc::Channel,
    plugin::{PluginApi, PluginHandle},
    AppHandle, Runtime,
};

use crate::models::*;

// Payload shape expected by Tauri's built-in `registerListener` plugin
// method (see `mobile/ios-api/Sources/Tauri/Plugin/Plugin.swift`). The
// Swift base class owns a `listeners: [String: [Channel]]` dict and
// dispatches `trigger(_:data:)` calls to every matching channel.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RegisterListenerArgs<'a> {
    event: &'a str,
    handler: Channel<serde_json::Value>,
}

#[cfg(target_os = "ios")]
tauri::ios_plugin_binding!(init_plugin_ramus_ios_bridge);

pub fn init<R: Runtime, C: DeserializeOwned>(
    _app: &AppHandle<R>,
    api: PluginApi<R, C>,
) -> crate::Result<RamusIosBridge<R>> {
    #[cfg(target_os = "ios")]
    let handle = api.register_ios_plugin(init_plugin_ramus_ios_bridge)?;
    #[cfg(target_os = "android")]
    let handle = api.register_android_plugin("com.ramus.iosbridge", "MpvBridgePlugin")?;
    Ok(RamusIosBridge(handle))
}

/// Handle on the Swift `MpvBridgePlugin`. All methods synchronously round
/// trip to Swift via `run_mobile_plugin`, which crosses the JS bridge on
/// iOS (~1ms per call).
pub struct RamusIosBridge<R: Runtime>(PluginHandle<R>);

impl<R: Runtime> RamusIosBridge<R> {
    pub fn init_audio(&self) -> crate::Result<()> {
        self.0
            .run_mobile_plugin::<Empty>("initAudio", Empty::default())?;
        Ok(())
    }

    pub fn mpv_init(&self, args: MpvInitArgs) -> crate::Result<()> {
        self.0.run_mobile_plugin::<Empty>("mpvInit", args)?;
        Ok(())
    }

    pub fn mpv_load_file(&self, args: LoadFileArgs) -> crate::Result<()> {
        self.0.run_mobile_plugin::<Empty>("mpvLoadFile", args)?;
        Ok(())
    }

    /// Replace the playlist with `args.urls`. Android only (`mpvLoadPlaylist`
    /// has no Swift counterpart).
    pub fn mpv_load_playlist(&self, args: LoadPlaylistArgs) -> crate::Result<()> {
        self.0.run_mobile_plugin::<Empty>("mpvLoadPlaylist", args)?;
        Ok(())
    }

    /// Append `args.urls` to the playlist. Android only (`mpvAppendFiles`
    /// has no Swift counterpart).
    pub fn mpv_append_files(&self, args: LoadPlaylistArgs) -> crate::Result<()> {
        self.0.run_mobile_plugin::<Empty>("mpvAppendFiles", args)?;
        Ok(())
    }

    pub fn mpv_load_file_at(&self, args: LoadFileAtArgs) -> crate::Result<()> {
        self.0.run_mobile_plugin::<Empty>("mpvLoadFileAt", args)?;
        Ok(())
    }

    pub fn mpv_playlist_play_index(&self, index: i64) -> crate::Result<()> {
        self.0
            .run_mobile_plugin::<Empty>("mpvPlaylistPlayIndex", PlaylistIndexArgs { index })?;
        Ok(())
    }

    pub fn mpv_playlist_remove(&self, index: i64) -> crate::Result<()> {
        self.0
            .run_mobile_plugin::<Empty>("mpvPlaylistRemove", PlaylistIndexArgs { index })?;
        Ok(())
    }

    pub fn mpv_playlist_move(&self, from: i64, to: i64) -> crate::Result<()> {
        self.0
            .run_mobile_plugin::<Empty>("mpvPlaylistMove", PlaylistMoveArgs { from, to })?;
        Ok(())
    }

    pub fn mpv_seek(&self, position: f64) -> crate::Result<()> {
        self.0
            .run_mobile_plugin::<Empty>("mpvSeek", SeekArgs { position })?;
        Ok(())
    }

    pub fn mpv_set_pause(&self, paused: bool) -> crate::Result<()> {
        self.0
            .run_mobile_plugin::<Empty>("mpvSetPause", PauseArgs { paused })?;
        Ok(())
    }

    /// Toggle the platform's recovery-grace window around a playback
    /// reconnect: iOS holds a background-task assertion so the silent app
    /// isn't suspended mid-recovery; Android no-ops (the Media3
    /// foreground service already carries its own grace period).
    pub fn set_recovery_grace(&self, active: bool) -> crate::Result<()> {
        self.0
            .run_mobile_plugin::<Empty>("setRecoveryGrace", RecoveryGraceArgs { active })?;
        Ok(())
    }

    pub fn mpv_set_volume(&self, volume: f64) -> crate::Result<()> {
        self.0
            .run_mobile_plugin::<Empty>("mpvSetVolume", VolumeArgs { volume })?;
        Ok(())
    }

    pub fn mpv_get_volume(&self) -> crate::Result<f64> {
        let response: VolumeResponse = self.0.run_mobile_plugin("mpvGetVolume", Empty::default())?;
        Ok(response.volume)
    }

    /// Read mpv's `demuxer-cache-time` (seconds of forward-buffered audio
    /// past the current playback position). Returns `None` when mpv hasn't
    /// loaded a stream yet or the property is otherwise unavailable, so the
    /// prefetch worker can fall back to its fixed safety ceiling.
    pub fn mpv_demuxer_cache_time(&self) -> crate::Result<Option<f64>> {
        let response: DemuxerCacheTimeResponse = self
            .0
            .run_mobile_plugin("mpvGetDemuxerCacheTime", Empty::default())?;
        if response.value < 0.0 {
            Ok(None)
        } else {
            Ok(Some(response.value))
        }
    }

    /// mpv's `ffmpeg-version`, or `None` when mpv cannot report it.
    pub fn mpv_ffmpeg_version(&self) -> crate::Result<Option<String>> {
        let response: FfmpegVersionResponse = self
            .0
            .run_mobile_plugin("mpvGetFfmpegVersion", Empty::default())?;
        Ok(Some(response.value).filter(|v| !v.is_empty()))
    }

    pub fn mpv_get_eq_config(&self) -> crate::Result<EqConfigResponse> {
        Ok(self
            .0
            .run_mobile_plugin("mpvGetEqConfig", Empty::default())?)
    }

    pub fn mpv_set_audio_filters(&self, value: &str) -> crate::Result<()> {
        self.0.run_mobile_plugin::<Empty>(
            "mpvSetAudioFilters",
            AudioFiltersArgs {
                value: value.to_string(),
            },
        )?;
        Ok(())
    }

    pub fn mpv_set_verbose_log(&self, enabled: bool) -> crate::Result<()> {
        self.0
            .run_mobile_plugin::<Empty>("mpvSetVerboseLog", VerboseLogArgs { enabled })?;
        Ok(())
    }

    pub fn mpv_stop(&self) -> crate::Result<()> {
        self.0
            .run_mobile_plugin::<Empty>("mpvStop", Empty::default())?;
        Ok(())
    }

    /// Enter or leave the full-screen visualiser's presentation: landscape
    /// only and the home indicator auto-hidden while `active`, with the
    /// idle timer held off only while `keep_awake` (a repeat enter updates
    /// just that); the app's usual orientations and screen timeout
    /// afterwards. iOS only — the Android plugin has no counterpart.
    pub fn set_visualizer_presentation(&self, active: bool, keep_awake: bool) -> crate::Result<()> {
        self.0.run_mobile_plugin::<Empty>(
            "setVisualizerPresentation",
            VisualizerPresentationArgs { active, keep_awake },
        )?;
        Ok(())
    }

    /// Show the native full-screen visualiser over the web view (iOS). An
    /// error means it can't draw (no Metal, or its shaders failed to
    /// compile), and the caller falls back to the page's own visualiser.
    pub fn show_native_visualizer(&self, args: &impl Serialize) -> crate::Result<()> {
        self.0.run_mobile_plugin::<Empty>("showNativeVisualizer", args)?;
        Ok(())
    }

    /// Change the native visualiser's backdrop colours or play state, or
    /// clear its frames; each field applies only when present.
    pub fn update_native_visualizer(&self, args: &impl Serialize) -> crate::Result<()> {
        self.0.run_mobile_plugin::<Empty>("updateNativeVisualizer", args)?;
        Ok(())
    }

    /// Take the native visualiser down; a no-op when it isn't showing.
    pub fn hide_native_visualizer(&self) -> crate::Result<()> {
        self.0
            .run_mobile_plugin::<Empty>("hideNativeVisualizer", Empty::default())?;
        Ok(())
    }

    /// Hand a batch of decoded spectrum frames to the native visualiser.
    pub fn push_spectrum_frames(&self, payload: &impl Serialize) -> crate::Result<()> {
        self.0.run_mobile_plugin::<Empty>("pushSpectrumFrames", payload)?;
        Ok(())
    }

    /// Hand an audible-clock tick to the native visualiser.
    pub fn push_audible(&self, payload: &impl Serialize) -> crate::Result<()> {
        self.0.run_mobile_plugin::<Empty>("pushAudible", payload)?;
        Ok(())
    }

    pub fn dismiss_keyboard(&self) -> crate::Result<()> {
        self.0
            .run_mobile_plugin::<Empty>("dismissKeyboard", Empty::default())?;
        Ok(())
    }

    /// Ask for the fold's state to be sent to the page again (a folding
    /// phone's `ramus-hinge` page event). iOS only: Android has no handler.
    pub fn report_hinge(&self) -> crate::Result<()> {
        self.0
            .run_mobile_plugin::<Empty>("reportHinge", Empty::default())?;
        Ok(())
    }

    /// Play a named haptic effect. iOS only: Android has no handler.
    pub fn haptic(&self, effect: &str, value: Option<f64>) -> crate::Result<()> {
        self.0.run_mobile_plugin::<Empty>(
            "haptic",
            HapticArgs {
                effect: effect.to_string(),
                value,
            },
        )?;
        Ok(())
    }

    pub fn show_native_search_bar(
        &self,
        initial_query: &str,
        top: f64,
        width: f64,
    ) -> crate::Result<()> {
        self.0.run_mobile_plugin::<Empty>(
            "showNativeSearchBar",
            ShowSearchBarArgs {
                initial_query: initial_query.to_string(),
                top,
                width,
            },
        )?;
        Ok(())
    }

    pub fn hide_native_search_bar(&self) -> crate::Result<()> {
        self.0
            .run_mobile_plugin::<Empty>("hideNativeSearchBar", Empty::default())?;
        Ok(())
    }

    /// Present `url` in an in-app sign-in sheet. It stays up until
    /// `dismiss_web_auth`, or until the user closes it, which dispatches
    /// `webAuthClosed` on the page's window. iOS only.
    pub fn present_web_auth(&self, url: &str) -> crate::Result<()> {
        self.0.run_mobile_plugin::<Empty>(
            "presentWebAuth",
            PresentWebAuthArgs {
                url: url.to_string(),
            },
        )?;
        Ok(())
    }

    pub fn dismiss_web_auth(&self) -> crate::Result<()> {
        self.0
            .run_mobile_plugin::<Empty>("dismissWebAuth", Empty::default())?;
        Ok(())
    }

    pub fn now_playing_update(&self, metadata: NowPlayingMetadata) -> crate::Result<()> {
        self.0
            .run_mobile_plugin::<Empty>("nowPlayingUpdate", metadata)?;
        Ok(())
    }

    /// The home-screen widget's folder in the shared App Group container,
    /// created if needed; `None` when the build has no App Group.
    pub fn widget_container_path(&self) -> crate::Result<Option<String>> {
        let response: WidgetContainerResponse = self
            .0
            .run_mobile_plugin("widgetContainerPath", Empty::default())?;
        Ok(Some(response.path).filter(|p| !p.is_empty()))
    }

    /// Ask WidgetKit to re-read the widget's snapshot.
    pub fn widget_reload(&self) -> crate::Result<()> {
        self.0
            .run_mobile_plugin::<Empty>("widgetReload", Empty::default())?;
        Ok(())
    }

    pub fn now_playing_clear(&self) -> crate::Result<()> {
        self.0
            .run_mobile_plugin::<Empty>("nowPlayingClear", Empty::default())?;
        Ok(())
    }

    /// Push the current accent colour down to the OS media widget.
    /// Android applies it to the MediaStyle notification background;
    /// iOS ignores it (MPNowPlayingInfoCenter has no tint surface).
    pub fn set_media_accent(&self, r: u8, g: u8, b: u8) -> crate::Result<()> {
        self.0
            .run_mobile_plugin::<Empty>("setMediaAccent", MediaAccentArgs { r, g, b })?;
        Ok(())
    }

    /// Read a keychain item. Returns `None` on miss (Swift side resolves
    /// missing items as an empty string, which we translate here so callers
    /// don't have to carry that convention).
    pub fn keychain_read(&self, account: &str) -> crate::Result<Option<String>> {
        let response: KeychainReadResponse = self.0.run_mobile_plugin(
            "keychainRead",
            KeychainAccountArgs {
                account: account.to_string(),
            },
        )?;
        if response.value.is_empty() {
            Ok(None)
        } else {
            Ok(Some(response.value))
        }
    }

    pub fn keychain_write(&self, account: &str, value: &str) -> crate::Result<bool> {
        let response: KeychainBoolResponse = self.0.run_mobile_plugin(
            "keychainWrite",
            KeychainWriteArgs {
                account: account.to_string(),
                value: value.to_string(),
            },
        )?;
        Ok(response.ok)
    }

    pub fn keychain_delete(&self, account: &str) -> crate::Result<bool> {
        let response: KeychainBoolResponse = self.0.run_mobile_plugin(
            "keychainDelete",
            KeychainAccountArgs {
                account: account.to_string(),
            },
        )?;
        Ok(response.ok)
    }

    /// Snapshot of the most recent NWPathMonitor update. Returns the
    /// `default` shape (everything false / empty) before NWPathMonitor has
    /// fired its first event. The same payload arrives over the
    /// `networkPathChange` channel on every subsequent transition.
    pub fn get_network_info(&self) -> crate::Result<NetworkInfoResponse> {
        Ok(self
            .0
            .run_mobile_plugin("getNetworkInfo", Empty::default())?)
    }

    /// Set `NSURLIsExcludedFromBackupKey` on the given filesystem path so
    /// iCloud / iTunes backups skip the file. Called after a user download
    /// lands to keep tens of GB of music out of backups.
    pub fn exclude_from_backup(&self, path: &str) -> crate::Result<bool> {
        let response: KeychainBoolResponse = self.0.run_mobile_plugin(
            "excludeFromBackup",
            crate::models::ExcludeBackupArgs {
                path: path.to_string(),
            },
        )?;
        Ok(response.ok)
    }

    /// Attach a `Channel` to an event name that the Swift plugin emits
    /// via `trigger(_:data:)`. The channel's callback is invoked on
    /// every matching event with the JSON-serialised data. Used by the
    /// Rust-side event pump for mpv property changes and remote-command
    /// callbacks.
    pub fn register_listener(
        &self,
        event: &str,
        handler: Channel<serde_json::Value>,
    ) -> crate::Result<()> {
        self.0.run_mobile_plugin::<Empty>(
            "registerListener",
            RegisterListenerArgs { event, handler },
        )?;
        Ok(())
    }
}
