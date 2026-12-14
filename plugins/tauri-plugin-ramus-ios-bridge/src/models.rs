//! Serde payloads for Rust ↔ Swift plugin calls.
//!
//! All fields use `camelCase` over the wire because the Swift `Invoke`
//! decoder expects JSON that matches Swift property names.

use serde::{Deserialize, Serialize};

/// Used as both request and response type for methods that don't carry
/// a payload in either direction. The custom `Deserialize` swallows
/// whatever Swift sends — `null` from `invoke.resolve()`, `{}` from
/// `invoke.resolve([:])`, or any other shape — without failing. This
/// matters because Tauri's built-in methods like `registerListener`
/// resolve with `null`, and our own methods resolve with `{}`.
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Empty {}

impl<'de> Deserialize<'de> for Empty {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        serde::de::IgnoredAny::deserialize(deserializer)?;
        Ok(Empty {})
    }
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MpvInitArgs {
    /// PEM root list mpv verifies HTTPS streams against, set as
    /// `tls-ca-file`. The native side turns `tls-verify` on either way,
    /// so `None` refuses HTTPS streams instead of playing them unverified.
    pub ca_file: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadFileArgs {
    pub url: String,
    pub mode: String,
    pub options: Option<String>,
}

/// A whole playlist (or a run of appends) in one bridge call. Android only:
/// Media3 republishes its timeline on every playlist change, so loading
/// entries one call at a time costs O(N²) on the main thread.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadPlaylistArgs {
    pub urls: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadFileAtArgs {
    pub url: String,
    pub index: i64,
    pub options: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistIndexArgs {
    pub index: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistMoveArgs {
    pub from: i64,
    pub to: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeekArgs {
    pub position: f64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PauseArgs {
    pub paused: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryGraceArgs {
    pub active: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VisualizerPresentationArgs {
    pub active: bool,
    pub keep_awake: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VolumeArgs {
    pub volume: f64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioFiltersArgs {
    pub value: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerboseLogArgs {
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EqConfigResponse {
    pub frequencies: Vec<u32>,
    pub min_gain: f64,
    pub max_gain: f64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VolumeResponse {
    pub volume: f64,
}

/// Response shape for `mpvGetDemuxerCacheTime`. Negative `value` is the
/// "property unavailable" sentinel (mpv hasn't loaded a stream, or the
/// demuxer hasn't reported cache yet). The Rust side translates this to
/// `None` so callers can match on `Option<f64>`. `JSObject` doesn't allow
/// nil values, so a sentinel beats a separate availability flag.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DemuxerCacheTimeResponse {
    pub value: f64,
}

/// Response shape for `mpvGetFfmpegVersion`: an empty `value` when mpv
/// cannot report the version, for the same reason as above.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FfmpegVersionResponse {
    pub value: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeychainAccountArgs {
    pub account: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeychainWriteArgs {
    pub account: String,
    pub value: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeychainReadResponse {
    pub value: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeychainBoolResponse {
    pub ok: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExcludeBackupArgs {
    pub path: String,
}

/// A named haptic effect. `value` is the length in milliseconds of a hold
/// rumble; other effects carry none.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HapticArgs {
    pub effect: String,
    pub value: Option<f64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShowSearchBarArgs {
    pub initial_query: String,
    /// Top of the page's search view in points from the window's top edge;
    /// 0 anchors the bar at the safe area instead.
    pub top: f64,
    /// Width of the page's search view in points; 0 spans the window.
    pub width: f64,
}

#[derive(Debug, Serialize)]
pub struct PresentWebAuthArgs {
    pub url: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NowPlayingMetadata {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: f64,
    pub position: f64,
    pub is_playing: bool,
    pub cover_url: Option<String>,
}

/// Accent colour to apply to the OS media notification / lock-screen
/// widget. Components are 0–255 sRGB. Android pipes this through a
/// custom `MediaNotification.Provider` that calls
/// `setColorized(true).setColor(...)`; other platforms ignore it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaAccentArgs {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

/// Snapshot of the device's current network path. Mirrors the payload the
/// Swift NWPathMonitor handler emits via `networkPathChange`. `getNetworkInfo`
/// returns the same shape on demand. Default-everything-false because the
/// Swift side resolves with `["satisfied": false]` before the first path
/// update lands.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NetworkInfoResponse {
    /// Sorted interface names (e.g. `["en0", "lo0"]`). Empty until the
    /// first path update.
    pub interfaces: Vec<String>,
    /// `wifi` / `cellular` / `wired` / `loopback` / `other` / `none`.
    pub r#type: Option<String>,
    pub is_expensive: bool,
    pub is_constrained: bool,
    pub satisfied: bool,
}

/// Response shape for `widgetContainerPath`: the widget's folder inside the
/// shared App Group container, or an empty `path` when there is none.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WidgetContainerResponse {
    pub path: String,
}
