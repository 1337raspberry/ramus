import AVFoundation
import MediaPlayer
import Network
import RamusVisualiser
import Tauri
import UIKit
import WidgetKit
import WebKit
import os

private let log = Logger(subsystem: "com.raspsoft.ramus", category: "MpvBridgePlugin")

/// Main plugin class — registered with Tauri via the `@_cdecl` init at
/// the bottom of the file. Each `@objc` method here matches a Rust-side
/// call via `run_mobile_plugin("methodName", args)`.
///
/// The plugin owns three collaborators:
///   - `MpvController` — wraps libmpv for audio-only playback.
///   - `NowPlayingBridge` — `MPNowPlayingInfoCenter` +
///     `MPRemoteCommandCenter` wiring.
///   - implicit `AVAudioSession` — configured once on `initAudio`.
///
/// mpv events fire from the controller on a background queue; the plugin
/// forwards them to Rust via `trigger(name, data:)`, which the Rust side
/// listens to with `app.listen("plugin:ramus-ios-bridge://<name>", …)`.
class MpvBridgePlugin: Plugin {
    private var mpv: MpvController?
    private var nowPlaying: NowPlayingBridge?
    private weak var webView: WKWebView?
    private var searchBar: UISearchBar?
    /// Row holding the search bar and its Cancel button — the view that is
    /// actually added to the hierarchy.
    private var searchStrip: UIView?
    /// The strip's placement constraints, replaced when the page re-reports
    /// its slot without the bar being torn down.
    private var searchStripPlacement: [NSLayoutConstraint] = []
    private var interruptionObserver: NSObjectProtocol?
    private var pathMonitor: NWPathMonitor?
    private let pathMonitorQueue = DispatchQueue(label: "com.raspsoft.ramus.path-monitor")
    /// Snapshot of the most recent NWPath, polled by `getNetworkInfo`. The
    /// debug panel reads this synchronously to label the current network
    /// type without firing a fresh probe.
    ///
    /// `JSObject` is `[String: any JSValue]` — a Swift `Dictionary` backed
    /// by a class. `handlePathUpdate` writes it on main; `getNetworkInfo`
    /// reads it on whatever thread Tauri's IPC dispatch picks. Both
    /// accesses must go through `lastPathSnapshotLock` to avoid UB.
    private var lastPathSnapshot: JSObject = [:]
    private let lastPathSnapshotLock = NSLock()
    /// Background-task assertion held while playback recovery is in
    /// flight. The `audio` background mode keeps the process alive only
    /// while audio is actually rendering — during a reconnect the app is
    /// silent, so without this assertion iOS suspends it seconds into the
    /// outage and every timer/monitor the recovery relies on freezes.
    /// Accessed on the main queue only.
    private var recoveryGraceTask: UIBackgroundTaskIdentifier = .invalid
    private var keyboardObservers: [NSObjectProtocol] = []
    private var scrollPin: NSKeyValueObservation?
    /// What the full-screen visualiser changed, to put back when it
    /// closes; `nil` while it is closed. Accessed on the main queue only.
    private var visualizerRestore: VisualizerRestore?
    /// The native full-screen visualiser while it is shown. Main queue only.
    private var nativeVisualizer: NativeVisualizerView?
    /// Its feed, written from Tauri's command queue by the frame and clock
    /// pushes; guarded by `nativeFeedLock`.
    private var nativeFeed: NativeVisualizerFeed?
    private let nativeFeedLock = NSLock()
    /// The in-app sign-in sheet. Main queue only.
    private let webAuth = WebAuthSheet()
    /// Main queue only.
    private let haptics = Haptics()
    /// The fold's last reported state on a folding phone; `nil` on a device
    /// without one, and before the first report. Main queue only.
    private var hinge: HingeState?
    /// The side strip last sent to the page, and the timer that re-reads
    /// it. Main queue only.
    private var sentStrip: SideStrip?
    private var stripTimer: Timer?
    /// The page rectangle the native visualiser covers, when it was shown
    /// with one. Main queue only.
    private var nativeVisualizerFrame: NativeVisualizerFrame?

