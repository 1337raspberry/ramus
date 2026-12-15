pub mod auto_sync;
pub mod cast;
pub mod commands;
pub mod events;

// Desktop (macOS/Windows/Linux) uses souvlaki for system media controls;
// iOS gets a Swift-plugin bridge to MPNowPlayingInfoCenter + MPRemoteCommandCenter.
// Android bridges to Kotlin MpvBridgePlugin (Media3/MediaSession + foreground service).
#[cfg(desktop)]
pub mod media_controls;
#[cfg(target_os = "ios")]
#[path = "media_controls_ios.rs"]
pub mod media_controls;
#[cfg(target_os = "android")]
#[path = "media_controls_android.rs"]
pub mod media_controls;

// libmpv is loaded at runtime via `libloading` on desktop (see mpv_ffi.rs).
// Mobile (iOS + Android) delegates to a native `MpvBridgePlugin` (Swift
// MPVKit on iOS, Kotlin JNI to libmpv.so on Android) via Tauri IPC. The
// platform-specific `mpv_ios.rs` / `mpv_android.rs` modules share their
// event-channel plumbing through `mpv_mobile.rs`.
#[cfg(target_os = "ios")]
pub mod keychain_ios;
#[cfg(desktop)]
pub mod mpv_controller;
#[cfg(desktop)]
pub mod mpv_ffi;
#[cfg(target_os = "ios")]
pub mod mpv_ios;
#[cfg(target_os = "android")]
pub mod mpv_android;
#[cfg(mobile)]
pub mod mpv_mobile;

pub mod ios_backup;
pub mod native_visualizer;
pub mod now_playing_keeper;
pub mod prefetch;
pub mod queue_persist;
pub mod session_reporter;
pub mod stall_watchdog;
pub mod state;
pub mod widget;

/// Cheap "is the internet reachable" probe. Races bare-TCP connects to
/// well-known, always-on endpoints (Cloudflare 1.1.1.1 and Google 8.8.8.8).
/// First success wins; if both time out within `per_host_timeout`, the
/// machine is genuinely offline and there's no point grinding through a
/// 30s Plex discovery. Much faster than HTTP since we skip TLS entirely.
pub(crate) async fn internet_reachable(per_host_timeout: std::time::Duration) -> bool {
    let candidates = ["1.1.1.1:443", "8.8.8.8:443"];
    let mut set = tokio::task::JoinSet::new();
    for addr in candidates {
        set.spawn(async move {
            tokio::time::timeout(per_host_timeout, tokio::net::TcpStream::connect(addr))
                .await
                .is_ok_and(|r| r.is_ok())
        });
    }
    while let Some(res) = set.join_next().await {
        if let Ok(true) = res {
            return true;
        }
    }
    false
}

use std::sync::Arc;

use tauri::AppHandle;

use ramus_core::playback::media_keys::{MediaKeyHandler, MediaMetadata};
use ramus_core::playback::mpv::MpvCallbacks;
use ramus_core::models::PlaybackStatus;
use ramus_core::playback::player::RecoverOutcome;

use crate::events::{
    emit_playback_audible, emit_playback_buffering, emit_playback_position, emit_playback_state,
    PlaybackAudiblePayload, PlaybackPositionPayload, PlaybackStatePayload,
};
use crate::media_controls::MediaControlsRef;
#[cfg(desktop)]
use crate::mpv_controller::MpvController;
#[cfg(desktop)]
use crate::mpv_ffi::MpvLib;
use crate::prefetch::PrefetchHandle;
use crate::session_reporter::ReporterRef;

/// Deferred-population slot for the prefetch control handle. `main.rs` builds
/// the empty slot and populates it after `spawn_worker()` returns; mpv callback
/// closures read the slot to pump commands (natural-advance / skip / cancel)
/// into the worker.
pub type PrefetchHandleRef = Arc<parking_lot::Mutex<Option<PrefetchHandle>>>;

/// Create an AudioPlayer backed by libmpv with Tauri event callbacks.
///
/// `prefetch_handle_ref` is a deferred slot: `main.rs` passes an empty
/// `Arc<Mutex<None>>` and populates it after `spawn_worker()` returns.
///
/// Desktop builds construct a real `MpvController` via `libloading` +
/// the shared mpv handle. iOS builds construct an `IosMpvPlayer` that
/// delegates to the Swift plugin (MPVKit). The callback wiring is
/// identical on both platforms, so only the final construction diverges.
/// Flip the platform recovery-grace window around a playback reconnect.
///
/// On iOS the `audio` background mode keeps a backgrounded app alive only
/// while audio is actually rendering — the moment a reconnect goes silent,
/// the OS suspends the process and freezes every timer and monitor the
/// recovery relies on. The grace window holds a background-task assertion
/// (~30 s of runway) across the reload/hold so short outages can recover
/// unattended. Android needs nothing: the Media3 foreground service keeps
/// its own grace period after playback pauses, stops, or fails. Desktop
/// processes aren't suspended at all.
///
/// The flag tracks the held state so only real transitions cross the
/// bridge — callers may invoke this redundantly (every position tick
/// checks it).
fn set_recovery_grace(
    app: &AppHandle,
    flag: &std::sync::atomic::AtomicBool,
    active: bool,
) {
    if flag.swap(active, std::sync::atomic::Ordering::AcqRel) == active {
        return;
    }
    #[cfg(target_os = "ios")]
    {
        use tauri_plugin_ramus_ios_bridge::RamusIosBridgeExt;
        // Safe from mpv event callbacks on iOS: they run on the main
        // thread and the Swift side hops to main itself (same pattern as
        // the now-playing pushes). The Android no-bridge-from-callbacks
        // rule doesn't apply — this arm never compiles there.
        if let Err(e) = app.ramus_ios_bridge().set_recovery_grace(active) {
            log::warn!("setRecoveryGrace({active}) failed: {e}");
        }
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = app;
    }
}

