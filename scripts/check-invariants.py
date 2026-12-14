#!/usr/bin/env python3
"""Repository invariants that the compiler, clippy and the test suites cannot see.

Each check is a function decorated with @check. It yields one string per
violation, and its message carries the rule and the reason for it, so a
failure explains itself where it happens. Checks read only tracked files
(`git ls-files`) and the standard library, so CI runs this without a build.

    python3 scripts/check-invariants.py          # every check
    python3 scripts/check-invariants.py -k ios   # checks whose name contains "ios"

A check that needs a new exception gets it in its allowlist, with the reason
beside it; loosening a pattern hides every future violation too.
"""

from __future__ import annotations

import json
import re
import subprocess
import sys
import tomllib
from fnmatch import fnmatch
from pathlib import Path
from typing import Callable, Iterable, Iterator

ROOT = Path(__file__).resolve().parent.parent
CHECKS: list[tuple[str, str, Callable[[], Iterable[str]]]] = []


def check(rule: str):
    """Register a check. `rule` is printed above its violations."""

    def wrap(fn: Callable[[], Iterable[str]]):
        CHECKS.append((fn.__name__, rule, fn))
        return fn

    return wrap


# ---------------------------------------------------------------- helpers


def tracked(*globs: str) -> list[str]:
    files = subprocess.run(
        ["git", "ls-files"], cwd=ROOT, check=True, capture_output=True, text=True
    ).stdout.splitlines()
    return [f for f in files if any(fnmatch(f, g) for g in globs)]


def read(path: str) -> str:
    return (ROOT / path).read_text(encoding="utf-8")


_LINE_COMMENT = re.compile(r"(?<![:\"'\\])//.*$")


def code_lines(path: str, *, skip_tests: bool = False) -> Iterator[tuple[int, str]]:
    """Yield (line number, line) with comments removed.

    Line comments, doc comments and the bodies of block comments (lines that
    start with `*`) are dropped; a trailing `// …` is cut unless it follows a
    `:` or a quote (URLs inside strings). With `skip_tests`, a Rust file stops
    at its first `#[cfg(test)]`, where its tests module begins.
    """
    in_block = False
    for n, line in enumerate(read(path).splitlines(), 1):
        s = line.strip()
        if skip_tests and s == "#[cfg(test)]":
            return
        if in_block:
            if "*/" in s:
                in_block = False
            continue
        if s.startswith("/*"):
            in_block = "*/" not in s
            continue
        if s.startswith(("//", "*", "#")) and not s.startswith(("#[", "#!")):
            # `#` covers shell/YAML/TOML comments; Rust attributes are kept.
            continue
        yield n, _LINE_COMMENT.sub("", line)


def grep(
    pattern: str,
    globs: Iterable[str],
    *,
    allow: Iterable[str] = (),
    skip_tests: bool = False,
    comments: bool = False,
) -> Iterator[str]:
    """Report every code line matching `pattern` in files outside `allow`."""
    rx = re.compile(pattern)
    allow = list(allow)
    for path in tracked(*globs):
        if any(fnmatch(path, a) for a in allow):
            continue
        try:
            read(path)
        except UnicodeDecodeError:  # images and other binaries
            continue
        lines = (
            enumerate(read(path).splitlines(), 1)
            if comments
            else code_lines(path, skip_tests=skip_tests)
        )
        for n, line in lines:
            if rx.search(line):
                yield f"{path}:{n}: {line.strip()}"


def toml(path: str) -> dict:
    return tomllib.loads(read(path))


def version_tuple(v: str) -> tuple[int, ...]:
    return tuple(int(p) for p in re.findall(r"\d+", v))


def lock_version(name: str) -> str:
    for pkg in toml("Cargo.lock")["package"]:
        if pkg["name"] == name:
            return pkg["version"]
    raise LookupError(name)


RUST = ("ramus-core/src/*.rs", "ramus-tauri/src/*.rs")
UI = ("ui/src/*.ts", "ui/src/*.tsx")
UI_ALL = UI + ("ui/src/*.css",)
TAURI_CONF = "ramus-tauri/tauri.conf.json"
PROJECT_YML = "ramus-tauri/gen/apple/project.yml"