    override func load(webview: WKWebView) {
        self.webView = webview
        setRootOrientations(everydayOrientations)
        installHingeObserver(on: webview)
        webview.scrollView.keyboardDismissMode = .interactive
        // iOS 26 dims and blurs the top of a scroll view under the status
        // bar. The outer scroll view never scrolls (see `scrollPin`), so
        // the effect only darkens the page's own backdrop there.
        if #available(iOS 26.0, *) {
            webview.scrollView.topEdgeEffect.isHidden = true
        }
        webview.overrideUserInterfaceStyle = .dark
        Self.removeInputAccessoryView()
        installKeyboardInsetObserver()
        // All scrolling happens inside the page's own DOM scrollers — the
        // outer scroll view never legitimately moves. UIKit still scrolls
        // it to "reveal" a focused input under the keyboard, which would
        // stack with the page's own --keyboard-inset lift and shove the
        // whole UI off the top. Pin it flat instead.
        scrollPin = webview.scrollView.observe(\.contentOffset, options: [.new]) {
            scrollView, _ in
            if scrollView.contentOffset != .zero {
                scrollView.setContentOffset(.zero, animated: false)
            }
        }
    }

    deinit {
        // NWPathMonitor must be explicitly cancelled before release;
        // letting ARC drop it leaves the dispatch source live and leaks
        // the kernel network-path subscription. Same for the audio
        // session interruption observer and the keyboard observers.
        pathMonitor?.cancel()
        if let token = interruptionObserver {
            NotificationCenter.default.removeObserver(token)
        }
        for token in keyboardObservers {
            NotificationCenter.default.removeObserver(token)
        }
    }

    /// Pushes the software keyboard's overlap with the webview into the
    /// page as a `--keyboard-inset` CSS variable (px). The keyboard slides
    /// OVER the webview — it never resizes it — and WebKit's visualViewport
    /// does not report the occlusion, so bottom-anchored page UI holding a
    /// text input reads this variable to lift itself clear. Same host-push
    /// pattern as the Android activity's `--android-inset-*` variables.
    private func installKeyboardInsetObserver() {
        let center = NotificationCenter.default
        let push: (CGFloat) -> Void = { [weak self] inset in
            let js =
                "document.documentElement.style.setProperty('--keyboard-inset', '\(Int(inset.rounded()))px')"
            self?.webView?.evaluateJavaScript(js, completionHandler: nil)
        }
        keyboardObservers.append(
            center.addObserver(
                forName: UIResponder.keyboardWillChangeFrameNotification, object: nil, queue: .main
            ) { [weak self] note in
                guard let webView = self?.webView,
                    let frameValue = note.userInfo?[UIResponder.keyboardFrameEndUserInfoKey]
                        as? NSValue
                else { return }
                // The end frame arrives in screen coordinates; a hide (or a
                // detached hardware-keyboard bar) lands outside the webview,
                // so the intersection naturally reports 0.
                let endFrame = webView.convert(frameValue.cgRectValue, from: nil)
                let overlap = webView.bounds.intersection(endFrame)
                push(overlap.isNull ? 0 : overlap.height)
            })
        keyboardObservers.append(
            center.addObserver(
                forName: UIResponder.keyboardWillHideNotification, object: nil, queue: .main
            ) { _ in push(0) })
    }

    /// Swizzle WKContentView's inputAccessoryView to return nil, removing
    /// the chevron/checkmark toolbar that WKWebView adds above the keyboard.
    private static var swizzled = false
    private static func removeInputAccessoryView() {
        guard !swizzled else { return }
        swizzled = true
        guard let wkContentView = NSClassFromString("WKContentView"),
              let original = class_getInstanceMethod(wkContentView, #selector(getter: UIResponder.inputAccessoryView)),
              let replacement = class_getInstanceMethod(UIView.self, #selector(UIView._ramus_nilAccessoryView))
        else { return }
        method_exchangeImplementations(original, replacement)
    }

    // MARK: - Initialization

    @objc public func initAudio(_ invoke: Invoke) throws {
        let session = AVAudioSession.sharedInstance()
        do {
            try session.setCategory(.playback, mode: .default, options: [])
        } catch {
            invoke.reject("failed to set audio session category: \(error)")
            return
        }
        // Activation can be refused here without anything being wrong: a
        // widget button launches the app in the background, and while another
        // app owns Now Playing iOS answers "cannot interrupt others" until the
        // button's AudioPlaybackIntent runs. The session stays inactive and
        // `ensureAudioActive()` retries before playback starts; the rest of
        // this setup (remote commands, interruptions, Now Playing, path
        // monitor) doesn't depend on it.
        ensureAudioActive()

        DispatchQueue.main.async {
            UIApplication.shared.beginReceivingRemoteControlEvents()
        }

        // Idempotent re-entry: setup is one-shot, but Rust may call us
        // again on session-restore. Resolve so the awaiting IPC future
        // doesn't hang.
        if interruptionObserver != nil {
            invoke.resolve([:])
            return
        }
        interruptionObserver = NotificationCenter.default.addObserver(
            forName: AVAudioSession.interruptionNotification,
            object: session,
            queue: .main
        ) { [weak self] note in
            guard let info = note.userInfo,
                  let typeVal = info[AVAudioSessionInterruptionTypeKey] as? UInt,
                  let type = AVAudioSession.InterruptionType(rawValue: typeVal)
            else { return }
            switch type {
            case .began:
                self?.mpv?.setPause(true)
            case .ended:
                let opts = info[AVAudioSessionInterruptionOptionKey] as? UInt ?? 0
                if AVAudioSession.InterruptionOptions(rawValue: opts).contains(.shouldResume) {
                    try? session.setActive(true)
                    self?.mpv?.setPause(false)
                }
            @unknown default: break
            }
        }

        if nowPlaying == nil {
            nowPlaying = NowPlayingBridge { [weak self] name, data in
                DispatchQueue.main.async { self?.trigger(name, data: data) }
            }
        }

        startPathMonitor()

        invoke.resolve([:])
    }

    /// Activate the playback session before anything that starts sound. A
    /// no-op when it is already active; a refusal is logged and left to the
    /// next attempt, since mpv's output then simply has no audio yet.
    private func ensureAudioActive() {
        do {
            try AVAudioSession.sharedInstance().setActive(true)
        } catch {
            log.notice("audio session not activated: \(error.localizedDescription, privacy: .public)")
        }
    }

    /// Start NWPathMonitor and forward every interface change to Rust as a
    /// `networkPathChange` event. Rust's `ConnectionMonitor::handle_path_update`
    /// debounces and re-evaluates against the cached server connections — so
    /// a Wi-Fi → cellular transition flips us off the now-unreachable LAN
    /// URL and onto a remote / relay before mpv has a chance to hang on TCP.
    private func startPathMonitor() {
        guard pathMonitor == nil else { return }

        let monitor = NWPathMonitor()
        monitor.pathUpdateHandler = { [weak self] path in
            // NWPathMonitor's pathUpdateHandler is @Sendable in the iOS 17+
            // SDK, so we can't touch self directly here. Hop to main and
            // let the isolated method do the work — `path` is Sendable.
            DispatchQueue.main.async {
                self?.handlePathUpdate(path)
            }
        }
        monitor.start(queue: pathMonitorQueue)
        pathMonitor = monitor
    }

    /// Body of the NWPathMonitor handler. Runs on main; called from the
    /// monitor closure via `DispatchQueue.main.async` to keep the @Sendable
    /// closure free of non-Sendable captures (`self`, `[String: Any]`).
    private func handlePathUpdate(_ path: NWPath) {
        // Map the path's available interfaces to a stable name list so
        // Rust's `HashSet<String>` diff fires only on real transitions.
        let interfaceNames: [String] = path.availableInterfaces.map { $0.name }.sorted()

        let primaryType: String
        if path.usesInterfaceType(.wifi) {
            primaryType = "wifi"
        } else if path.usesInterfaceType(.cellular) {
            primaryType = "cellular"
        } else if path.usesInterfaceType(.wiredEthernet) {
            primaryType = "wired"
        } else if path.usesInterfaceType(.loopback) {
            primaryType = "loopback"
        } else if path.status == .satisfied {
            primaryType = "other"
        } else {
            primaryType = "none"
        }

        let payload: JSObject = [
            "interfaces": interfaceNames,
            "type": primaryType,
            "isExpensive": path.isExpensive,
            "isConstrained": path.isConstrained,
            "satisfied": path.status == .satisfied,
        ]

        lastPathSnapshotLock.lock()
        lastPathSnapshot = payload
        lastPathSnapshotLock.unlock()
        trigger("networkPathChange", data: payload)
    }

    @objc public func getNetworkInfo(_ invoke: Invoke) throws {
        lastPathSnapshotLock.lock()
        let snapshot: JSObject = lastPathSnapshot.isEmpty ? ["satisfied": false] : lastPathSnapshot
        lastPathSnapshotLock.unlock()
        invoke.resolve(snapshot)
    }

    @objc public func mpvInit(_ invoke: Invoke) throws {
        let args = try invoke.parseArgs(MpvInitArgs.self)
        if mpv == nil {
            let controller = MpvController(caFile: args.caFile)
            guard controller.isReady else {
                invoke.reject("mpv initialization failed")
                return
            }
            controller.onPositionChange = { [weak self] pos in
                DispatchQueue.main.async { self?.trigger("mpvPositionChange", data: ["position": pos]) }
            }
            controller.onDurationChange = { [weak self] dur in
                DispatchQueue.main.async { self?.trigger("mpvDurationChange", data: ["duration": dur]) }
            }
            controller.onPlaylistPosChange = { [weak self] pos in
                DispatchQueue.main.async { self?.trigger("mpvPlaylistPosChange", data: ["index": pos]) }
            }
            controller.onPauseChange = { [weak self] paused in
                DispatchQueue.main.async { self?.trigger("mpvPauseChange", data: ["paused": paused]) }
            }
            controller.onIdleActive = { [weak self] in
                DispatchQueue.main.async { self?.trigger("mpvIdleActive", data: [:]) }
            }
            controller.onFileLoaded = { [weak self] in
                DispatchQueue.main.async { self?.trigger("mpvFileLoaded", data: [:]) }
            }
            controller.onFileEnded = { [weak self] reason in
                DispatchQueue.main.async { self?.trigger("mpvFileEnded", data: ["reason": reason]) }
            }
            controller.onTapLines = { [weak self] lines in
                DispatchQueue.main.async { self?.trigger("mpvTapLines", data: ["lines": lines]) }
            }
            controller.onAudibleChange = { [weak self] pts in
                DispatchQueue.main.async { self?.trigger("mpvAudibleChange", data: ["position": pts]) }
            }
            mpv = controller
        }
        invoke.resolve([:])
    }

    // MARK: - MPV command proxies

    @objc public func mpvLoadFile(_ invoke: Invoke) throws {
        guard let mpv else {
            invoke.reject("mpv not initialized")
            return
        }
        let args = try invoke.parseArgs(LoadFileArgs.self)
        // "append" only queues; "replace" and "append-play" start playback.
        if args.mode != "append" {
            ensureAudioActive()
        }
        mpv.loadFile(args.url, mode: args.mode, options: args.options)
        invoke.resolve([:])
    }

    @objc public func mpvLoadFileAt(_ invoke: Invoke) throws {
        guard let mpv else {
            invoke.reject("mpv not initialized")
            return
        }
        let args = try invoke.parseArgs(LoadFileAtArgs.self)
        mpv.loadFileAt(args.url, index: args.index, options: args.options)
        invoke.resolve([:])
    }

    @objc public func mpvPlaylistPlayIndex(_ invoke: Invoke) throws {
        let args = try invoke.parseArgs(PlaylistIndexArgs.self)
        ensureAudioActive()
        mpv?.playlistPlayIndex(args.index)
        invoke.resolve([:])
    }

    @objc public func mpvPlaylistRemove(_ invoke: Invoke) throws {
        let args = try invoke.parseArgs(PlaylistIndexArgs.self)
        mpv?.playlistRemove(args.index)
        invoke.resolve([:])
    }

    @objc public func mpvPlaylistMove(_ invoke: Invoke) throws {
        let args = try invoke.parseArgs(PlaylistMoveArgs.self)
        mpv?.playlistMove(from: args.from, to: args.to)
        invoke.resolve([:])
    }

    @objc public func mpvSeek(_ invoke: Invoke) throws {
        let args = try invoke.parseArgs(SeekArgs.self)
        mpv?.seek(to: args.position)
        invoke.resolve([:])
    }

    @objc public func mpvSetPause(_ invoke: Invoke) throws {
        let args = try invoke.parseArgs(PauseArgs.self)
        if !args.paused {
            ensureAudioActive()
        }
        mpv?.setPause(args.paused)
        invoke.resolve([:])
    }

    @objc public func mpvSetVolume(_ invoke: Invoke) throws {
        let args = try invoke.parseArgs(VolumeArgs.self)
        mpv?.setVolume(args.volume)
        invoke.resolve([:])
    }

    @objc public func mpvGetVolume(_ invoke: Invoke) throws {
        let value = mpv?.getVolume() ?? 100.0
        invoke.resolve(["volume": value])
    }

    /// Forward `demuxer-cache-time` to Rust. Resolves with `-1.0` when the
    /// property is unavailable (no stream loaded, or demuxer hasn't filled
    /// yet); the Rust side translates that to `None`. We use a negative
    /// sentinel because `JSObject` won't accept nil values.
    @objc public func mpvGetDemuxerCacheTime(_ invoke: Invoke) throws {
        let value = mpv?.getDemuxerCacheTime() ?? -1.0
        invoke.resolve(["value": value])
    }

    /// Forward `ffmpeg-version` to Rust; an empty string when mpv cannot
    /// report it (`JSObject` won't accept nil values).
    @objc public func mpvGetFfmpegVersion(_ invoke: Invoke) throws {
        invoke.resolve(["value": mpv?.getFfmpegVersion() ?? ""])
    }

    @objc public func mpvGetEqConfig(_ invoke: Invoke) throws {
        invoke.resolve([
            "frequencies": [31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000],
            "minGain": -12.0,
            "maxGain": 12.0
        ])
    }

    @objc public func mpvSetAudioFilters(_ invoke: Invoke) throws {
        let args = try invoke.parseArgs(AudioFiltersArgs.self)
        mpv?.setAudioFilters(args.value)
        invoke.resolve([:])
    }

    @objc public func mpvSetVerboseLog(_ invoke: Invoke) throws {
        let args = try invoke.parseArgs(VerboseLogArgs.self)
        mpv?.setVerboseLog(args.enabled)
        invoke.resolve([:])
    }

    @objc public func mpvStop(_ invoke: Invoke) throws {
        mpv?.stop()
        invoke.resolve([:])
    }

    // MARK: - Now Playing

    @objc public func nowPlayingUpdate(_ invoke: Invoke) throws {
        let args = try invoke.parseArgs(NowPlayingMetadata.self)
        nowPlaying?.update(args)
        invoke.resolve([:])
    }

    @objc public func nowPlayingClear(_ invoke: Invoke) throws {
        nowPlaying?.clear()
        invoke.resolve([:])
    }

    // MARK: - Home-screen widget

    /// The widget's folder inside the App Group container named by the
    /// bundle's `RamusAppGroup` key, created if missing. Resolves an empty
    /// path when the build carries no App Group.
    @objc public func widgetContainerPath(_ invoke: Invoke) throws {
        guard let group = Bundle.main.object(forInfoDictionaryKey: "RamusAppGroup") as? String,
              !group.isEmpty,
              let root = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: group)
        else {
            invoke.resolve(["path": ""])
            return
        }
        let dir = root.appendingPathComponent("widget", isDirectory: true)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        invoke.resolve(["path": dir.path])
    }

    @objc public func widgetReload(_ invoke: Invoke) throws {
        WidgetCenter.shared.reloadTimelines(ofKind: "RamusPlayer")
        invoke.resolve([:])
    }

    // MARK: - Recovery grace

    /// Toggle the background-task assertion around a playback recovery
    /// window. Begin is idempotent (one assertion at a time); the system
    /// expiration handler releases it if recovery outlives the grant
    /// (~30 s), after which the normal suspension rules apply again.
    @objc public func setRecoveryGrace(_ invoke: Invoke) throws {
        let args = try invoke.parseArgs(RecoveryGraceArgs.self)
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            if args.active {
                self.beginRecoveryGraceTask()
            } else {
                self.endRecoveryGraceTask()
            }
        }
        invoke.resolve([:])
    }

    private func beginRecoveryGraceTask() {
        guard recoveryGraceTask == .invalid else { return }
        recoveryGraceTask = UIApplication.shared.beginBackgroundTask(withName: "ramus-recovery") {
            [weak self] in
            DispatchQueue.main.async { self?.endRecoveryGraceTask() }
        }
    }

    private func endRecoveryGraceTask() {
        guard recoveryGraceTask != .invalid else { return }
        UIApplication.shared.endBackgroundTask(recoveryGraceTask)
        recoveryGraceTask = .invalid
    }

    // MARK: - Visualiser presentation

    /// Orientations outside the full-screen visualiser: the iPhone
    /// interface is portrait-only; iPad turns every way. `Info.plist` also
    /// lists landscape for iPhone, or the visualiser could never turn, so
    /// this mask is what holds every other screen upright. A folding phone
    /// turns to landscape too while its inner screen is the lit one, which
    /// is laid out for both ways; its outer screen stays upright like any
    /// other phone.
    private var everydayOrientations: UIInterfaceOrientationMask {
        let idiom = manager.viewController?.traitCollection.userInterfaceIdiom ?? .phone
        guard idiom == .phone else { return .all }
        return hinge?.isOpen == true ? .allButUpsideDown : .portrait
    }

    // MARK: - Hinge

    /// Follow the fold of a folding phone: each change is kept, applied to
    /// the orientations the interface may take, and sent to the page.
    private func installHingeObserver(on view: UIView) {
        guard #available(iOS 27.1, *) else { return }
        let interaction = UIHingeInteraction { [weak self] _, update in
            guard let self else { return }
            let next = update.hinge.flatMap { HingeState(status: $0.status, angle: $0.angle) }
            guard next != self.hinge else { return }
            let wasOpen = self.hinge?.isOpen == true
            self.hinge = next
            if (next?.isOpen == true) != wasOpen, self.visualizerRestore == nil {
                self.setRootOrientations(self.everydayOrientations)
            }
            self.sendHingeToPage()
            self.sendStripToPage(force: false)
            self.followStrip()
        }
        view.addInteraction(interaction)
    }

    /// The part of a side edge the system draws over, as the page reads
    /// it: `edge` is `left`, `right` or `none`, and `top` is how far down
    /// that edge the system's own items reach, in points. Below `top` the
    /// strip is free for the page's controls. `axis` is the x of the line
    /// the system's items are centred on, for the page to stand its own
    /// controls on. `span` is how far in from the edge they reach, and
    /// `corner` says they only fill a top corner, leaving the rest of the
    /// top safe area free. Sent only when it changes, unless `force`.
    private func sendStripToPage(force: Bool) {
        let strip = currentStrip()
        guard force || strip != sentStrip else { return }
        sentStrip = strip
        dispatchPageEvent(
            "ramus-strip",
            detail: [
                "edge": strip.edge, "top": strip.top, "axis": strip.axis, "span": strip.span,
                "corner": strip.corner,
            ])
    }

    /// Read the strip from the regions the system reserves over the web
    /// view. Only a region lying along a side edge counts: a status bar
    /// across the top spans the width, and a camera housing clear of both
    /// sides is already inside the top safe area.
    /// How far in from the screen edge the system centres a side strip's
    /// items, as a share of the strip's width (measured: 47.8 of 84 points).
    private static let stripAxisInset: CGFloat = 0.57

    private func currentStrip() -> SideStrip {
        guard #available(iOS 27.1, *), let view = webView else { return .none }
        let bounds = view.bounds
        let regions = view.reservedRegions(kind: .occlusion).map(\.frame)
        var edge = "none"
        var column = CGRect.null
        for frame in regions where frame.width < bounds.width / 2 {
            if frame.maxX >= bounds.maxX - 1 {
                edge = "right"
            } else if frame.minX <= bounds.minX + 1 {
                edge = "left"
            } else {
                continue
            }
            column = column.union(frame)
        }
        guard edge != "none" else { return .none }
        // The camera housing is a region of its own inside the column, and
        // the system centres its items on it rather than on the column.
        // A screen with no camera keeps its items on the same line, the same
        // distance in from the edge, and reports nothing to read it from.
        let housing = regions.first { $0 != column && column.contains($0) }
        let inset = column.width * Self.stripAxisInset
        let axis =
            housing?.midX ?? (edge == "right" ? column.maxX - inset : column.minX + inset)
        // With the screen upright the same items lie along the top instead,
        // in the corner: the side has no safe area, and the top safe area
        // spans the width though only the corner is drawn over.
        let sideInset = edge == "right" ? view.safeAreaInsets.right : view.safeAreaInsets.left
        return SideStrip(
            edge: edge, top: Int(column.maxY.rounded(.up)), axis: (axis * 10).rounded() / 10,
            span: Int(column.width.rounded(.up)), corner: sideInset < 1)
    }

    /// Re-read the strip once a second while the app is in front. The
    /// system grows its part of the strip for a Live Activity and turns it
    /// to the other side with the device, and reports neither.
    private func followStrip() {
        guard stripTimer == nil else { return }
        let timer = Timer(timeInterval: 1, repeats: true) { [weak self] _ in
            DispatchQueue.main.async {
                guard UIApplication.shared.applicationState == .active else { return }
                self?.sendStripToPage(force: false)
            }
        }
        timer.tolerance = 0.5
        RunLoop.main.add(timer, forMode: .common)
        stripTimer = timer
    }

    /// The fold as the page reads it: `status` is `closed`, `partial`,
    /// `open` or `none` (no hinge), `angle` is in whole degrees.
    private func sendHingeToPage() {
        dispatchPageEvent("ramus-hinge", detail: [
            "status": hinge?.name ?? "none",
            "angle": hinge?.degrees ?? 0,
        ])
    }

    /// Send the fold's state to the page again. A page that has just loaded
    /// asks for it: the event is otherwise sent only when the fold moves.
    @objc public func reportHinge(_ invoke: Invoke) throws {
        DispatchQueue.main.async { [weak self] in
            self?.sendHingeToPage()
            self?.sendStripToPage(force: true)
        }
        invoke.resolve([:])
    }

    /// Enter or leave the visualiser's presentation: landscape only (with
    /// rotation lock on too: iOS turns an interface whose orientation is
    /// no longer allowed), the status bar hidden and the home indicator
    /// auto-hidden. While it is held the idle timer is off exactly when
    /// `keepAwake` says so, and a repeat enter only updates that, so the
    /// screen can follow playback and still lock once the music stops.
    /// Leaving puts every one of them back and turns the interface to the
    /// orientation it had.
    @objc public func setVisualizerPresentation(_ invoke: Invoke) throws {
        let args = try invoke.parseArgs(VisualizerPresentationArgs.self)
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            if args.active {
                self.enterVisualizerPresentation()
                if self.visualizerRestore != nil {
                    UIApplication.shared.isIdleTimerDisabled = args.keepAwake
                }
            } else {
                self.leaveVisualizerPresentation()
            }
        }
        invoke.resolve([:])
    }

    private func enterVisualizerPresentation() {
        guard visualizerRestore == nil, let controller = manager.viewController else { return }
        let scene = controller.view.window?.windowScene
        visualizerRestore = VisualizerRestore(
            orientation: scene.map { Self.mask(for: Self.interfaceOrientation(of: $0)) },
            statusBarHidden: controller.prefersStatusBarHidden,
            homeIndicatorAutoHidden: controller.prefersHomeIndicatorAutoHidden
        )
        // Where the device is held is read on the way out; UIDevice only
        // reports it while someone has asked for orientation updates.
        UIDevice.current.beginGeneratingDeviceOrientationNotifications()
        setRootOrientations(.landscape)
        requestOrientations(.landscape)
        setRootFlag("setPrefersStatusBarHidden:", true)
        setRootFlag("setPrefersHomeIndicatorAutoHidden:", true)
    }

    private func leaveVisualizerPresentation() {
        guard let restore = visualizerRestore else { return }
        visualizerRestore = nil
        let everyday = everydayOrientations
        setRootOrientations(everyday)
        // A folding phone can enter on one screen and leave on the other, so
        // the orientation it had may no longer be allowed. A refused request
        // leaves the scene asking for landscape, and it then stays that way
        // once a wider mask applies.
        let wanted = Self.heldOrientation(within: everyday) ?? restore.orientation
        requestOrientations(wanted.flatMap { everyday.contains($0) ? $0 : nil } ?? everyday)
        UIDevice.current.endGeneratingDeviceOrientationNotifications()
        setRootFlag("setPrefersStatusBarHidden:", restore.statusBarHidden)
        setRootFlag("setPrefersHomeIndicatorAutoHidden:", restore.homeIndicatorAutoHidden)
        UIApplication.shared.isIdleTimerDisabled = false
    }

    /// The interface orientation matching the way the device is held, when
    /// `mask` offers more than one and the device reports a usable one. An
    /// iPad turned while the visualiser was up then comes back the way its
    /// holder now has it, not the way it was opened; a portrait-only
    /// iPhone, or a device lying flat, turns back to where it started.
    private static func heldOrientation(within mask: UIInterfaceOrientationMask) -> UIInterfaceOrientationMask? {
        guard mask != .portrait else { return nil }
        let held: UIInterfaceOrientationMask
        switch UIDevice.current.orientation {
        case .portrait: held = .portrait
        case .portraitUpsideDown: held = .portraitUpsideDown
        // UIKit names the two landscapes from opposite ends: a device in
        // landscape-left shows its interface in landscape-right.
        case .landscapeLeft: held = .landscapeRight
        case .landscapeRight: held = .landscapeLeft
        default: return nil
        }
        return mask.contains(held) ? held : nil
    }

    /// Set the root view controller's supported orientations. It is tao's
    /// `TaoUIViewController`, which answers `supportedInterfaceOrientations`
    /// from a value stored by its `setSupportedInterfaceOrientations:`
    /// setter (the one tao's `set_valid_orientations` uses); Tauri does not
    /// expose that call, so it is sent here directly.
    private func setRootOrientations(_ mask: UIInterfaceOrientationMask) {
        let setter = NSSelectorFromString("setSupportedInterfaceOrientations:")
        guard let controller = manager.viewController else {
            log.error("no root view controller yet; orientations are not held")
            return
        }
        guard controller.responds(to: setter) else {
            log.error("root view controller has no orientation setter; orientations are not held")
            return
        }
        typealias Setter = @convention(c) (AnyObject, Selector, UInt) -> Void
        unsafeBitCast(controller.method(for: setter), to: Setter.self)(controller, setter, mask.rawValue)
        // Before iOS 16 the setter's own `attemptRotationToDeviceOrientation`
        // is all there is.
        if #available(iOS 16.0, *) {
            controller.setNeedsUpdateOfSupportedInterfaceOrientations()
        }
    }

    /// Ask the scene to turn to one of `mask`'s orientations now, rather
    /// than when the device next moves.
    private func requestOrientations(_ mask: UIInterfaceOrientationMask) {
        guard #available(iOS 16.0, *),
            let scene = manager.viewController?.view.window?.windowScene
        else { return }
        scene.requestGeometryUpdate(.iOS(interfaceOrientations: mask)) { error in
            log.warning("orientation request refused: \(error.localizedDescription, privacy: .public)")
        }
    }

    /// Set one of tao's `BOOL` view-controller properties
    /// (`setPrefersStatusBarHidden:`, `setPrefersHomeIndicatorAutoHidden:`);
    /// each setter also asks UIKit to re-read the property.
    private func setRootFlag(_ selectorName: String, _ value: Bool) {
        let setter = NSSelectorFromString(selectorName)
        guard let controller = manager.viewController, controller.responds(to: setter) else {
            log.error("root view controller cannot take \(selectorName, privacy: .public)")
            return
        }
        typealias Setter = @convention(c) (AnyObject, Selector, Bool) -> Void
        unsafeBitCast(controller.method(for: setter), to: Setter.self)(controller, setter, value)
    }

    private static func interfaceOrientation(of scene: UIWindowScene) -> UIInterfaceOrientation {
        if #available(iOS 16.0, *) {
            return scene.effectiveGeometry.interfaceOrientation
        }
        return scene.interfaceOrientation
    }

    private static func mask(for orientation: UIInterfaceOrientation) -> UIInterfaceOrientationMask {
        switch orientation {
        case .portraitUpsideDown: return .portraitUpsideDown
        case .landscapeLeft: return .landscapeLeft
        case .landscapeRight: return .landscapeRight
        default: return .portrait
        }
    }

    // MARK: - Native visualiser

    /// Show the native visualiser directly above the web view: over the
    /// whole screen, or over the page rectangle the arguments name.
    /// The shaders are compiled here, on the command queue, before the view
    /// is built on the main queue. Building the two Metal renderers is part
    /// of that same off-main work: each does a handful of
    /// `makeRenderPipelineState` calls, which would otherwise stall the
    /// main thread on every open. Rejects when Metal or the shaders are
    /// unavailable, and the page then draws its own visualiser.
    @objc public func showNativeVisualizer(_ invoke: Invoke) throws {
        let args = try invoke.parseArgs(NativeVisualizerShowArgs.self)
        do {
            try VisualiserShaders.prepare()
        } catch {
            log.error("native visualiser shaders unavailable: \(String(describing: error), privacy: .public)")
            invoke.reject("native visualiser unavailable")
            return
        }
        guard let renderers = NativeVisualizerRenderers() else {
            log.error("native visualiser unavailable: no Metal renderer")
            invoke.reject("native visualiser unavailable")
            return
        }
        let feed = NativeVisualizerFeed(layout: args.layout, playing: args.playing)
        DispatchQueue.main.async { [weak self] in
            guard let self, let webView = self.webView, let parent = webView.superview else {
                invoke.reject("no web view to cover")
                return
            }
            let view = NativeVisualizerView(args: args, feed: feed, renderers: renderers)
            self.removeNativeVisualizer()
            view.onDismiss = { [weak self] in
                self?.trigger("nativeVisualizerDismiss", data: [:])
            }
            parent.insertSubview(view, aboveSubview: webView)
            self.nativeVisualizerFrame = args.frame
            if let rect = args.frame?.rect {
                view.frame = rect.offsetBy(dx: webView.frame.minX, dy: webView.frame.minY)
            } else {
                view.translatesAutoresizingMaskIntoConstraints = false
                NSLayoutConstraint.activate([
                    view.leadingAnchor.constraint(equalTo: parent.leadingAnchor),
                    view.trailingAnchor.constraint(equalTo: parent.trailingAnchor),
                    view.topAnchor.constraint(equalTo: parent.topAnchor),
                    view.bottomAnchor.constraint(equalTo: parent.bottomAnchor),
                ])
            }
            self.setNativeFeed(feed)
            self.nativeVisualizer = view
            view.start()
            invoke.resolve([:])
        }
    }

    /// Apply the page's changes: colours crossfade on the main queue; the
    /// play state and a frame clear go straight to the feed.
    @objc public func updateNativeVisualizer(_ invoke: Invoke) throws {
        let args = try invoke.parseArgs(NativeVisualizerUpdateArgs.self)
        if let feed = currentNativeFeed() {
            if let playing = args.playing { feed.isPlaying = playing }
            if args.clearFrames == true { feed.clearFrames() }
        }
        if args.backdrop != nil || args.frame != nil {
            DispatchQueue.main.async { [weak self] in
                guard let self, let view = self.nativeVisualizer else { return }
                if let backdrop = args.backdrop { view.setBackdrop(backdrop) }
                // Only a visualiser shown with a rectangle moves: one that
                // covers the screen is held there by its constraints.
                if self.nativeVisualizerFrame != nil, let frame = args.frame, let rect = frame.rect,
                   let webView = self.webView {
                    self.nativeVisualizerFrame = frame
                    view.frame = rect.offsetBy(dx: webView.frame.minX, dy: webView.frame.minY)
                }
            }
        }
        invoke.resolve([:])
    }

    /// Take the native visualiser down. Pushes stop reaching it at once.
    @objc public func hideNativeVisualizer(_ invoke: Invoke) throws {
        setNativeFeed(nil)
        DispatchQueue.main.async { [weak self] in
            self?.removeNativeVisualizer()
        }
        invoke.resolve([:])
    }

    /// A batch of decoded spectrum frames from Rust.
    @objc public func pushSpectrumFrames(_ invoke: Invoke) throws {
        let batch = try invoke.parseArgs(NativeSpectrumBatch.self)
        currentNativeFeed()?.push(batch)
        invoke.resolve([:])
    }

    /// An audible-clock tick from Rust.
    @objc public func pushAudible(_ invoke: Invoke) throws {
        let tick = try invoke.parseArgs(NativeAudibleTick.self)
        currentNativeFeed()?.setAudible(tick)
        invoke.resolve([:])
    }

    private func setNativeFeed(_ feed: NativeVisualizerFeed?) {
        nativeFeedLock.lock()
        nativeFeed = feed
        nativeFeedLock.unlock()
    }

    private func currentNativeFeed() -> NativeVisualizerFeed? {
        nativeFeedLock.lock()
        defer { nativeFeedLock.unlock() }
        return nativeFeed
    }

    /// Main queue only.
    private func removeNativeVisualizer() {
        nativeVisualizer?.stop()
        nativeVisualizer?.removeFromSuperview()
        nativeVisualizer = nil
        nativeVisualizerFrame = nil
    }

    // MARK: - Keyboard

    @objc public func dismissKeyboard(_ invoke: Invoke) throws {
        DispatchQueue.main.async { [weak self] in
            // The search bar sits beside the webview, not inside it, so
            // endEditing on the webview alone would never reach it.
            self?.searchBar?.resignFirstResponder()
            self?.webView?.endEditing(true)
        }
        invoke.resolve([:])
    }

    // MARK: - Haptics

    @objc public func haptic(_ invoke: Invoke) throws {
        let args = try invoke.parseArgs(HapticArgs.self)
        DispatchQueue.main.async { [weak self] in
            self?.haptics.play(effect: args.effect, value: args.value)
        }
        invoke.resolve([:])
    }

    // MARK: - Native Search Bar

    @objc public func showNativeSearchBar(_ invoke: Invoke) throws {
        let args = try invoke.parseArgs(ShowSearchBarArgs.self)
        DispatchQueue.main.async { [weak self] in
            self?.presentSearchBar(
                initialText: args.initialQuery,
                top: args.top.map { CGFloat($0) },
                width: args.width.map { CGFloat($0) })
        }
        invoke.resolve([:])
    }

    @objc public func hideNativeSearchBar(_ invoke: Invoke) throws {
        DispatchQueue.main.async { [weak self] in
            self?.removeSearchBar()
        }
        invoke.resolve([:])
    }

    private func presentSearchBar(initialText: String, top: CGFloat?, width: CGFloat?) {
        guard let webView = webView, let parent = webView.superview else { return }
        if let strip = searchStrip {
            // Already up: the page remounted its search view (a rotation
            // across the two-pane breakpoint) and is re-reporting the slot.
            // Re-place the existing strip; its text and keyboard stay as
            // they are rather than being torn down and rebuilt.
            placeSearchStrip(strip, in: parent, top: top, width: width)
            return
        }

        let bar = UISearchBar()
        bar.delegate = self
        bar.text = initialText.isEmpty ? nil : initialText
        bar.placeholder = "Search"
        bar.searchBarStyle = .minimal
        bar.overrideUserInterfaceStyle = .dark
        bar.tintColor = .white
        // UIKit's own cancel button is unusable here: iPadOS never draws it
        // (documented), and on iPhone it is disabled the moment the bar
        // resigns first responder — which any tap into the page causes.
        // A separate button beside the bar stays tappable on both.
        bar.showsCancelButton = false
        bar.setContentHuggingPriority(.defaultLow, for: .horizontal)

        let strip = UIStackView(arrangedSubviews: [bar, makeSearchCancelButton()])
        strip.axis = .horizontal
        strip.alignment = .center
        strip.spacing = 4
        strip.isLayoutMarginsRelativeArrangement = true
        // The page may place the bar inside the top safe area, beside status
        // items that fill only a corner of it; the margins must not push
        // the bar back out.
        strip.insetsLayoutMarginsFromSafeArea = false
        strip.directionalLayoutMargins = NSDirectionalEdgeInsets(
            top: 0, leading: 0, bottom: 0, trailing: 10)
        strip.overrideUserInterfaceStyle = .dark
        strip.translatesAutoresizingMaskIntoConstraints = false

        parent.addSubview(strip)
        placeSearchStrip(strip, in: parent, top: top, width: width)

        searchBar = bar
        searchStrip = strip
        bar.becomeFirstResponder()
    }

    /// The page reserves a slot for the bar at the top of its search view
    /// and reports where that slot is. On a phone it starts at the safe
    /// area; in the two-pane tablet layout the view sits below the
    /// navigation pane's toolbar and spans only that pane, so the bar
    /// must not cover the toolbar or the content pane's header.
    private func placeSearchStrip(_ strip: UIView, in parent: UIView, top: CGFloat?, width: CGFloat?) {
        NSLayoutConstraint.deactivate(searchStripPlacement)
        var constraints = [strip.leadingAnchor.constraint(equalTo: parent.leadingAnchor)]
        if let top, top > 0 {
            constraints.append(strip.topAnchor.constraint(equalTo: parent.topAnchor, constant: top))
        } else {
            constraints.append(
                strip.topAnchor.constraint(equalTo: parent.safeAreaLayoutGuide.topAnchor))
        }
        if let width, width > 0, width < parent.bounds.width - 1 {
            constraints.append(strip.widthAnchor.constraint(equalToConstant: width))
        } else {
            constraints.append(strip.trailingAnchor.constraint(equalTo: parent.trailingAnchor))
        }
        NSLayoutConstraint.activate(constraints)
        searchStripPlacement = constraints
    }

    private func makeSearchCancelButton() -> UIButton {
        let button: UIButton
        if #available(iOS 26.0, *) {
            // Matches the system search bar's own round glass close button.
            var config = UIButton.Configuration.glass()
            config.image = UIImage(
                systemName: "xmark",
                withConfiguration: UIImage.SymbolConfiguration(pointSize: 15, weight: .medium))
            config.cornerStyle = .capsule
            config.contentInsets = .zero
            button = UIButton(configuration: config)
            NSLayoutConstraint.activate([
                button.widthAnchor.constraint(equalToConstant: 40),
                button.heightAnchor.constraint(equalToConstant: 40),
            ])
        } else {
            button = UIButton(type: .system)
            button.setTitle("Cancel", for: .normal)
            button.titleLabel?.font = .systemFont(ofSize: 17)
            button.contentEdgeInsets = UIEdgeInsets(top: 8, left: 6, bottom: 8, right: 6)
        }
        button.tintColor = .white
        button.accessibilityLabel = "Cancel"
        button.setContentHuggingPriority(.required, for: .horizontal)
        button.setContentCompressionResistancePriority(.required, for: .horizontal)
        button.addTarget(self, action: #selector(searchCancelTapped), for: .touchUpInside)
        return button
    }

    @objc private func searchCancelTapped() {
        removeSearchBar()
        dispatchPageEvent("nativeSearchCancel", detail: nil)
    }

    private func removeSearchBar() {
        searchBar?.resignFirstResponder()
        searchStrip?.removeFromSuperview()
        searchStripPlacement = []
        searchStrip = nil
        searchBar = nil
        webView?.endEditing(true)
    }

    private func dispatchPageEvent(_ name: String, detail: [String: Any]?) {
        let detailJS: String
        if let d = detail,
           let data = try? JSONSerialization.data(withJSONObject: d),
           let s = String(data: data, encoding: .utf8) {
            detailJS = s
        } else {
            detailJS = "null"
        }
        let js = "window.dispatchEvent(new CustomEvent('\(name)', { detail: \(detailJS) }))"
        webView?.evaluateJavaScript(js, completionHandler: nil)
    }

    // MARK: - Web sign-in

    /// Presents the sign-in page in an in-app sheet. A close by the user, or
    /// a sheet that could not be shown, dispatches `webAuthClosed` on the
    /// page's window; `dismissWebAuth` closes it without the event.
    @objc public func presentWebAuth(_ invoke: Invoke) throws {
        let args = try invoke.parseArgs(PresentWebAuthArgs.self)
        guard let url = URL(string: args.url) else {
            invoke.reject("invalid sign-in URL")
            return
        }
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            let closed: () -> Void = { [weak self] in
                self?.dispatchPageEvent("webAuthClosed", detail: nil)
            }
            guard let window = self.webView?.window else {
                closed()
                return
            }
            self.webAuth.present(url: url, anchor: window, onClosed: closed)
        }
        invoke.resolve([:])
    }

    @objc public func dismissWebAuth(_ invoke: Invoke) throws {
        DispatchQueue.main.async { [weak self] in
            self?.webAuth.dismiss()
        }
        invoke.resolve([:])
    }

    // MARK: - Keychain

    @objc public func keychainRead(_ invoke: Invoke) throws {
        let args = try invoke.parseArgs(KeychainAccountArgs.self)
        // Resolve with empty string on miss and let the Rust side interpret
        // empty-string as "not present". `JSObject` doesn't accept nil
        // values, so we can't pass `NSNull` without an extra encoding hop.
        let value = KeychainBridge.shared.read(account: args.account) ?? ""
        invoke.resolve(["value": value])
    }

    @objc public func keychainWrite(_ invoke: Invoke) throws {
        let args = try invoke.parseArgs(KeychainWriteArgs.self)
        let ok = KeychainBridge.shared.write(account: args.account, value: args.value)
        invoke.resolve(["ok": ok])
    }

    @objc public func keychainDelete(_ invoke: Invoke) throws {
        let args = try invoke.parseArgs(KeychainAccountArgs.self)
        let ok = KeychainBridge.shared.delete(account: args.account)
        invoke.resolve(["ok": ok])
    }

    @objc public func excludeFromBackup(_ invoke: Invoke) throws {
        let args = try invoke.parseArgs(ExcludeBackupArgs.self)
        var url = URL(fileURLWithPath: args.path)
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        do {
            try url.setResourceValues(values)
            invoke.resolve(["ok": true])
        } catch {
            invoke.resolve(["ok": false])
        }
    }
}