/// Install the `ConnectionMonitor`'s three callbacks.
///
/// Must be called from **every** path that starts the monitor. There are two:
/// the session-restore branch in `setup()` (which only runs when a server
/// config is already stored) and `finalize_onboarding` (the only one that
/// runs on a fresh install). Registering these separately let the onboarding
/// path drift into a stripped-down copy, so a fresh install spent its entire
/// first session — until the next app launch — without the client repoint,
/// the reachability flips, or the recovered edge. Keep
/// them here, together, so a new recovery mechanism can't reach one path and
/// miss the other.
pub(crate) fn install_connection_callbacks(app: &AppHandle, state: &crate::state::AppState) {
    let monitor_player = state.player.clone();
    let monitor_client = state.client.clone();
    let monitor_reachable = state.server_reachable.clone();
    let monitor_app = app.clone();
    let monitor_settings_for_changed = state.settings.clone();
    let monitor_prefetch = state.prefetch_handle.clone();
    let monitor_mc = state.media_controls.clone();
    let monitor_reanchor = state.mc_reanchor.clone();
    let monitor_grace = state.recovery_grace.clone();
    state.connection_monitor.set_on_connection_changed(std::sync::Arc::new(
        move |url, token, is_local, _is_http| {
            let is_remote = !is_local;
            // Repoint the shared API client too — timeline reports, art
            // and sync all ride it, and it otherwise keeps
            // addressing the dead connection until the next full startup
            // probe.
            monitor_client.set_server_url(Some(url.clone()));
            monitor_client.set_token(Some(token.clone()));
            monitor_player.update_server_connection(url, token, is_remote);
            // A different connection is a different set of bandwidth
            // conditions — drop the adaptive step before the resweep so
            // entries rebuild under the user's configured policy and the
            // new link gets measured on its own merits.
            monitor_player.clear_bandwidth_degrade();
            monitor_player.rewrite_stale_playlist_urls();
            // rewrite_stale_playlist_urls skips the current entry to avoid
            // disrupting playback, but an in-flight transcode session
            // pointing at the dead upstream stays loaded — mpv hangs for the
            // full `network-timeout=15` before file-ended retry kicks in.
            // This forces a fresh load of the current track too. Cached and
            // stopped paths no-op internally.
            //
            // Everything below is gated on a live track actually being
            // reloaded: a stopped/cached track or a coalesced-away reload
            // (return false) must not freeze the OS scrubber (which would
            // resurrect a ghost "paused" card after the queue ended on
            // desktop souvlaki), leave a stale re-anchor armed, or arm a
            // stale scanner. The reload has already stamped the resume point
            // into the player position, so reading position() after the call
            // still freezes at the right value.
            if monitor_player.force_reload_current_track() {
                // Freeze the OS now-playing scrubber: the reload stops and
                // restarts the track, but nothing else reports that, so the
                // system would keep extrapolating position forward as if
                // still playing. `on_position_change` re-anchors it once
                // audio resumes (via the `mc_reanchor` flag).
                if let Some(ref mc) = *monitor_mc.lock() {
                    mc.update_playback_state(false, monitor_player.position());
                }
                monitor_reanchor.store(true, std::sync::atomic::Ordering::Release);
                // Reconnecting — drive the scanning indicator until audio
                // flows again (a position tick clears it frontend-side).
                emit_playback_buffering(&monitor_app, true);
                // Hold the process awake through the reload gap (iOS
                // background-task assertion; no-op elsewhere).
                set_recovery_grace(&monitor_app, &monitor_grace, true);
            }
            monitor_prefetch.notify_skip();
            monitor_reachable.store(true, std::sync::atomic::Ordering::Release);
            let offline_manual = monitor_settings_for_changed.read().offline_mode;
            crate::events::emit_connection_status(
                &monitor_app,
                crate::events::ConnectionStatusPayload {
                    online: true,
                    offline_mode_manual: offline_manual,
                    effective_offline: offline_manual,
                },
            );
            log::info!("monitor: updated player connection (is_remote={is_remote})");
        },
    ));

    // Flip reachable=false when all connections fail.
    let lost_reachable = state.server_reachable.clone();
    let lost_app = app.clone();
    let lost_settings = state.settings.clone();
    state.connection_monitor.set_on_connection_lost(std::sync::Arc::new(move || {
        lost_reachable.store(false, std::sync::atomic::Ordering::Release);
        let offline_manual = lost_settings.read().offline_mode;
        crate::events::emit_connection_status(
            &lost_app,
            crate::events::ConnectionStatusPayload {
                online: false,
                offline_mode_manual: offline_manual,
                effective_offline: true,
            },
        );
        log::info!("monitor: connection lost");
    }));

    // Same-URI recovery: the active connection verifies healthy again after
    // a Lost verdict. A remote/cloud server's URI is identical before and
    // after an outage, so on_connection_changed can never announce this —
    // without the edge, reachability stays latched false and held playback
    // waits for a manual tap. Mirrors the changed handler minus the
    // URL/playlist swap (nothing went stale; playback just needs a kick).
    let rec_player = state.player.clone();
    let rec_reachable = state.server_reachable.clone();
    let rec_app = app.clone();
    let rec_settings = state.settings.clone();
    let rec_prefetch = state.prefetch_handle.clone();
    let rec_grace = state.recovery_grace.clone();
    state.connection_monitor.set_on_connection_recovered(std::sync::Arc::new(move || {
        // The outage invalidates whatever the adaptive layer measured
        // beforehand; let the restored link earn its own verdict. Must
        // precede the reload below, which resolves its URL under whatever
        // policy is in force at that moment — clearing afterwards would
        // leave the recovered track on the stale degraded bitrate for its
        // whole remainder. Mirrors the connection-changed handler.
        rec_player.clear_bandwidth_degrade();
        // Resume whatever the outage interrupted. No-op when nothing is
        // held/stalled or the user paused during the outage. The reload
        // stamps the resume point; the now-playing keeper re-anchors the OS
        // scrubber once position ticks flow again.
        if rec_player.recover_interrupted_playback() {
            emit_playback_buffering(&rec_app, true);
            // Keep the process awake until audio flows (first position tick
            // releases it).
            set_recovery_grace(&rec_app, &rec_grace, true);
        }
        // Fresh prefetch cycle: re-checks targets and clears the per-cycle
        // failure set.
        rec_prefetch.notify_skip();
        rec_reachable.store(true, std::sync::atomic::Ordering::Release);
        let offline_manual = rec_settings.read().offline_mode;
        crate::events::emit_connection_status(
            &rec_app,
            crate::events::ConnectionStatusPayload {
                online: true,
                offline_mode_manual: offline_manual,
                effective_offline: offline_manual,
            },
        );
        log::info!("monitor: connection recovered");
    }));
}