# ---------------------------------------------------------------- frontend


@check(
    "Components call the typed wrappers in ui/src/lib/commands.ts, never Tauri's "
    "invoke(): the wrappers are the single place argument names and return types "
    "are pinned to the Rust commands."
)
def ui_invoke_only_in_commands_ts():
    return grep(
        r"@tauri-apps/api/core|\binvoke\s*[<(]", UI, allow=["ui/src/lib/commands.ts"]
    )


@check(
    "ui/src/devtools/ is dev-only and never imported by app code (its loader in "
    "main.tsx stays behind import.meta.env.DEV). Bake tuned values into "
    "lib/visualizerParams.ts, lib/singalong.ts or styles.css instead."
)
def ui_devtools_not_imported():
    return grep(
        r"""(\bfrom\s+|\bimport\s*\(?)\s*['"][^'"]*devtools""", UI, allow=["ui/src/devtools/*"]
    )


@check(
    "No measureElement on virtualized rows: dynamic measurement kills iOS momentum "
    "scroll. Rows are fixed height; call virtualizer.measure() when rowHeight or "
    "column count changes."
)
def ui_no_measure_element():
    return grep(r"measureElement", UI)


@check(
    "Never scrollIntoView inside the now-playing sheet (it scrolls the page behind "
    "it); use a container-scoped scrollTo. Files outside the sheet are allowlisted."
)
def ui_no_scroll_into_view():
    return grep(
        r"scrollIntoView\(",
        UI,
        allow=["ui/src/components/TabBar.tsx", "ui/src/mobile/MobileGenreTree.tsx"],
    )


@check("The app font has no ⋯ or ✕ glyph: use … and ×.")
def ui_no_missing_glyphs():
    return grep(r"[⋯✕]", UI_ALL)


@check(
    "Use var(--safe-top)/var(--safe-bottom), never env(safe-area-inset-*) directly: "
    "Android's WebView leaves the nav bar out of the env() insets, so the variables "
    "take max(env(), var(--android-inset-*))."
)
def ui_safe_area_through_variables():
    for v in grep(r"env\(safe-area-inset-(top|bottom)", UI_ALL):
        if not re.search(r"--safe-(top|bottom):\s*max\(env\(", v):
            yield v


@check(
    "`\\!important` in CSS is a heredoc escape that never reached the file as "
    "intended; browsers drop the declaration. Write `!important`."
)
def ui_no_escaped_important():
    return grep(r"\\!important", UI_ALL, comments=True)


@check(
    "Ridge rows are stroked with butt caps: CoreGraphics strokes a long path in "
    "~128-segment runs and caps each run, so round caps leave a bright dot per run."
)
def ui_ridge_butt_caps():
    return grep(r"""lineCap\s*=\s*['"]round""", ["ui/src/lib/ridgeline.ts"])


@check(
    "Playlist.is_crate is derived in Rust (CrateRecipe::from_summary); the UI never "
    "parses the `ramus-crate:` summary itself."
)
def ui_no_crate_summary_sniffing():
    return grep(r"ramus-crate", UI)


# ---------------------------------------------------------------- rust


@check(
    "Settings enums take no serde aliases (settings::load unwrap_or_default()s the "
    "WHOLE struct, and an alias hides that an old value should default out). The "
    "one exception is PlaybackMode in models.rs, whose shipped variants need them."
)
def rust_serde_alias_only_playback_mode():
    for v in grep(r"serde\([^)]*\balias\b", RUST):
        if not v.startswith("ramus-core/src/models.rs:"):
            yield v
    text = read("ramus-core/src/models.rs")
    enum = re.search(r"pub enum PlaybackMode\s*\{(.*?)\n\}", text, re.S)
    outside = re.sub(re.escape(enum.group(0)), "", text) if enum else text
    if re.search(r"serde\([^)]*\balias\b", outside):
        yield "ramus-core/src/models.rs: serde alias outside `enum PlaybackMode`"