// MARK: - Argument payloads

class HapticArgs: Decodable {
    let effect: String
    let value: Double?
}

class MpvInitArgs: Decodable {
    let caFile: String?
}

class LoadFileArgs: Decodable {
    let url: String
    let mode: String
    let options: String?
}

class LoadFileAtArgs: Decodable {
    let url: String
    let index: Int
    let options: String?
}

class PlaylistIndexArgs: Decodable {
    let index: Int
}

class PlaylistMoveArgs: Decodable {
    let from: Int
    let to: Int
}

class SeekArgs: Decodable {
    let position: Double
}

class PauseArgs: Decodable {
    let paused: Bool
}

class RecoveryGraceArgs: Decodable {
    let active: Bool
}

class VisualizerPresentationArgs: Decodable {
    let active: Bool
    let keepAwake: Bool
}

/// The fold of a folding phone, as UIKit last reported it.
/// The part of a side edge of the screen that the system draws over.
struct SideStrip: Equatable {
    /// `left`, `right`, or `none` where no side edge is drawn over.
    let edge: String
    /// How far down the edge the system's items reach, in points.
    let top: Int
    /// The x the system's items are centred on, in points.
    let axis: CGFloat
    /// How far in from the edge the system's items reach, in points.
    let span: Int
    /// Whether the items sit in a top corner, inside the top safe area,
    /// with no side safe area of their own.
    let corner: Bool