pub fn create_mpv_player(
    app_handle: AppHandle,
    prefetch_handle_ref: PrefetchHandleRef,
    mc_reanchor: Arc<std::sync::atomic::AtomicBool>,
    recovery_grace: Arc<std::sync::atomic::AtomicBool>,
    native_visualizer: Arc<crate::native_visualizer::NativeVisualizerLink>,
) -> (
    Arc<ramus_core::playback::player::AudioPlayer>,
    ReporterRef,
    MediaControlsRef,
) {
    let app1 = app_handle.clone();
    let app2 = app_handle.clone();
    let app3 = app_handle.clone();
    let app4 = app_handle.clone();
    let app5 = app_handle.clone();
    let app6 = app_handle.clone();
    let app7 = app_handle.clone();
    let app8 = app_handle.clone();

    // `mc_reanchor` is moved into `on_position_change`; clone it for the
    // file-ended recovery path, which arms the same re-anchor.
    let reanchor_fe = mc_reanchor.clone();

    // Recovery-grace flag: opened by the reconnect entry points
    // (file-ended reload/hold here, connection failover in the monitor
    // handler), closed by the first position tick (audio flowing again)
    // or the stopped teardown.
    let grace_pos = recovery_grace.clone();
    let grace_idle = recovery_grace.clone();
    let grace_fe = recovery_grace;

    // The player is needed inside callbacks but owns the MpvController. A
    // shared Arc populated after construction breaks the cycle.
    let player_ref: Arc<
        parking_lot::Mutex<Option<Arc<ramus_core::playback::player::AudioPlayer>>>,
    > = Arc::new(parking_lot::Mutex::new(None));
    let pr1 = player_ref.clone();
    let pr2 = player_ref.clone();
    let pr3 = player_ref.clone();
    let pr4 = player_ref.clone();
    let pr5 = player_ref.clone();
    let pr6 = player_ref.clone();
    let pr7 = player_ref.clone();
    let pr8 = player_ref.clone();
    let pr9 = player_ref.clone();

    // Deferred session reporter; populated after player construction.
    let reporter_ref: ReporterRef = Arc::new(parking_lot::Mutex::new(None));
    let sr1 = reporter_ref.clone();
    let sr2 = reporter_ref.clone();
    let sr3 = reporter_ref.clone();
    let sr4 = reporter_ref.clone();

    // Deferred media controls; populated after window creation in main.rs.
    let media_controls_ref: MediaControlsRef = Arc::new(parking_lot::Mutex::new(None));
    let mc1 = media_controls_ref.clone();
    let mc2 = media_controls_ref.clone();
    let mc3 = media_controls_ref.clone();
    let mc4 = media_controls_ref.clone();
    let mc5 = media_controls_ref.clone();
    let mc6 = media_controls_ref.clone();

    let ph1 = prefetch_handle_ref.clone();
    let ph2 = prefetch_handle_ref.clone();

    let nv_frames = native_visualizer.clone();
    let nv_audible = native_visualizer;

    let callbacks = Arc::new(MpvCallbacks {
        on_position_change: Some(Box::new(move |pos| {
            if let Some(ref p) = *pr1.lock() {
                p.handle_position_change(pos);
                // Playback is on another device; its poll owns the UI.
                if crate::cast::is_casting(&app1) {
                    return;
                }
                let dur = p.duration();
                // `p.position()` (the `position_base`-remapped value), NOT the
                // raw callback `pos`: a transcode `offset=` resume stream is
                // 0-based, so raw `pos` would report the seek bar back at 0:00
                // even though the track is playing from its resume point.
                emit_playback_position(
                    &app1,
                    PlaybackPositionPayload {
                        position: p.position(),
                        duration: dur,
                    },
                );
                // A connection-failover reload freezes the OS now-playing
                // scrubber (rate=0); the first position tick once audio is
                // flowing again re-anchors it to the true position so it
                // resumes from the truth instead of staying frozen. Uses
                // `p.position()` (not raw `pos`) so a transcode offset
                // resume's remapped timeline is respected.
                if mc_reanchor.swap(false, std::sync::atomic::Ordering::AcqRel) {
                    if let Some(ref mc) = *mc5.lock() {
                        // Real status, not a hardcoded rate=1: a user pause
                        // can land between the reload and this first tick,
                        // and the re-anchor must not overrule it.
                        let playing = p.state().status == PlaybackStatus::Playing;
                        mc.update_playback_state(playing, p.position());
                    }
                }
                // Audio is flowing — release the recovery-grace window if
                // one is open. Transition-guarded internally, so the
                // per-tick call is one atomic load in the common case.
                set_recovery_grace(&app1, &grace_pos, false);
            }
        })),
        on_duration_change: Some(Box::new(move |dur| {
            if let Some(ref p) = *pr2.lock() {
                let old_dur = p.duration();
                p.handle_duration_change(dur);
                // Playback is on another device; its poll owns the UI.
                if crate::cast::is_casting(&app2) {
                    return;
                }
                // Read back from the player AFTER handle_duration_change —
                // mpv's report is rejected when we have a metadata duration
                // (Plex tag is stable; mpv's chunked-Opus estimate flutters).
                // Emitting the raw `dur` here would bypass that gating and
                // ship the jitter straight to the frontend's seek bar.
                let effective_dur = p.duration();
                let pos = if old_dur == 0.0 { 0.0 } else { p.position() };
                emit_playback_position(
                    &app2,
                    PlaybackPositionPayload {
                        position: pos,
                        duration: effective_dur,
                    },
                );

                // Push full metadata to OS media controls once the real duration
                // is known (fires shortly after track change). Carry the REAL
                // playback status: a hardcoded `is_playing=true` here poisons
                // the OS transport state during a paused failover/reload — the
                // lock screen then believes rate=1 and its toggle button sends
                // pause (a no-op against an already-paused player) forever.
                if let Some(ref mc) = *mc1.lock() {
                    let state = p.state();
                    if let Some(ref track) = state.current_track {
                        let playing = state.status == PlaybackStatus::Playing;
                        let meta =
                            MediaMetadata::from_track(track, pos, effective_dur, playing);
                        mc.update_metadata(&meta);
                    }
                }
            }
        })),
        on_spectrum_frames: Some(Box::new(move |frames| {
            // Remap + quantise under one player lock, then either emit the
            // batch to the page or, while the native visualiser is active,
            // forward it to Swift instead — never both. On desktop this
            // runs on the mpv event-loop thread (mpv_controller.rs's
            // dedicated event-polling thread); on iOS, on the main thread,
            // since Swift dispatches the `mpvTapLines` trigger there before
            // the IPC channel calls back into this closure. Android never
            // reaches it: its libmpv build carries none of the tap's
            // filters, so the tap is never installed. Nothing here is
            // spawned, so the async-runtime rule for mpv callbacks doesn't
            // apply.
            if let Some(ref p) = *pr8.lock() {
                let (epoch, mapped) = p.map_tap_frames(frames);
                if mapped.is_empty() {
                    return;
                }
                let payload = crate::events::SpectrumFramesPayload {
                    epoch,
                    band_count: ramus_core::playback::spectrum_tap::TapConfig::default()
                        .normalised()
                        .bands as u32,
                    channels: ramus_core::playback::spectrum_tap::TAP_CHANNELS as u32,
                    frames: mapped,
                };
                if nv_frames.is_active() {
                    nv_frames.forward(
                        crate::native_visualizer::NativeVisualizerPush::Frames(payload),
                    );
                } else {
                    crate::events::emit_spectrum_frames(&app7, payload);
                }
            }
        })),
        on_audible_change: Some(Box::new(move |pts| {
            if let Some(ref p) = *pr9.lock() {
                if let Some(audible) = p.handle_audible_change(pts) {
                    let payload = PlaybackAudiblePayload {
                        epoch: audible.epoch,
                        position: audible.position,
                    };
                    if nv_audible.is_active() {
                        nv_audible.forward(
                            crate::native_visualizer::NativeVisualizerPush::Audible(payload),
                        );
                    } else {
                        emit_playback_audible(&app8, payload);
                    }
                }
            }
        })),
        on_playlist_pos_change: Some(Box::new(move |pos| {
            if let Some(ref p) = *pr3.lock() {
                // A `false` return is not a real advance (invalid index, the
                // start_at phantom, or our own current-track reload). Skip the
                // track-switch emit, metadata refresh, prefetch nudge and
                // session report — otherwise a failover resume looks like a
                // track restart and the UI snaps to 0:00.
                if !p.handle_playlist_pos_change(pos) {
                    return;
                }
                // Playback is on another device; its poll owns the UI.
                if crate::cast::is_casting(&app3) {
                    return;
                }
                let state = p.state();
                emit_playback_state(
                    &app3,
                    PlaybackStatePayload {
                        status: format!("{:?}", state.status).to_lowercase(),
                        current_track: state.current_track.clone(),
                        queue_index: state.queue_index,
                    },
                );

                // A real advance moved the queue pointer — record it now so a
                // restart resumes on this track rather than the previous one.
                // The periodic writer only tracks position.
                crate::queue_persist::save_soon(&app3);

                // Push metadata to lock screen immediately. With gapless
                // prefetch, on_duration_change may have already fired (for
                // the old current_track), and won't re-fire if the duration
                // is unchanged — so this is the only chance to update. Real
                // status, not a hardcoded `true`: an advance while paused
                // (skip from the lock screen, sticky mpv pause) must not
                // tell the OS the player is running.
                if let Some(ref mc) = *mc4.lock() {
                    if let Some(ref track) = state.current_track {
                        let dur = p.duration();
                        let playing = state.status == PlaybackStatus::Playing;
                        let meta = MediaMetadata::from_track(track, 0.0, dur, playing);
                        mc.update_metadata(&meta);
                    }
                }

                // Nudge the prefetch worker: a natural advance shifts the
                // lookahead window, potentially bringing a new uncached target
                // into scope. The worker starts a fresh cycle if idle, or lets
                // the running serial loop pick up the shift on its next iteration.
                if let Some(ref handle) = *ph1.lock() {
                    handle.notify_natural_advance();
                }

                // Session reporting: close out the outgoing track and open
                // the new one. The player records the transition snapshot
                // (outgoing track + its final position) at mutation time —
                // both for natural advances and for manual skips, which
                // update `current_track` synchronously long before this
                // event arrives and are therefore invisible to any
                // before/after comparison made here. No snapshot means a
                // queue reload, which play_tracks already reported.
                if let Some(ref reporter) = *sr1.lock() {
                    if let Some((prev, prev_pos, prev_dur)) = p.take_pending_transition() {
                        reporter.track_transition(
                            &prev,
                            prev_pos,
                            prev_dur,
                            state.current_track.as_ref(),
                            &p.play_session_id(),
                        );
                    }
                }
            }
        })),
        on_pause_change: Some(Box::new(move |paused| {
            if let Some(ref p) = *pr4.lock() {
                // An ignored report is about a player that has never been
                // given our tracks — a restored queue still waiting to
                // materialise. The payload below is derived from the raw
                // mpv flag, so emitting it anyway would announce the
                // restored track as playing (frozen seek bar, no audio) and
                // push the same lie to the OS transport, which is exactly
                // what the guard inside exists to stop.
                if !p.handle_pause_change(paused) {
                    return;
                }
                // Playback is on another device; its poll owns the UI.
                if crate::cast::is_casting(&app4) {
                    return;
                }
                let state = p.state();
                emit_playback_state(
                    &app4,
                    PlaybackStatePayload {
                        status: if paused {
                            "paused".to_string()
                        } else {
                            "playing".to_string()
                        },
                        current_track: state.current_track,
                        queue_index: state.queue_index,
                    },
                );

                if let Some(ref reporter) = *sr2.lock() {
                    if paused {
                        reporter.playback_paused();
                    } else {
                        reporter.playback_resumed();
                    }
                }

                if let Some(ref mc) = *mc2.lock() {
                    mc.update_playback_state(!paused, p.position());
                }
            }
        })),
        on_idle_active: Some(Box::new(move || {
            if let Some(ref p) = *pr5.lock() {
                // Capture before the teardown zeroes them — the reporter
                // needs the track that just finished at its final position.
                let ended_track = p.state().current_track.clone();
                let ended_pos = p.position();
                let ended_dur = p.duration();

                // A held player's mpv going idle is expected (the failed
                // stream ended and the auto-advance walk ran out of
                // playlist), not a queue completion: skip the entire
                // stopped teardown. The track didn't finish (no scrobble),
                // the lock-screen card must survive (it's the paused
                // hold), and prefetch stays armed for the recovery.
                if !p.handle_idle_active() {
                    return;
                }

                // Taken only after the verdict: a declined idle must leave
                // the snapshot for the pos-change event that consumes it.
                let pending = p.take_pending_transition();
                // Playback is on another device; its poll owns the UI.
                if crate::cast::is_casting(&app5) {
                    return;
                }

                emit_playback_state(
                    &app5,
                    PlaybackStatePayload {
                        status: "stopped".to_string(),
                        current_track: None,
                        queue_index: 0,
                    },
                );

                if let Some(ref reporter) = *sr3.lock() {
                    // Close the last track's session at its true final
                    // position (scrobbling if it crossed the threshold). A
                    // skip off the queue end clears `current_track` before
                    // mpv goes idle, so the live capture above is empty —
                    // the player's transition snapshot covers that path.
                    let sid = p.play_session_id();
                    if let Some((prev, pos, dur)) = pending {
                        reporter.track_transition(&prev, pos, dur, None, &sid);
                    } else if let Some(ref track) = ended_track {
                        reporter.track_transition(track, ended_pos, ended_dur, None, &sid);
                    } else {
                        reporter.playback_stopped();
                    }
                }

                if let Some(ref mc) = *mc3.lock() {
                    mc.clear();
                }

                // Queue finished; stop the prefetch worker until the next queue loads.
                if let Some(ref handle) = *ph2.lock() {
                    handle.notify_cancel();
                }

                // A real stop ends any recovery window — there is nothing
                // left to recover, so stop holding the process awake.
                set_recovery_grace(&app5, &grace_idle, false);
            }
        })),
        on_file_loaded: Some(Box::new(move || {
            if let Some(ref p) = *pr6.lock() {
                p.handle_file_loaded();
            }
        })),
        on_file_ended: Some(Box::new(move |reason| {
            if let Some(ref p) = *pr7.lock() {
                let outcome = p.handle_file_ended(reason);
                // Playback is on another device; its poll owns the UI.
                if crate::cast::is_casting(&app6) {
                    return;
                }
                match outcome {
                    RecoverOutcome::Reloading(pos) => {
                        // A resume-at-position reload was issued. Freeze the OS
                        // now-playing scrubber at the resume point (rate=0) and
                        // arm the re-anchor so the first position tick once
                        // audio flows again snaps it to the truth — otherwise
                        // it sails forward through the reload gap as if playing.
                        if let Some(ref mc) = *mc6.lock() {
                            mc.update_playback_state(false, pos);
                        }
                        reanchor_fe.store(true, std::sync::atomic::Ordering::Release);
                        // Show the scanning indicator during the reconnect gap.
                        // Status stays "playing" through a resume reload, so the
                        // frontend's own starvation heuristic is slow to catch
                        // it — this drives the scanner immediately. Cleared on
                        // the first position tick once audio flows again.
                        emit_playback_buffering(&app6, true);
                        // Reconnect in flight while the app may be silent —
                        // hold the process awake for the retry window.
                        set_recovery_grace(&app6, &grace_fe, true);
                    }
                    RecoverOutcome::Held(pos) => {
                        // Recovery exhausted; the track is paused holding its
                        // position (a play tap re-attempts). Reflect paused to
                        // the OS controls, the in-app seek bar AND the Plex
                        // session reporter — the hold sets the logical status
                        // without an mpv pause event, so `on_pause_change`
                        // never fires and the reporter would otherwise keep
                        // sending "playing" timelines at a frozen position
                        // for as long as the hold lasts.
                        if let Some(ref mc) = *mc6.lock() {
                            mc.update_playback_state(false, pos);
                        }
                        if let Some(ref reporter) = *sr4.lock() {
                            reporter.playback_paused();
                        }
                        let state = p.state();
                        emit_playback_state(
                            &app6,
                            PlaybackStatePayload {
                                status: "paused".to_string(),
                                current_track: state.current_track,
                                queue_index: state.queue_index,
                            },
                        );
                        // The hold is silent by design; keep the process
                        // awake so the watchdog can retry the recovery.
                        // Best-effort — the OS reclaims the assertion after
                        // its grant (~30 s) and the hold then waits for a
                        // user wake, same as before.
                        set_recovery_grace(&app6, &grace_fe, true);
                    }
                    RecoverOutcome::Skipped | RecoverOutcome::None => {}
                }
            }
        })),
    });

    // Platform split: desktop loads libmpv at runtime via `libloading`;
    // mobile (iOS + Android) delegates to a native `MpvBridgePlugin` that
    // owns the libmpv handle. The `AudioPlayer` surface is identical
    // across all three.
    #[cfg(desktop)]
    let player = {
        // `MpvLib::load()` returns a multi-line string listing every path
        // it tried; surface that verbatim if it fails.
        let mpv_lib = Arc::new(MpvLib::load().unwrap_or_else(|e| panic!("{e}")));
        let ca_file = ramus_core::playback::ca_bundle::mpv_ca_file();
        let mpv = MpvController::new(mpv_lib, callbacks, ca_file.as_deref())
            .expect("Failed to initialize libmpv");
        Arc::new(ramus_core::playback::player::AudioPlayer::new(Arc::new(
            mpv,
        )))
    };
    #[cfg(target_os = "ios")]
    let player = {
        let ios_mpv = crate::mpv_ios::IosMpvPlayer::new(app_handle.clone(), callbacks)
            .expect("failed to initialise iOS mpv bridge");
        Arc::new(ramus_core::playback::player::AudioPlayer::new(Arc::new(
            ios_mpv,
        )))
    };
    #[cfg(target_os = "android")]
    let player = {
        let android_mpv = crate::mpv_android::AndroidMpvPlayer::new(app_handle.clone(), callbacks)
            .expect("failed to initialise Android mpv bridge");
        Arc::new(ramus_core::playback::player::AudioPlayer::new(Arc::new(
            android_mpv,
        )))
    };

    *player_ref.lock() = Some(player.clone());

    (player, reporter_ref, media_controls_ref)
}