@check(
    "Never call /:/scrobble: PMS counts the play itself from timeline reports, so an "
    "explicit scrobble double-counts (and any linked last.fm with it)."
)
def rust_no_scrobble_call():
    return grep(r":/scrobble", RUST, skip_tests=True)


@check(
    "The .lyrics sidecar is warmed on download or view only, never by the idle tier: "
    "LRCLIB takes 6-12 s a request and is rate limited."
)
def rust_no_idle_lyrics_warm():
    return grep(r"WarmUnit::Lyrics", RUST)


@check(
    "Tasks started from mpv callbacks use tauri::async_runtime::spawn, not "
    "tokio::spawn: the event-loop thread has no Tokio reactor, so tokio::spawn "
    "panics there and the panic is swallowed."
)
def rust_no_tokio_spawn_in_callbacks():
    return grep(
        r"tokio::spawn",
        [
            "ramus-tauri/src/lib.rs",
            "ramus-tauri/src/mpv_*.rs",
            "ramus-tauri/src/media_controls*.rs",
        ],
    )


@check(
    "The live visualiser is an --af lavfi tap, never lavfi-complex: lavfi-complex "
    "reopens the audio output on every file, which kills gapless playback."
)
def rust_no_lavfi_complex():
    return grep(r"lavfi-complex", RUST + UI)


@check(
    "playback-position and download-progress are high-rate events and go out only "
    "through events.rs, which skips them while the webview is hidden (each emit to "
    "a backgrounded WKWebView wakes its suspended content process)."
)
def rust_high_rate_events_gated():
    return grep(
        r"""emit\w*\(\s*"(playback-position|download-progress)\"""",
        RUST,
        allow=["ramus-tauri/src/events.rs"],
    )


@check(
    "bandwidth_degrade is written only by adaptive.rs (set) and player/mod.rs "
    "(clear): it is the one adaptive-quality field, read through "
    "effective_stream_policy at every resolve site."
)
def rust_bandwidth_degrade_single_writer():
    return grep(
        r"bandwidth_degrade\s*=[^=]",
        RUST,
        allow=[
            "ramus-core/src/playback/player/adaptive.rs",
            "ramus-core/src/playback/player/mod.rs",
        ],
        skip_tests=True,
    )


@check(
    "Every fresh-stream site goes through PlayerInner::begin_load(), the only writer "
    "of load_started_at (try_recover_current_track compares it with the cache "
    "entry's inserted_at)."
)
def rust_begin_load_owns_load_started_at():
    return grep(
        r"\bload_started_at\s*=\s*Some",
        RUST,
        allow=[
            "ramus-core/src/playback/player/mod.rs",
            "ramus-core/src/playback/player/tests.rs",
        ],
        skip_tests=True,
    )


@check(
    "`_lib: Library` must be the last field of MpvLib: fields drop in declaration "
    "order, and the function pointers must not outlive the loaded library."
)
def rust_mpv_lib_field_order():
    m = re.search(r"pub struct MpvLib\s*\{(.*?)\n\}", read("ramus-tauri/src/mpv_ffi.rs"), re.S)
    fields = [l.strip() for l in m.group(1).splitlines() if re.match(r"\s*\w+\s*:", l)]
    if not fields or not fields[-1].startswith("_lib:"):
        yield f"ramus-tauri/src/mpv_ffi.rs: last MpvLib field is {fields[-1] if fields else None!r}"


@check(
    "Connection-monitor callbacks are installed from both monitor-start paths "
    "(session restore in lib.rs and finalize_onboarding in commands/auth.rs) via "
    "install_connection_callbacks, and registered nowhere else."
)
def rust_connection_callbacks_both_paths():
    calls = {
        p: len(re.findall(r"install_connection_callbacks\(", "\n".join(l for _, l in code_lines(p))))
        for p in ("ramus-tauri/src/lib.rs", "ramus-tauri/src/commands/auth.rs")
    }
    if calls["ramus-tauri/src/lib.rs"] < 2 or calls["ramus-tauri/src/commands/auth.rs"] < 1:
        yield f"install_connection_callbacks call counts (incl. definition): {calls}"
    yield from grep(
        r"set_on_connection_(recovered|changed|lost)\(",
        ["ramus-tauri/src/*.rs"],
        allow=["ramus-tauri/src/lib.rs"],
    )