    static let none = SideStrip(edge: "none", top: 0, axis: 0, span: 0, corner: false)
}

struct HingeState: Equatable {
    /// `closed`, `partial` or `open`.
    let name: String
    /// The angle between the two halves, in whole degrees, so the small
    /// movements of a hand-held hinge don't each reach the page.
    let degrees: Int

    @available(iOS 27.1, *)
    init?(status: UIHinge.Status, angle: CGFloat) {
        switch status {
        case .closed: name = "closed"
        case .partiallyOpen: name = "partial"
        case .fullyOpen: name = "open"
        default: return nil
        }
        degrees = angle.isFinite ? Int((angle * 180 / .pi).rounded()) : 0
    }

    /// Whether the inner screen is the lit one. UIKit reports `closed` for
    /// as long as the outer screen is lit, whatever the angle.
    var isOpen: Bool { name != "closed" }
}

/// What `setVisualizerPresentation` puts back when the visualiser closes.
struct VisualizerRestore {
    /// The interface orientation before the visualiser turned it.
    let orientation: UIInterfaceOrientationMask?
    let statusBarHidden: Bool
    let homeIndicatorAutoHidden: Bool
}

class VolumeArgs: Decodable {
    let volume: Double
}

class AudioFiltersArgs: Decodable {
    let value: String
}