/// Adapter letting `SearchEngine` read the genre mapper through the shared
/// `RwLock`. Reads lazily — returns `None` before the mapper loads,
/// equivalent to passing no expander at all.
struct SharedGenreExpander {
    mapper: Arc<parking_lot::RwLock<Option<ramus_core::genre::mapper::GenreMapper>>>,
}

impl ramus_core::search::engine::GenreExpander for SharedGenreExpander {
    fn expand_genre(&self, name: &str) -> Option<std::collections::HashSet<String>> {
        self.mapper.read().as_ref()?.expand_genre(name)
    }
}

/// Tauri app entry point, shared by the desktop binary (`main.rs`) and the
/// iOS static-library build (`#[tauri::mobile_entry_point]` exports it as
/// `start_app` for the generated Xcode project).
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    use parking_lot::RwLock;
    use tauri::Manager;

    use ramus_core::cache::db::CacheDatabase;
    use ramus_core::cache::sync::SyncEngine;
    use ramus_core::genre::mapper::GenreMapper;
    use ramus_core::models::PlexServer;
    use ramus_core::plex::auth;
    use ramus_core::plex::client::PlexClient;
    use ramus_core::plex::connection::ConnectionMonitor;
    use ramus_core::plex::token_store::{TokenKey, TokenStore};
    use ramus_core::search::engine::SearchEngine;

    use crate::state::AppState;

    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .format_timestamp_millis()
        .init();

    let builder = tauri::Builder::default()
        .manage(events::WebviewVisibility::default())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_ramus_ios_bridge::init());

    // Window-state persistence is only meaningful on desktop — mobile has no
    // resizable window, and the plugin crate isn't linked on mobile targets.
    #[cfg(desktop)]
    let builder = builder.plugin(
        tauri_plugin_window_state::Builder::new()
            .with_state_flags(
                // POSITION excluded: upstream bug tauri-apps/tauri#14822 hangs
                // with decorations:false on macOS, and borderless position
                // restore is unreliable on Windows.
                tauri_plugin_window_state::StateFlags::SIZE
                    | tauri_plugin_window_state::StateFlags::MAXIMIZED,
            )
            .build(),
    );

    builder
        .setup(|app| {
            let app_handle = app.handle().clone();

            // Android: seed the config-dir override before anything in
            // ramus-core touches `config_dir()`. The `directories` crate
            // returns `None` on Android, so `ProjectDirs::from` would
            // otherwise fail with `NoConfigDir`. Tauri's `PathResolver`
            // resolves `app_data_dir()` to `activity.dataDir` —
            // `/data/user/0/<package>/` — i.e. the parent of `files/`,
            // not `files/` itself. Anything reading these paths from the
            // Kotlin side must compare against `activity.dataDir`, NOT
            // `activity.filesDir`, or the prefix check will silently
            // reject every image-cache path (see `loadArtworkBytes`).
            #[cfg(target_os = "android")]
            {
                use tauri::Manager;
                let dir = app_handle
                    .path()
                    .app_data_dir()
                    .expect("android: app_data_dir() must succeed — without it auth, DB, and cache are all broken");
                ramus_core::plex::token_store::set_config_dir(dir);
            }

            // Register the iOS keychain backend before any `TokenStore::new()`
            // call. On desktop this is a no-op — `TokenStore` uses the
            // file+AES backend and never touches the global slot.
            #[cfg(target_os = "ios")]
            crate::keychain_ios::register(&app_handle);

            // Register the iOS backup-exclusion backend so downloaded audio
            // files stay out of iCloud / iTunes backups. Desktop is a no-op.
            #[cfg(target_os = "ios")]
            crate::ios_backup::register_ios(&app_handle);

            // Force-fit the UIWindow to the full screen on iOS. The shared
            // `tauri.conf.json` sets `width: 1200, height: 800` for desktop,
            // which tao's iOS window constructor respects verbatim, leaving
            // an empty strip below the app. tao's `set_inner_size` is a
            // no-op on iOS and `WebviewWindow::set_fullscreen` only compiles
            // on `cfg(desktop)`, so we reach into the WKWebView's view
            // controller via `with_webview`, walk up to the UIWindow, and
            // resize it with `setFrame: [[UIScreen mainScreen] bounds]`.
            #[cfg(target_os = "ios")]
            {
                use tauri::Manager;
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.with_webview(|pw| {
                        // Capture as usize so the closure is Send + 'static; we
                        // cast back to pointers on the main thread inside the
                        // dispatched block.
                        let vc_ptr = pw.view_controller() as usize;
                        let webview_ptr = pw.inner() as usize;

                        dispatch2::DispatchQueue::main().exec_async(move || unsafe {
                            use objc2::msg_send;
                            use objc2::runtime::AnyObject;
                            use objc2_core_foundation::CGRect;

                            let vc = vc_ptr as *mut AnyObject;
                            let webview = webview_ptr as *mut AnyObject;
                            if vc.is_null() || webview.is_null() {
                                return;
                            }
                            let root_view: *mut AnyObject = msg_send![vc, view];
                            if root_view.is_null() {
                                return;
                            }
                            let win: *mut AnyObject = msg_send![root_view, window];
                            if win.is_null() {
                                return;
                            }
                            let uiscreen_cls = objc2::runtime::AnyClass::get(
                                std::ffi::CStr::from_bytes_with_nul_unchecked(b"UIScreen\0"),
                            );
                            let Some(uiscreen_cls) = uiscreen_cls else {
                                return;
                            };
                            let main_screen: *mut AnyObject = msg_send![uiscreen_cls, mainScreen];
                            if main_screen.is_null() {
                                return;
                            }
                            let bounds: CGRect = msg_send![main_screen, bounds];

                            // Flexible W|H so future resizes (rotation, keyboard)
                            // propagate through all three layers.
                            // 2 = UIViewAutoresizingFlexibleWidth
                            // 16 = UIViewAutoresizingFlexibleHeight
                            let flexible: u64 = 2 | 16;
                            let _: () = msg_send![root_view, setAutoresizingMask: flexible];
                            let _: () = msg_send![
                                webview,
                                setTranslatesAutoresizingMaskIntoConstraints: true
                            ];
                            let _: () = msg_send![webview, setAutoresizingMask: flexible];

                            let _: () = msg_send![win, setFrame: bounds];
                            let _: () = msg_send![root_view, setFrame: bounds];
                            let _: () = msg_send![webview, setFrame: bounds];

                            // Disable the scrollView's automatic content-inset
                            // adjustment. By default iOS sets it to `Automatic`,
                            // which inserts padding for the safe area on top of
                            // our CSS — and the scrollView only recomputes that
                            // padding on a layout event (keyboard focus, rotate).
                            // With `viewport-fit=cover` + explicit
                            // `env(safe-area-inset-*)` CSS, we own the safe-area
                            // handling and iOS should stay out of it.
                            //   Never = 2
                            let scroll_view: *mut AnyObject = msg_send![webview, scrollView];
                            if !scroll_view.is_null() {
                                let never: i64 = 2;
                                let _: () = msg_send![
                                    scroll_view,
                                    setContentInsetAdjustmentBehavior: never
                                ];
                            }

                            // Force the scrollView inside WKWebView to recompute
                            // its viewport + safe-area insets. Without this,
                            // CSS `100dvh` and `env(safe-area-inset-*)` return
                            // stale values until UIKit fires a layout event
                            // (keyboard focus, rotation).
                            let _: () = msg_send![root_view, setNeedsLayout];
                            let _: () = msg_send![webview, setNeedsLayout];
                            let _: () = msg_send![root_view, layoutIfNeeded];
                            let _: () = msg_send![webview, layoutIfNeeded];
                        });
                    });
                }
            }

            // Restore persistent client_identifier, or generate a new one.
            let id_path = ramus_core::plex::token_store::config_dir()
                .ok()
                .map(|d| d.join("client_id.txt"));

            let client_identifier = id_path
                .as_ref()
                .and_then(|p| std::fs::read_to_string(p).ok())
                .unwrap_or_else(|| {
                    let id = uuid::Uuid::new_v4().to_string();
                    if let Some(ref p) = id_path {
                        let _ = std::fs::create_dir_all(p.parent().unwrap());
                        let _ = std::fs::write(p, &id);
                    }
                    id
                });

            let client = Arc::new(PlexClient::new(client_identifier));
            let connection_monitor = Arc::new(ConnectionMonitor::new(client.clone()));
            // App-wide metadata client (album art, LRCLIB lyrics, media-control
            // artwork). Everything through it is small, so aggressive timeouts
            // are safe — and load-bearing: cellular handoffs black-hole TCP
            // connections without erroring, and a timeout-less request then
            // hangs indefinitely. Six such hung art fetches starve the
            // frontend's fixed-slot art limiter and blank album art for the
            // whole session. `read_timeout` (time between bytes) rather than a
            // tight total timeout so a slow-but-flowing response still
            // completes; LRCLIB's tighter per-request timeout overrides these.
            let http_client = reqwest::Client::builder()
                .connect_timeout(std::time::Duration::from_secs(10))
                .read_timeout(std::time::Duration::from_secs(30))
                .timeout(std::time::Duration::from_secs(60))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new());

            // Dedicated prefetch HTTP client with a 300s per-request timeout so
            // large FLAC files on slower LAN segments don't time out mid-download.
            // Separate from the app-wide client so prefetch's retry profile
            // doesn't leak into metadata fetches. `read_timeout` (time between
            // bytes) so a mid-body dead connection errors out promptly instead
            // of wedging the serial worker for the full 300s — the downloader's
            // own resume-with-Range retry loop takes over from there. A
            // slow-but-flowing body never trips it (the clock resets per byte).
            let prefetch_http_client = reqwest::Client::builder()
                .connect_timeout(std::time::Duration::from_secs(10))
                .read_timeout(std::time::Duration::from_secs(30))
                .timeout(std::time::Duration::from_secs(300))
                .tcp_nodelay(true)
                .build()
                .unwrap_or_else(|_| reqwest::Client::new());

            let prefetch_handle_ref: Arc<
                parking_lot::Mutex<Option<crate::prefetch::PrefetchHandle>>,
            > = Arc::new(parking_lot::Mutex::new(None));
            // Signals `on_position_change` to re-anchor the OS now-playing
            // scrubber after a connection-failover reload froze it.
            let mc_reanchor = Arc::new(std::sync::atomic::AtomicBool::new(false));
            // Whether the platform recovery-grace window is held open (iOS
            // background-task assertion while a reconnect is in flight).
            let recovery_grace = Arc::new(std::sync::atomic::AtomicBool::new(false));
            // Whether the native full-screen visualiser (iOS) is showing,
            // and the queue that forwards the spectrum to it.
            let native_visualizer = crate::native_visualizer::NativeVisualizerLink::new();
            let (player, reporter_ref, media_controls_ref) = create_mpv_player(
                app_handle.clone(),
                prefetch_handle_ref.clone(),
                mc_reanchor.clone(),
                recovery_grace.clone(),
                native_visualizer.clone(),
            );

            // Spawn the long-lived prefetch worker and wire its control handle
            // back into the callbacks.
            let prefetch_handle = crate::prefetch::spawn_worker(
                player.clone(),
                prefetch_http_client,
                app_handle.clone(),
            );
            *prefetch_handle_ref.lock() = Some(prefetch_handle.clone());

            // Created here rather than inline in AppState so the session
            // reporter can share it: a finished track records the play locally.
            let cache_arc: Arc<parking_lot::Mutex<Option<ramus_core::cache::db::CacheDatabase>>> =
                Arc::new(parking_lot::Mutex::new(None));

            let session_reporter = crate::session_reporter::SessionReporter::new(
                client.clone(),
                player.clone(),
                cache_arc.clone(),
            );
            *reporter_ref.lock() = Some(session_reporter.clone());

            // Load saved settings and apply playback config (defaults to Never).
            #[allow(unused_mut)]
            let mut saved_settings = ramus_core::settings::load();
            // Touch devices have no visualiser toggle, so the setting is
            // decided here. Android's libmpv build lacks the lavfi filters
            // both the tap and the equalizer need: the visualiser is always
            // off there, and so is the EQ (the UI hides it, so a value saved
            // by an earlier build could never be switched off again).
            // iOS runs the visualiser only when it is opened from the
            // now-playing menu: always on, which also clears the `true`
            // earlier builds forced into saved settings.
            #[cfg(target_os = "android")]
            {
                saved_settings.disable_spectrum = true;
                saved_settings.eq_enabled = false;
            }
            #[cfg(target_os = "ios")]
            {
                saved_settings.disable_spectrum = false;
            }
            player.update_config(saved_settings.to_playback_config());
            player.apply_equalizer(saved_settings.eq_enabled, &saved_settings.eq_bands);

            let image_cache_dir = ramus_core::plex::token_store::config_dir()
                .map(|d| d.join("image_cache"))
                .unwrap_or_else(|_| std::path::PathBuf::from("/tmp/ramus_image_cache"));
            let image_cache = ramus_core::cache::image_cache::ImageCache::load(
                image_cache_dir,
                saved_settings.image_cache_limit_bytes as u64,
            );

            let image_cache_arc = Arc::new(parking_lot::Mutex::new(image_cache));

            let state = AppState {
                client: client.clone(),
                cache: cache_arc,
                player: player.clone(),
                genre_mapper: Arc::new(RwLock::new(None)),
                search_engine: Arc::new(RwLock::new(None)),
                sync_engine: Arc::new(parking_lot::Mutex::new(None)),
                session_reporter: session_reporter.clone(),
                connection_monitor: connection_monitor.clone(),
                settings: Arc::new(RwLock::new(saved_settings)),
                image_cache: image_cache_arc.clone(),
                http_client: http_client.clone(),
                prefetch_handle,
                discovered_servers: Arc::new(parking_lot::Mutex::new(Vec::new())),
                media_controls: media_controls_ref.clone(),
                sync_in_progress: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                // Optimistic default — flipped to false by the startup probe
                // if no server answers, or by on_connection_lost callbacks
                // from the connection monitor.
                server_reachable: Arc::new(std::sync::atomic::AtomicBool::new(true)),
                recovery_grace: recovery_grace.clone(),
                mc_reanchor: mc_reanchor.clone(),
                cast: crate::cast::CastRuntime::default(),
                native_visualizer: native_visualizer.clone(),
                widget: crate::widget::WidgetPublisher::new(),
            };

            // Restore previous session. State is set synchronously (no blocking
            // network call) so the window appears immediately; a background
            // task verifies connectivity and tests alternative connections.
            if let Ok(token_store) = TokenStore::new() {
                if let Some(config) = auth::stored_server_config(&token_store) {
                    // Pick a usable starting URL. Prefer the stored activeUri
                    // when it passes the refuse_http gate, otherwise fall back
                    // to the highest-priority connection in the stored list
                    // that does. Falling back (instead of skipping the whole
                    // restore) matters: the probe has added stale / per-boot
                    // URIs to activeUri in the past (loopback ports, relay
                    // URIs that expired), and a bogus activeUri shouldn't
                    // lock the user out of their own library when the
                    // connection list still has a valid HTTPS entry.
                    let settings_snapshot = state.settings.read().clone();
                    let allow_http = !settings_snapshot.refuse_http;
                    let usable = |u: &str| {
                        url::Url::parse(u)
                            .ok()
                            .filter(|p| allow_http || p.scheme() == "https")
                    };
                    let chosen_url = config
                        .active_uri
                        .as_deref()
                        .and_then(usable)
                        .or_else(|| {
                            // activeUri unusable — take the highest-priority
                            // connection that passes. `sorted_connections`
                            // already prefers local/https.
                            ramus_core::models::PlexServer::from(&config)
                                .sorted_connections()
                                .iter()
                                .find_map(|c| usable(&c.uri))
                        });

                    if let Some(url) = chosen_url {
                        let url_str = url.as_str().trim_end_matches('/').to_string();
                        let settings = settings_snapshot;
                        let token = config.access_token.clone();
                                let client_id = client.client_identifier.clone();

                                client.set_server_url(Some(url.clone()));
                                client.set_token(Some(token.clone()));

                                player.configure(url.clone(), token, client_id);

                                let url_normalized = url_str.trim_end_matches('/');
                                let is_local = config
                                    .connections
                                    .iter()
                                    .any(|c| c.uri.trim_end_matches('/') == url_normalized && c.local);
                                player.set_remote(!is_local);

                                if let Ok(cache_dir) = ramus_core::plex::token_store::config_dir() {
                                    let db_path = cache_dir.join("library_cache.db");
                                    if let Ok(db) = CacheDatabase::open(&db_path) {
                                        let db_arc = Arc::new(db);

                                        let sync = SyncEngine::new(db_arc.clone(), client.clone());
                                        *state.sync_engine.lock() = Some(sync);

                                        let expander = Arc::new(SharedGenreExpander {
                                            mapper: state.genre_mapper.clone(),
                                        });
                                        let search =
                                            SearchEngine::new(db_arc.clone(), Some(expander));
                                        *state.search_engine.write() = Some(search);

                                        if let Ok(db2) = CacheDatabase::open(&db_path) {
                                            crate::prefetch::rehydrate_persistent_downloads(
                                                &state.player,
                                                &db2,
                                            );
                                            *state.cache.lock() = Some(db2);
                                            crate::commands::downloads::recompute_image_pins(
                                                &state,
                                            );
                                            // The setup-time publish ran before the
                                            // library was readable: repaint with the
                                            // album's colours.
                                            state.widget.notify();
                                        }
                                    }
                                }

                                // Adopt the previous session's queue. Placed
                                // after `rehydrate_persistent_downloads` so a
                                // downloaded track materialises straight to
                                // its `file://` copy instead of re-fetching.
                                // Nothing is sent to mpv here — see
                                // `AudioPlayer::restore_queue`.
                                //
                                // Only this branch needs it: a fresh install
                                // reaches `finalize_onboarding` with no stored
                                // queue to restore.
                                if settings.resume_queue_on_launch {
                                    if let Some(q) = ramus_core::playback::queue_store::load() {
                                        log::info!(
                                            "restoring queue: {} tracks, index {}, position {:.1}s",
                                            q.tracks.len(),
                                            q.index,
                                            q.position
                                        );
                                        player.restore_queue(q.tracks, q.index, q.position);
                                    }
                                }

                                // Load genre mapper; prefer custom genres if configured.
                                let custom_mapper = (settings.genre_source == ramus_core::models::GenreSource::Custom)
                                    .then(ramus_core::settings::load_custom_genres)
                                    .flatten()
                                    .and_then(|data| GenreMapper::from_json_bytes(&data).ok());

                                let mapper = custom_mapper.or_else(|| {
                                    let open_json = include_bytes!("../data/open.json");
                                    GenreMapper::from_json_bytes(open_json).ok()
                                });
                                if let Some(m) = mapper {
                                    *state.genre_mapper.write() = Some(m);
                                }

                                // plex.tv auth token for monitor re-discovery.
                                let auth_token = token_store
                                    .read(TokenKey::AuthToken)
                                    .unwrap_or_default();

                                let allow_http = !settings.refuse_http;
                                let plex_server = PlexServer::from(&config);
                                connection_monitor.set_allow_http(allow_http);
                                let bg_auth_token = auth_token.clone();

                                install_connection_callbacks(&app_handle, &state);
                                connection_monitor.start(
                                    plex_server.clone(),
                                    url_str.clone(),
                                    auth_token,
                                );

                                // Background: try local first, then stored URI, then full test.
                                let bg_client = client.clone();
                                let bg_url = url.clone();
                                let bg_token = config.access_token.clone();
                                let bg_monitor = connection_monitor.clone();
                                let bg_settings = state.settings.clone();
                                let bg_player = state.player.clone();
                                let bg_reachable = state.server_reachable.clone();
                                let bg_app = app_handle.clone();
                                tauri::async_runtime::spawn(async move {
                                    let allow_http = !bg_settings.read().refuse_http;

                                    let apply_connection =
                                        |conn: &ramus_core::models::PlexServerConnection| -> bool {
                                            if let Ok(new_url) = url::Url::parse(&conn.uri) {
                                                if bg_client.token().is_some() {
                                                    bg_client.set_server_url(Some(new_url.clone()));
                                                    let is_remote = !conn.local;
                                                    // Push the chosen URL into the player too —
                                                    // the initial `configure()` runs against
                                                    // whatever URL was cached at session-restore
                                                    // time, which can be stale (e.g. a 127.0.0.1
                                                    // probe from a previous failed attempt). Without
                                                    // this, `resolve_url` keeps building transcode
                                                    // URLs against the stale host and every
                                                    // playback request hits "Connection refused".
                                                    // ConnectionMonitor's on_connection_changed
                                                    // covers later failovers; this covers initial
                                                    // restore.
                                                    bg_player.update_server_connection(
                                                        new_url.clone(),
                                                        bg_token.clone(),
                                                        is_remote,
                                                    );
                                                    log::info!(
                                                        "connected via {} (is_remote={})",
                                                        conn.uri, is_remote,
                                                    );
                                                    ramus_core::plex::auth::patch_stored_config(
                                                        None,
                                                        Some(&conn.uri),
                                                    );
                                                    bg_monitor.update_active_uri(conn.uri.clone());
                                                    return true;
                                                }
                                            }
                                            false
                                        };

                                    let mut failed: std::collections::HashSet<String> = std::collections::HashSet::new();
                                    // Normalize for comparison — url::Url adds a trailing slash.
                                    let normalize = |s: &str| s.trim_end_matches('/').to_string();

                                    // 1. Try local connections first (~2s timeout).
                                    let local_conns: Vec<_> = plex_server
                                        .sorted_connections()
                                        .into_iter()
                                        .filter(|c| c.local)
                                        .filter(|c| allow_http || c.protocol == "https")
                                        .collect();

                                    if !local_conns.is_empty() {
                                        log::debug!(
                                            "trying {} local connection(s) first",
                                            local_conns.len(),
                                        );
                                        for conn in &local_conns {
                                            if bg_client
                                                .test_connection(
                                                    &conn.uri,
                                                    &bg_token,
                                                    Some(std::time::Duration::from_secs(2)),
                                                )
                                                .await
                                            {
                                                let conn = (*conn).clone();
                                                if apply_connection(&conn) {
                                                    return;
                                                }
                                            }
                                            log::debug!("local connection failed: {}", conn.uri);
                                            failed.insert(normalize(&conn.uri));
                                        }
                                    }

                                    // 2. Try stored activeUri (skip if already tested as local).
                                    let stored_normalized = normalize(bg_url.as_str());
                                    if !failed.contains(&stored_normalized) {
                                        log::debug!("testing stored connection: {}", bg_url);
                                        if bg_client
                                            .test_connection(
                                                bg_url.as_str(),
                                                &bg_token,
                                                Some(std::time::Duration::from_secs(3)),
                                            )
                                            .await
                                        {
                                            let is_local = plex_server
                                                .connections
                                                .iter()
                                                .any(|c| normalize(&c.uri) == stored_normalized && c.local);
                                            bg_player.set_remote(!is_local);
                                            // Pin the verified URI on the monitor too;
                                            // steps 1 and 3 do this via apply_connection,
                                            // and without it the next evaluate_connection
                                            // cycle would diff against a stale baseline
                                            // and re-probe a known-good URI.
                                            bg_monitor.update_active_uri(bg_url.to_string());
                                            log::debug!(
                                                "stored connection ok (is_remote={})",
                                                !is_local,
                                            );
                                            return;
                                        }
                                        failed.insert(stored_normalized);
                                    } else {
                                        log::debug!("skipping stored connection (already failed): {}", bg_url);
                                    }

                                    // Abort if logged out during probes.
                                    if bg_client.token().is_none() {
                                        return;
                                    }

                                    // 3. Test remaining cached connections (skip already-failed).
                                    let remaining: Vec<_> = plex_server
                                        .connections
                                        .iter()
                                        .filter(|c| !failed.contains(&normalize(&c.uri)))
                                        .cloned()
                                        .collect();

                                    if remaining.is_empty() && !plex_server.connections.is_empty() {
                                        log::debug!("all cached connections already tested, skipping to re-discovery");
                                    } else if !remaining.is_empty() {
                                        log::info!(
                                            "testing {} remaining cached connection(s) (skipped {} already failed)",
                                            remaining.len(),
                                            failed.len(),
                                        );
                                        let filtered_server = ramus_core::models::PlexServer {
                                            connections: remaining,
                                            ..plex_server.clone()
                                        };
                                        let (best, _is_http) = bg_client
                                            .find_best_connection(&filtered_server, allow_http, true)
                                            .await;
                                        if let Some(conn) = best {
                                            if apply_connection(&conn) {
                                                return;
                                            }
                                        }
                                    }

                                    // 4. Re-discover from plex.tv. Skipped if
                                    // we can't reach it — no stored auth
                                    // token, or a cheap internet probe fails
                                    // (airplane mode, dead router). Either
                                    // way we fall through to the offline
                                    // emit at the end. LAN-only Plex setups
                                    // with no internet still got through
                                    // steps 1–3 above.
                                    let can_rediscover = if bg_auth_token.is_empty() {
                                        log::warn!("cannot re-discover from plex.tv — no auth token stored");
                                        false
                                    } else if !internet_reachable(std::time::Duration::from_secs(1)).await {
                                        log::info!(
                                            "startup probe: internet unreachable, skipping plex.tv re-discovery"
                                        );
                                        false
                                    } else {
                                        true
                                    };
                                    if can_rediscover {
                                        log::info!("no cached alternatives, re-discovering from plex.tv");
                                        // Cap re-discovery at 5s. The reqwest
                                        // default is ~30s which felt glacial
                                        // on a boot where plex.tv is slow.
                                        let rediscover = tokio::time::timeout(
                                            std::time::Duration::from_secs(5),
                                            bg_client.discover_servers(&bg_auth_token),
                                        )
                                        .await;
                                        if let Ok(Ok(servers)) = rediscover {
                                        if let Some(found) = servers
                                            .iter()
                                            .find(|s| s.machine_identifier == plex_server.machine_identifier)
                                        {
                                            log::debug!(
                                                "re-discovered server with {} connection(s)",
                                                found.connections.len(),
                                            );
                                            let (best, _is_http) = bg_client
                                                .find_best_connection(found, allow_http, true)
                                                .await;
                                            if let Some(conn) = best {
                                                if apply_connection(&conn) {
                                                    bg_monitor.update_server(found.clone());
                                                    ramus_core::plex::auth::patch_stored_config(
                                                        Some(&found.connections),
                                                        None,
                                                    );
                                                    // Connected via plex.tv — skip the
                                                    // fall-through offline emit below.
                                                    return;
                                                }
                                            } else {
                                                log::warn!(
                                                    "re-discovered server but all {} connection(s) failed",
                                                    found.connections.len(),
                                                );
                                            }
                                        } else {
                                            log::warn!(
                                                "server {} not found in {} re-discovered server(s)",
                                                plex_server.machine_identifier,
                                                servers.len(),
                                            );
                                        }
                                    } else {
                                        log::warn!("plex.tv re-discovery failed");
                                    }
                                    } // end if can_rediscover

                                    // Fall-through: none of the four probe
                                    // paths connected. Flip the reachability
                                    // flag and notify the UI so it can enter
                                    // offline mode.
                                    bg_reachable
                                        .store(false, std::sync::atomic::Ordering::Release);
                                    let offline_manual = bg_settings.read().offline_mode;
                                    crate::events::emit_connection_status(
                                        &bg_app,
                                        crate::events::ConnectionStatusPayload {
                                            online: false,
                                            offline_mode_manual: offline_manual,
                                            effective_offline: true,
                                        },
                                    );
                                });
                    }
                }
            }

            let auto_sync_settings = state.settings.clone();
            let auto_sync_engine = state.sync_engine.clone();
            let auto_sync_flag = state.sync_in_progress.clone();

            // macOS: opt the borderless main NSWindow into native fullscreen.
            // With `decorations: false` the window is created with a borderless
            // style mask and `collectionBehavior = default`, which does NOT
            // include `.fullScreenPrimary` — so macOS refuses fullscreen entirely
            // (green button no-op, View > Enter Full Screen disabled, moving
            // between Spaces ignored). Setting the flag once the window exists
            // makes `setFullscreen(true)` from JS work.
            //
            // Raw objc2 `msg_send!` avoids objc2-app-kit's feature-flag gating.
            // Only two calls are needed and the value of
            // NSWindowCollectionBehaviorFullScreenPrimary (1 << 7 = 128) is
            // stable Apple API.
            #[cfg(target_os = "macos")]
            {
                use objc2::msg_send;
                use objc2::runtime::AnyObject;

                // NSWindowCollectionBehaviorFullScreenPrimary from AppKit.
                const FULL_SCREEN_PRIMARY: usize = 1 << 7;

                if let Some(window) = app.get_webview_window("main") {
                    if let Ok(ns_window_ptr) = window.ns_window() {
                        let ns_window = ns_window_ptr as *mut AnyObject;
                        if !ns_window.is_null() {
                            unsafe {
                                let current: usize = msg_send![ns_window, collectionBehavior];
                                let _: () = msg_send![
                                    ns_window,
                                    setCollectionBehavior: current | FULL_SCREEN_PRIMARY
                                ];
                            }
                        }
                    }

                    // Drop the window shadow. A borderless window has no
                    // titlebar geometry for AppKit to derive a cached shadow
                    // from, so the window server computes it from the
                    // window's alpha instead — and on macOS 26 it re-runs
                    // that full-window blur on every display refresh, not
                    // just when the content changes. Measured idle on the
                    // library view: ~45% GPU with the shadow, ~0% without
                    // (and ~0% with the shadow on a titled window, which is
                    // the alternative if the drop shadow is ever wanted
                    // back). macOS only: on Windows the shadow flag also
                    // controls the undecorated window's border.
                    let _ = window.set_shadow(false);
                }
            }

            // OS media controls (Now Playing overlay + media keys). Desktop
            // registers MPRemoteCommandCenter / SMTC / MPRIS listeners via
            // souvlaki; iOS subscribes to events emitted by the Swift plugin
            // and pushes metadata through `MPNowPlayingInfoCenter` via the
            // plugin's `nowPlayingUpdate` method; Android is a no-op stub
            // pending a Media3/MediaSession integration.
            #[cfg(desktop)]
            let mc_result = crate::media_controls::create_media_controls(
                #[cfg(target_os = "windows")]
                &app.get_webview_window("main").expect("main window must exist"),
                app_handle.clone(),
                player.clone(),
                image_cache_arc,
                client.clone(),
                http_client,
            );
            #[cfg(any(target_os = "ios", target_os = "android"))]
            let mc_result = crate::media_controls::create_media_controls(
                app_handle.clone(),
                player.clone(),
                image_cache_arc,
                client.clone(),
                http_client,
            );
            match mc_result {
                Ok(handle) => {
                    *media_controls_ref.lock() = Some(handle);
                    log::info!("media controls initialized");
                }
                Err(e) => {
                    log::warn!("media controls unavailable: {e}");
                }
            }

            app.manage(state);

            // Pick a cast back up if one was active when ramus last quit.
            tauri::async_runtime::spawn(crate::cast::lifecycle::resume_on_launch(
                app_handle.clone(),
            ));

            session_reporter.ensure_loop_spawned();

            crate::auto_sync::spawn(
                app.handle().clone(),
                auto_sync_settings,
                auto_sync_engine,
                auto_sync_flag,
            );

            // Mobile: NWPathMonitor (iOS) / ConnectivityManager.NetworkCallback
            // (Android) → ConnectionMonitor failover + cellular signal for
            // `should_transcode`. Without this, moving from Wi-Fi to cellular
            // leaves the app pointed at a now-unreachable LAN URL and mpv
            // hangs on TCP. Listener registration requires `AppState`, so it
            // has to land after `app.manage(state)`.
            #[cfg(any(target_os = "ios", target_os = "android"))]
            if let Err(e) = crate::mpv_mobile::register_network_listener(&app_handle) {
                log::warn!("failed to register network path listener: {e}");
            }

            // iOS: the native visualiser's forwarding thread and its
            // tap-to-close relay.
            #[cfg(target_os = "ios")]
            {
                crate::native_visualizer::spawn_forwarder(
                    app_handle.clone(),
                    native_visualizer.clone(),
                );
                if let Err(e) = crate::native_visualizer::register_dismiss_listener(&app_handle) {
                    log::warn!("failed to register the native visualiser listener: {e}");
                }
            }

            // Stall watchdog: if mpv reports `Playing` but no `time-pos`
            // events arrive for STALL_THRESHOLD_SECS, fire a connection
            // re-evaluation. Catches transcode hangs (where prefetch never
            // runs to detect the failure itself) and any other case where
            // mpv is silently stuck.
            crate::stall_watchdog::spawn(app_handle.clone());

            // Now-playing keeper: freezes the OS lock-screen / Control Center
            // scrubber at the true position whenever mid-track audio stalls
            // (a hiccup or the failover reload gap), so it stops sailing
            // forward as if still playing, and re-syncs it on resume.
            crate::now_playing_keeper::spawn(app_handle.clone());

            // Queue persistence: records the playing position on a slow
            // ticker so a restart resumes mid-track. Structural changes
            // (new queue, append/remove, track advance) write immediately
            // from their own call sites.
            crate::queue_persist::spawn(app_handle.clone());

            // Home-screen widget: publish the restored state, then let any
            // widget intent that launched the app go ahead.
            {
                let state = app.state::<AppState>();
                state.widget.attach(app_handle.clone());
                state.widget.publish_now();
            }
            crate::widget::ffi::mark_ready(app_handle.clone());

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            // auth
            commands::auth::start_oauth,
            commands::auth::poll_oauth,
            commands::auth::discover_servers,
            commands::auth::test_server,
            commands::auth::connect_to_discovered,
            commands::auth::connect_manual_url,
            commands::auth::find_music_libraries,
            commands::auth::finalize_onboarding,
            commands::auth::is_authenticated,
            commands::auth::logout,
            // library
            commands::library::get_genre_tree,
            commands::library::get_albums_for_genre,
            commands::library::get_albums_for_genre_names,
            commands::library::get_all_albums,
            commands::library::get_albums_for_artist,
            commands::library::get_albums_for_artist_name,
            commands::library::get_albums_for_year,
            commands::library::get_tracks_for_album,
            commands::library::get_track,
            commands::library::get_all_artists,
            commands::library::get_filtered_genre_tree,
            commands::library::toggle_album_favourite,
            commands::library::toggle_track_favourite,
            commands::library::get_favourite_tracks,
            commands::library::get_album_genres,
            commands::library::get_album,
            commands::library::get_random_album,
            commands::library::get_filtered_random_album,
            commands::library::get_art_url,
            commands::library::get_album_colors,
            commands::library::set_album_palette,
            commands::library::set_album_art_colors,
            commands::library::get_cache_stats,
            commands::library::get_distinct_countries,
            commands::library::get_all_collection_names,
            commands::library::get_album_collections,
            commands::library::add_album_to_collection,
            commands::library::remove_album_from_collection,
            commands::library::get_genre_suggestions,
            commands::library::expand_genre_to_library_tags,
            // playlists
            commands::playlists::get_playlists,
            commands::playlists::get_playlist_items,
            commands::playlists::create_playlist,
            commands::playlists::create_smart_playlist,
            commands::crates::estimate_crate,
            commands::crates::create_crate_playlist,
            commands::crates::get_crate_recipe,
            commands::crates::regenerate_crate_playlist,
            commands::crates::update_crate_playlist,
            commands::playlists::get_smart_filter_choices,
            commands::playlists::add_tracks_to_playlist,
            commands::playlists::remove_playlist_item,
            commands::playlists::move_playlist_item,
            commands::playlists::rename_playlist,
            commands::playlists::delete_playlist,
            // playback
            commands::playback::play_tracks,
            commands::playback::toggle_play_pause,
            commands::playback::next_track,
            commands::playback::previous_track,
            commands::playback::seek,
            commands::playback::set_volume,
            commands::playback::get_volume,
            commands::playback::append_to_queue,
            commands::playback::insert_next,
            commands::playback::remove_from_queue,
            commands::playback::move_queue_item,
            commands::playback::jump_to_queue_index,
            commands::playback::get_queue,
            commands::playback::clear_queue,
            commands::playback::flush_queue_state,
            commands::playback::apply_equalizer,
            commands::playback::get_eq_config,
            commands::playback::fetch_lyrics,
            commands::playback::get_waveform,
            commands::playback::set_media_accent,
            commands::playback::get_debug_info,
            commands::playback::foreground_resync,
            commands::playback::set_webview_visible,
            // cast
            commands::cast::list_cast_players,
            commands::cast::start_cast,
            commands::cast::get_cast_status,
            commands::cast::stop_cast,
            // spectrum (focus-mode visualiser)
            commands::spectrum::set_spectrum_tap,
            commands::spectrum::set_spectrum_tilt,
            commands::spectrum::get_spectrum_layout,
            // search
            commands::search::search,
            commands::search::search_albums_for_grid,
            // sync
            commands::sync::start_full_sync,
            commands::sync::start_incremental_sync,
            // settings
            commands::settings::get_settings,
            commands::settings::update_settings,
            commands::settings::import_custom_genres,
            commands::settings::import_custom_genres_json,
            commands::settings::get_genre_metadata,
            commands::settings::remove_custom_genres,
            commands::settings::has_custom_genres,
            commands::settings::flush_image_cache,
            commands::settings::get_image_cache_stats,
            commands::settings::clear_audio_cache,
            commands::settings::get_audio_cache_stats,
            // platform
            commands::platform::dismiss_keyboard,
            commands::platform::haptic,
            commands::platform::report_hinge,
            commands::platform::show_native_search_bar,
            commands::platform::hide_native_search_bar,
            commands::platform::set_visualizer_presentation,
            commands::visualizer::show_native_visualizer,
            commands::visualizer::update_native_visualizer,
            commands::visualizer::hide_native_visualizer,
            // acknowledgements / licenses
            commands::acknowledgements::get_acknowledgements_text,
            commands::acknowledgements::open_external_url,
            // downloads
            commands::downloads::download_track,
            commands::downloads::download_album,
            commands::downloads::download_playlist,
            commands::downloads::cancel_download,
            commands::downloads::cancel_all_downloads,
            commands::downloads::remove_download,
            commands::downloads::remove_album_downloads,
            commands::downloads::remove_all_downloads,
            commands::downloads::get_downloads_overview,
            commands::downloads::estimate_playlist,
            commands::downloads::download_bookmark,
            commands::downloads::estimate_bookmark,
            commands::downloads::get_connection_status,
        ])
        .build(tauri::generate_context!())
        .expect("error building tauri application")
        .run(|app_handle, event| {
            if let tauri::RunEvent::ExitRequested { .. } = event {
                // Flush synchronously — the periodic writer's next tick will
                // never come, and a spawned task may not run before exit.
                crate::queue_persist::save_blocking(app_handle);
                if let Some(state) = app_handle.try_state::<AppState>() {
                    state.session_reporter.stop_sync();
                    // Clear Now Playing so the OS widget disappears on quit.
                    if let Some(ref mc) = *state.media_controls.lock() {
                        mc.clear();
                    }
                }
            }
            // tao ends an Android process with `std::process::exit` right
            // after this event. libc's exit runs global destructors while the
            // WebView's and libmpv's threads are still running, and one of
            // them then locks a destroyed mutex: a FORTIFY abort on every
            // close. Android ends app processes by killing them outright, so
            // skip the destructors the same way. The queue was flushed at
            // ExitRequested.
            #[cfg(target_os = "android")]
            if let tauri::RunEvent::Exit = event {
                // SAFETY: `_exit` takes no pointers and never returns.
                unsafe { libc::_exit(0) };
            }
        });
}