# ---------------------------------------------------------------- ci / supply chain


@check(
    "cargo-deny's [licenses].allow mirrors config/about.toml's `accepted`: about.toml "
    "decides what THIRD_PARTY_LICENSES.md accepts, deny.toml only keeps cargo-deny "
    "from refusing the same set."
)
def ci_licence_lists_agree():
    deny = set(toml("config/deny.toml")["licenses"]["allow"])
    about = set(toml("config/about.toml")["accepted"])
    if deny != about:
        yield f"only in deny.toml: {sorted(deny - about)}; only in about.toml: {sorted(about - deny)}"


@check(
    "Every tap_probe_* test runs in CI's tap-probe job, unless it is listed in "
    "TAP_PROBES_NOT_IN_CI with the reason. An #[ignore]d probe CI never runs pins "
    "nothing."
)
def ci_runs_every_tap_probe():
    not_in_ci = {"tap_probe_cost": "a benchmark; needs RAMUS_TAP_PROBE_TRACK"}
    ci = read(".github/workflows/ci.yml")
    if re.search(r"--ignored\s+tap_probe\s", ci):
        return
    for path in tracked("ramus-tauri/src/*.rs"):
        for name in re.findall(r"fn (tap_probe_\w+)\(", read(path)):
            if name in not_in_ci:
                continue
            # cargo's test filter is a substring match, so a CI entry runs every
            # probe whose name contains it.
            if not any(p in name for p in re.findall(r"\btap_probe_\w+", ci)):
                yield f"{path}: {name} is not run by .github/workflows/ci.yml"


@check(
    "Windows libmpv downloads from our own pre-release libmpv-windows-<tag>, never "
    "from zhongfly directly (zhongfly prunes builds after ~30 days); move with "
    "scripts/mirror-windows-libmpv.sh."
)
def ci_no_direct_zhongfly_download():
    return grep(r"github\.com/zhongfly/.*/releases/download", [".github/workflows/*.yml"])


@check(
    "Rust tauri and @tauri-apps/api share a major.minor, or `cargo tauri build` fails "
    "(dev only warns). Raise Rust with `cargo update -p tauri --precise <ver>`."
)
def ci_tauri_versions_agree():
    rust = version_tuple(lock_version("tauri"))[:2]
    m = re.search(r"'@tauri-apps/api':\s*\n\s*specifier:[^\n]*\n\s*version:\s*([\d.]+)", read("ui/pnpm-lock.yaml"))
    npm = version_tuple(m.group(1))[:2] if m else None
    if rust != npm:
        yield f"Cargo.lock tauri {rust} vs ui/pnpm-lock.yaml @tauri-apps/api {npm}"


@check(
    "tauri.conf.json and ui/package.json carry no version: the workspace version in "
    "Cargo.toml is the only one (iOS builds pass it with --config)."
)
def ci_single_version_source():
    for path in (TAURI_CONF, "ui/package.json"):
        if "version" in json.loads(read(path)):
            yield f"{path}: top-level \"version\""


@check(
    "ui/.npmrc keeps ignore-scripts, minimum-release-age and engine-strict, and "
    "nothing re-enables install scripts (pnpm.onlyBuiltDependencies) or installs "
    "unpinned packages on the fly (npx --yes)."
)
def ci_frontend_supply_chain():
    npmrc = read("ui/.npmrc")
    for line in ("ignore-scripts=true", "minimum-release-age=2880", "engine-strict=true"):
        if not re.search(rf"^{re.escape(line)}$", npmrc, re.M):
            yield f"ui/.npmrc: missing `{line}`"
    if "onlyBuiltDependencies" in read("ui/package.json"):
        yield "ui/package.json: pnpm.onlyBuiltDependencies"
    yield from grep(
        r"npx\s+(--yes|-y)\b",
        [".github/workflows/*.yml", "scripts/*", "ui/package.json"],
        allow=["scripts/check-invariants.py"],
    )