class VerboseLogArgs: Decodable {
    let enabled: Bool
}

class KeychainAccountArgs: Decodable {
    let account: String
}

class KeychainWriteArgs: Decodable {
    let account: String
    let value: String
}

class ExcludeBackupArgs: Decodable {
    let path: String
}

class ShowSearchBarArgs: Decodable {
    let initialQuery: String
    /// Top of the page's search view in points from the window's top edge;
    /// nil or 0 anchors the bar at the safe area instead.
    let top: Double?
    /// Width of the page's search view in points; nil or 0 spans the window.
    let width: Double?
}

class PresentWebAuthArgs: Decodable {
    let url: String
}

class NowPlayingMetadata: Decodable {
    let title: String
    let artist: String
    let album: String
    let duration: Double
    let position: Double
    let isPlaying: Bool
    let coverUrl: String?
}

extension MpvBridgePlugin: UISearchBarDelegate {
    func searchBar(_ searchBar: UISearchBar, textDidChange searchText: String) {
        dispatchPageEvent("nativeSearchText", detail: ["text": searchText])
    }

    func searchBarShouldEndEditing(_ searchBar: UISearchBar) -> Bool {
        // Dismiss the keyboard but keep the bar mounted — the search view
        // is still open (scrolling results, expanding a section), so the
        // user must be able to edit the query or hit Cancel. The bar is
        // only removed by Cancel or an explicit hideNativeSearchBar
        // (which fires when the search view unmounts after navigation).
        true
    }

    func searchBarSearchButtonClicked(_ searchBar: UISearchBar) {
        searchBar.resignFirstResponder()
    }
}

extension UIView {
    @objc func _ramus_nilAccessoryView() -> UIView? { nil }
}

@_cdecl("init_plugin_ramus_ios_bridge")
func initPlugin() -> Plugin {
    return MpvBridgePlugin()
}