# ---------------------------------------------------------------- packaging


@check(
    "Only LICENSE at the repo root may look like a licence (GitHub's About sidebar "
    "lists every licence-named root file); bundled texts live in ramus-tauri/licenses/, "
    "and the root LICENSE is bundled through bundle.resources' map form, never copied "
    "under ramus-tauri/ (cargo-about would read it as the crate's own licence)."
)
def pkg_single_root_licence():
    for f in tracked("*"):
        top = f.split("/")[0]
        if re.match(r"(?i)(licen[cs]e|copying|notice)", top) and f != "LICENSE":
            yield f
    for f in tracked("ramus-tauri/LICENSE*", "ramus-tauri/*/LICENSE"):
        yield f


@check(
    "The macOS bundle minimum matches the macOS runner: the bundled libmpv stack is "
    "Homebrew bottles built for the runner's macOS, and tauri-cli hands the minimum "
    "to rustc as MACOSX_DEPLOYMENT_TARGET."
)
def pkg_macos_minimum_matches_runner():
    minimum = version_tuple(json.loads(read(TAURI_CONF))["bundle"]["macOS"]["minimumSystemVersion"])[0]
    for wf in (".github/workflows/ci.yml", ".github/workflows/release.yml"):
        for n, line in enumerate(read(wf).splitlines(), 1):
            for runner in re.findall(r"\bmacos-(\d+)\b", line):
                if not line.strip().startswith("#") and int(runner) != minimum:
                    yield f"{wf}:{n}: macos-{runner} vs minimumSystemVersion {minimum}"


@check(
    "macOS signing stays ad-hoc (signingIdentity \"-\") with hardenedRuntime off: "
    "hardened runtime's library validation refuses the ad-hoc Frameworks dylibs. "
    "Turn it on only together with a real certificate."
)
def pkg_macos_signing():
    mac = json.loads(read(TAURI_CONF))["bundle"]["macOS"]
    if mac.get("signingIdentity") != "-" or mac.get("hardenedRuntime") is not False:
        yield f"{TAURI_CONF}: signingIdentity={mac.get('signingIdentity')!r} hardenedRuntime={mac.get('hardenedRuntime')!r}"


@check(
    "tauri.conf.json uses bundle.license, not licenseFile; ramus-tauri keeps "
    "[[bin]] name = \"ramus\" (Linux bundler and signing expect it) and the cdylib "
    "crate type (Android loads it)."
)
def pkg_tauri_shape():
    if "licenseFile" in read(TAURI_CONF):
        yield f"{TAURI_CONF}: licenseFile"
    cargo = toml("ramus-tauri/Cargo.toml")
    if [b.get("name") for b in cargo.get("bin", [])] != ["ramus"]:
        yield "ramus-tauri/Cargo.toml: [[bin]] name is not \"ramus\""
    if "cdylib" not in cargo["lib"].get("crate-type", []):
        yield "ramus-tauri/Cargo.toml: crate-type lacks cdylib"


@check(
    "The iOS deployment target is one value in three places: .cargo/config.toml "
    "(raw cargo builds), tauri.conf.json bundle.iOS.minimumSystemVersion (the Xcode "
    "build's cargo run gets this one) and project.yml."
)
def ios_deployment_targets_agree():
    cargo = toml(".cargo/config.toml")["env"]["IPHONEOS_DEPLOYMENT_TARGET"]["value"]
    conf = json.loads(read(TAURI_CONF))["bundle"]["iOS"]["minimumSystemVersion"]
    m = re.search(r"deploymentTarget:(?:\s*#[^\n]*\n)*\s*iOS:\s*([\d.]+)", read(PROJECT_YML))
    yml = m.group(1) if m else None
    if not cargo == conf == yml:
        yield f".cargo/config.toml {cargo}, tauri.conf.json {conf}, project.yml {yml}"


@check(
    "libmpv on iOS is 1337raspberry/MPVKit-lavfi at one exact version in Package.swift, "
    "project.yml and Package.resolved (the plugin compiles against one resolution "
    "and the app links the other). Never upstream mpvkit/MPVKit: its FFmpeg lacks "
    "the tap's filters."
)
def ios_mpvkit_pin():
    swift = re.search(r'MPVKit-lavfi\.git",\s*exact:\s*"([\d.]+)"', read("plugins/tauri-plugin-ramus-ios-bridge/ios/Package.swift"))
    yml = re.search(r"MPVKit-lavfi\.git\s*\n\s*exactVersion:\s*([\d.]+)", read(PROJECT_YML))
    resolved_path = "ramus-tauri/gen/apple/ramus-tauri.xcodeproj/project.xcworkspace/xcshareddata/swiftpm/Package.resolved"
    pins = json.loads(read(resolved_path))["pins"]
    res = next((p["state"].get("version") for p in pins if "MPVKit-lavfi" in p["location"]), None)
    got = (swift and swift.group(1), yml and yml.group(1), res)
    if None in got or len(set(got)) != 1:
        yield f"Package.swift {got[0]}, project.yml {got[1]}, Package.resolved {got[2]}"
    yield from grep(r"github\.com/mpvkit/MPVKit", ["plugins/*", "ramus-tauri/gen/apple/*"], comments=True)


@check(
    "project.yml: no DEVELOPMENT_TEAM (Tauri sets the team per build), no inputFiles "
    "on the Rust build phase, $(DT_TOOLCHAIN_DIR) not $(TOOLCHAIN_DIR) (the Metal "
    "Toolchain takes over TOOLCHAIN_DIR), and TARGETED_DEVICE_FAMILY 1 (iPhone only)."
)
def ios_project_yml():
    for n, line in code_lines(PROJECT_YML):
        if re.search(r"DEVELOPMENT_TEAM|\binputFiles\b|\$\(TOOLCHAIN_DIR\)", line):
            yield f"{PROJECT_YML}:{n}: {line.strip()}"
        m = re.search(r"TARGETED_DEVICE_FAMILY:\s*(\S+)", line)
        if m and m.group(1).strip("\"'") != "1":
            yield f"{PROJECT_YML}:{n}: {line.strip()}"


@check(
    "tao >= 0.37: on the iOS 27 SDK an app must adopt the UIScene lifecycle, and "
    "tao < 0.37 leaves the window outside the scene (blank screen)."
)
def ios_tao_scene_support():
    v = lock_version("tao")
    if version_tuple(v) < (0, 37):
        yield f"Cargo.lock: tao {v}"


@check(
    "Media3 stays in [1.6.0, 1.10.0): 1.6 keeps the notification alive through "
    "errors (the locked-phone fix); 1.10 changes the MediaNotification.Provider "
    "contract the service implements."
)
def android_media3_range():
    path = "plugins/tauri-plugin-ramus-ios-bridge/android/build.gradle.kts"
    m = re.search(r'val media3 = "([\d.]+)"', read(path))
    if not m or not (1, 6, 0) <= version_tuple(m.group(1)) < (1, 10, 0):
        yield f"{path}: media3 {m and m.group(1)}"


# ---------------------------------------------------------------- runner


def main(argv: list[str]) -> int:
    only = argv[argv.index("-k") + 1] if "-k" in argv else ""
    failed = 0
    for name, rule, fn in CHECKS:
        if only not in name:
            continue
        try:
            problems = list(fn())
        except Exception as e:  # a check that cannot run is a failure, not a pass
            problems = [f"check crashed: {type(e).__name__}: {e}"]
        if problems:
            failed += 1
            print(f"FAIL {name}\n  {rule}")
            for p in problems:
                print(f"    {p}")
    ran = sum(1 for n, _, _ in CHECKS if only in n)
    print(f"{ran - failed}/{ran} invariant checks passed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
