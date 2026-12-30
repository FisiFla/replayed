# replayed

> **100% local, zero-cloud game clipping and replay buffer for Windows.**

replayed is an open-source alternative to [Outplayed](https://overwolf.com) and
[Ascent](https://tryascent.gg). It records, edits and stores gameplay on your PC.
It needs no account or Overwolf runtime and sends no telemetry.

Press **Ctrl+F8** during recording or let a supported game event trigger a clip.
By default, replayed saves up to 30 seconds before the trigger and 5 seconds
after it. It copies the encoded video from the replay buffer without encoding
it a second time. You can also keep a full match or session.

> **Naming.** Everything is `replayed` — the repository, the product, the Start
> Menu shortcut, the install directory (`%LOCALAPPDATA%\replayed`), the window
> title, the tray, the log file (`replayed.log`), the executable (`replayed.exe`),
> the database (`replayed.db`), the GSI config name
> (`gamestate_integration_replayed.cfg`), the Run-key value name and the crates
> (`replayed-cli`, `replayed-encoder`). There is no second name left over from
> the project's earlier spelling.
>
> An install from before the rename keeps its data where it was: the old
> `%LOCALAPPDATA%\localplay` directory is moved over on first start, so the
> clips, the index and the settings are not lost.

![The library: a grid of clip cards](docs/screenshots/library.png)

| Clip page | Sessions | Storage |
|---|---|---|
| ![A clip with its trim timeline](docs/screenshots/clip.png) | ![A session with its markers](docs/screenshots/sessions.png) | ![The storage view](docs/screenshots/storage.png) |

*The screenshots use Chromium and generated media from `npm run shots` in `apps/desktop`.
The [verification ledger](docs/verification-status.md) records separate Windows playback tests.*

---

## Using replayed

**This section is for people who want to clip their gameplay.** Everything below it is for
reviewers and developers, and assumes you are reading the source.

- **Install.** There is no published installer yet. For a test build, follow
  [the Windows packaging instructions](docs/packaging.md). Check the
  [release status](docs/production-review.md) before relying on it for important recordings.
  The Windows installer currently lacks an Authenticode signature.
- **What you need.** Windows 10 1903+ or Windows 11, 64-bit, and a GPU with a hardware encoder
  (NVIDIA, Intel or AMD). The capture path is Windows-only, and there is no software-encoder
  fallback a user can reach.
- **How you clip.** Start a recording from the tray icon or the window, then press **Ctrl+F8**.
  The replay buffer keeps the last 30 seconds in memory, so the clip includes the seconds
  *before* you pressed the key. A game event can cut a clip for you, on the games listed in
  [the user guide](docs/USER-GUIDE.md#the-games-that-are-supported).
- **Choose what to keep.** In [Automatic recording](docs/USER-GUIDE.md#automatic-recording-is-off-by-default),
  choose manual clips, selected highlights, full matches or full sessions by game. Then
  press **Start recording** to arm the watcher.
- **Record outside a game.** Choose **Record screen** to save the configured window
  or monitor until you press Stop. Each recording starts with audio off unless you select desktop sound.
- **Review and edit.** [Watch full sessions and find highlights](docs/USER-GUIDE.md#watch-a-session-and-find-highlights)
  with game events, your own markers or visual cues. [Save an edit project](docs/USER-GUIDE.md#combining-clips-and-exporting-one),
  adjust framing and speed or mix game, microphone and application audio on export.
- **Keep a local copy.** [Import an MP4, reconnect a moved file or back up recordings](docs/USER-GUIDE.md#import-back-up-and-restore).
  You can [back up game profiles, video presets and hotkeys](docs/USER-GUIDE.md#back-up-recording-settings) separately.
  The Library includes [collections and Recently deleted](docs/USER-GUIDE.md#collections-and-recently-deleted).
- **Where things live.** The default library, index, logs and settings live under
  `%LOCALAPPDATA%\replayed`. You can choose a different media folder. Edit projects
  and visual cues stay in the local WebView2 profile.

The full guide — the supported-games matrix, what is and is not recorded, uninstalling, and
troubleshooting — is in **[docs/USER-GUIDE.md](docs/USER-GUIDE.md)**.

> **Status.** replayed is pre-alpha. What has been verified on real Windows hardware, and what
> has only been type-checked, is recorded item by item in
> [`docs/verification-status.md`](docs/verification-status.md) — including the fact that the
> game integrations have never run against a real game.

---

## Non-negotiable principles

These constrain every design decision in this repo. A change that violates one of
these is a bug, not a tradeoff.

| # | Principle | What it rules out |
|---|-----------|-------------------|
| 1 | **Zero cloud, zero logins** | Accounts, telemetry, crash reporting, cloud upload, SaaS dependencies, feature gates |
| 2 | **No Overwolf** | Any dependency on the Overwolf runtime, its SDK, or its ad-injection model |
| 3 | **Minimal resource usage** | Bundled Chromium/Electron, always-on GPU readback, unbounded RAM buffers |
| 4 | **Auto & manual clipping** | Hotkey-only clipping; game events must be able to trigger the buffer too |
| 5 | **Instant scrubbing & trim** | Trims and compatible joins copy compressed video. Changing the video requires choosing a render size or an explicit export. |

---

## Status

**0.3.0-rc.1 is an unreleased test candidate.** On Windows, replayed has
[recorded a 4K30 desktop clip](docs/verification-status.md#59-windows-cli-capture-2026-12-13)
and played generated clips in WebView2. In [the latest hardware tests](docs/verification-status.md#60-offline-recording-and-editing-2026-12-14),
an RTX 3090 encoded generated 4K60 frames without drops when idle. At 87–95% GPU
use, the same test dropped about a third of the frames. Try 30 fps or a smaller
frame size if the drop count climbs during play.

[Five games have event integrations](docs/local-parity.md#which-games-can-supply-events).
They have been tested with fixtures, mock servers and generated logs. Live matches
still need verification. The [production review](docs/production-review.md)
covers the remaining checks before release. The [verification ledger](docs/verification-status.md)
keeps the measurements and earlier results. Off Windows, capture uses synthetic
sources, so passing those tests alone cannot establish recording performance.

**Before trying the new build**, back up the library and configuration. It upgrades the
database to v8 and saves settings as v2. See [rollback guidance](docs/runbooks/release-checklist.md#rollback-of-a-test-library).

---

## What replayed will not do

| Outside the project's scope | What you can do locally |
|---|---|
| **Highlights that require a third-party event provider** | Use process detection and a full session. Add manual markers or match user-selected visual cues in the saved recording. |
| **Cloud uploads, sharing, accounts and social profiles** | Keep files, edit projects and backups under your control. |
| **Automatic CPU fallback during capture** | Live recording requires a working GPU encoder. The testing encoder stays behind a build feature. Converting a saved clip to another size or format is a separate, offline action. |

## Privacy

What this app records, and where it goes. Nothing in it phones home.

**What is recorded**

- **Your display or window** via Windows Graphics Capture. The replay buffer keeps
  footage in memory. Full recordings also write video to disk.
- **Game audio** via WASAPI. The default **Game only** targets a watched game and
  its child processes. It needs Windows build 20348 or newer. An absent game means
  silence and unsupported process isolation blocks startup. **All desktop sound**
  includes calls, alerts and music on the chosen output. **Video only** disables audio.
- **An optional camera overlay** requires a separate click during a recording.
  It is an ordinary window on your chosen monitor. Display recordings can include
  it. A recording targeting the game window alone excludes it.
- **Your microphone, only if you turn it on.** It is off by default (`[mic] enabled`) and goes on
  its own audio track.
- **One optional application**, including its child processes. Entering an executable in
  *Separate application audio* requires process isolation for both game and app. Absent
  processes leave silence on their track. Both tracks are audible in the default clip mix.
- **Game events** while watching or recording. League, CS2, Dota 2, Rocket League and
  World of Warcraft Retail can mark the timeline and signal match or boss encounter
  boundaries. See the [game list](docs/USER-GUIDE.md#the-games-that-are-supported).
- **A clip index** (a local SQLite database: clip and session paths, sizes, durations, favourite
  flags, the marker rows) and **a log file** of the app's own warnings and errors. The log
  holds file paths and error text, never the GSI token and never footage.

**What the events themselves carry.** The derived game payload is stored **verbatim**, in the
`events.payload` column and in the log: in-game **player names**, kill/death/assist totals, and
for League the match **scoreboard** — every player's name, champion, team, kills, deaths,
assists and an `is_local` flag. It is a record of the match, not a clip of it. The GSI token
and the footage are never in either place. The Rocket League reader discards player
names and match identifiers before publishing an event. The World of Warcraft reader
emits only encounter markers and results. Neither the combat log nor its names are copied
to the library.

**Where it lives.** The app uses one per-user folder (`%LOCALAPPDATA%\replayed` for the
config, the database, the logs, the thumbnails and, unless you chose another folder in
Settings, the clips). Moving a clip to Recently deleted leaves the file in place, subject
to the usual cleanup rules. Permanent deletion, session deletion and storage cleanup remove
the files. Uninstalling leaves your clips in place. The WebView2 profile separately
holds edit projects and visual cues. Local backups include footage, markers and
Recently deleted items. They are unencrypted. Store them privately.

**Local only.** Session summaries stay on this computer. There is no account, telemetry,
crash reporting or upload. For game integrations the app polls
`127.0.0.1:2999` for League events and, if enabled, listens on `127.0.0.1` for CS2 / Dota 2.
The optional Rocket League reader checks the peer process on `127.0.0.1:49123` before reading.
The listener binds loopback only and rejects any request without its generated token; a test
in `crates/events` asserts that nothing else in that crate opens a socket to a non-loopback
address.

**One exception, and it is yours to press.** *Settings → Updates → Check for updates* asks
whether there is a newer release. That is the only request this application makes to another
machine: one HTTPS GET to this project's own GitHub release page
(`https://github.com/FisiFla/replayed/releases/latest/download/latest.json`), and then, only
if you press **Download and install**, one download of the installer from the same page.
There is no check at startup, no polling, no background task and no telemetry — if you never
press the button, nothing is ever requested. What it downloads is checked against the
minisign public key this build was made with, and a file that does not match is refused
before anything is installed. The release workflow requires the corresponding private
key in the protected signing environment. That key is never part of the application.

**Your input.** The app never sends keystrokes or mouse input and never writes to a game
client's API. The Settings button that installs the Game State Integration file writes exactly
one file into the game's own `cfg` folder. The desktop can refresh an existing integration when recording starts.

---

## Architecture

```
                      ┌──────────────────────────────────────────────┐
                      │  replayed.exe  (Tauri v2 shell)             │
                      │  ┌────────────────────────────────────────┐  │
   global hotkey ────▶│  │  frontend (Vite + webview)             │  │
   Ctrl+F8            │  │  dark-mode timeline / scrubber / trim  │  │
                      │  └───────────────┬────────────────────────┘  │
                      │                  │ Tauri IPC (commands)     │
                      │  ┌───────────────▼────────────────────────┐  │
                      │  │  Rust core                             │  │
                      │  │                                        │  │
                      │  │  ┌──────────┐   ┌──────────────────┐   │  │
   game events ──────▶│  │  │ events   │──▶│ replay (ring buf)│   │  │
   (LoL :2999,        │  │  └──────────┘   └────────┬─────────┘   │  │
    CS2/Dota2 GSI)    │  │                          │             │  │
                      │  │  ┌──────────┐   ┌────────▼─────────┐   │  │
                      │  │  │ capture  │──▶│  encoder (HW)    │   │  │
                      │  │  │ WGC      │   │ NVENC/QSV/AMF    │   │  │
                      │  │  │ + WASAPI │   │ (MFT; ffmpeg     │   │  │
                      │  │  │          │   │  copies the      │   │  │
                      │  │  │          │   │  stream)         │   │  │
                      │  │  └──────────┘   └────────┬─────────┘   │  │
                      │  │                          │             │  │
                      │  │  ┌──────────┐   ┌────────▼─────────┐   │  │
                      │  │  │ media    │◀──│  store (SQLite)  │   │  │
                      │  │  │ ffmpeg   │   │  clips / tags    │   │  │
                      │  │  └──────────┘   └──────────────────┘   │  │
                      │  └────────────────────────────────────────┘  │
                      └──────────────────────────────────────────────┘
                                        │
                          ┌─────────────▼──────────────┐
                          │  RAM ring + clip store     │
                          │  (bounded, RAM-only)       │
                          └────────────────────────────┘
```

### Key flows

**Replay buffer (the core loop).** `capture` continuously pulls GPU frames via
Windows Graphics Capture and hands them to `encoder`, which emits an
already-compressed H.264/HEVC elementary stream. Because the stream is compressed,
the ring buffer holds *packets*, not raw frames — a 120 s buffer costs tens of MB
rather than several GB. The packets are held in **RAM**, bounded by
`buffer.ram_cap_bytes` (256 MiB by default) and evicted oldest-first; **buffering writes
nothing to the disk at all**. (A full *session* recording does write segments to
`sessions/`.) On trigger, `replay` splices the held window
`[trigger − pre_seconds, trigger + post_seconds]` and hands it to `media` for a
lossless `-c copy` container remux.

**Lossless edits.** Trims, default sequence edits and highlight reels copy video packets. A cut
can start at the preceding keyframe. An MP4 player may hide lead-in still present
in the file. Do not rely on these edits for redaction. Joins require compatible
stream layouts, including matching audio roles and time bases.

**Rendering a project.** Choose a landscape, portrait or square canvas to combine
clips with different resolutions, frame rates or audio layouts. Replayed writes a
new 30 fps H.264 video using each cut’s fit or crop setting and the default audio
mix. The originals stay in the library. See [the editor guide](docs/USER-GUIDE.md#combining-clips-and-exporting-one).

**Background operation (the desktop app).** `replayed.exe` is a tray application: the
window is a review pane you open when you want it, and *closing* it hides it, because a
clipper that exits when its window closes ends the recording every time its user tidies the
screen. The clip hotkey (`[hotkeys] clip`, `Ctrl+F8` by default) is registered with
`RegisterHotKey` at startup and is what takes a clip while the window is hidden; the tray
icon and its tooltip carry the recording state, and the tray menu shows/hides the window,
starts and stops recording, saves a clip now, opens `config.toml` and quits. A chord that
cannot be registered — another application already owns it, or another replayed does, since
the CLI and the desktop app cannot both hold one chord — is reported in the window, in the
tooltip and in the log, and the window keeps working without it. A chord is Ctrl, Alt and Shift
plus one key: a letter or a digit must carry Ctrl or Alt (Shift alone is not enough, because the
chord is claimed system-wide), while an F-key may stand alone or with Shift. `[app]
start_with_system` (default `false`) is the Windows Run-key entry; it starts the app with
`--background`, so a login start goes to the tray with the window hidden. Quitting from the tray
stops the recorder and finalises the segment in flight; installing an update asks first, because
the updater's own exit bypasses that path.

**Game events.** Four titles use local connections and one uses a local log.
- *League of Legends* — poll `https://127.0.0.1:2999/liveclientdata/allgamedata`
  (its certificate is issued by a root the client pins) for kills/deaths/objectives. On by
  default (`[events] lol_poll_enabled`).
- *CS2 / Dota 2* — a `127.0.0.1`-bound HTTP listener consuming Valve's Game State
  Integration POSTs via a user-installed config file.
- *Rocket League* — an optional read-only Stats API connection to `127.0.0.1:49123`.
- *World of Warcraft Retail* — an optional read-only combat log in your chosen Logs folder.
- *Other games* — manual clips and full sessions work without a game-event feed.

The one request that leaves the machine is the update check you ask for in *Settings →
Updates*, and it goes to this project's own GitHub release page — see the
[Privacy](#privacy) section above.

---

## Tech stack

| Layer | Choice | Why |
|-------|--------|-----|
| Core | **Rust** | Memory safety, no GC pauses, direct Win32/COM bindings, low RSS |
| GUI shell | **Tauri v2** | Uses the OS webview (WebView2) — no bundled Chromium, ~10 MB shell |
| Frontend | **Vite + Svelte** | Small runtime, fine-grained reactivity fits a live timeline well |
| Capture | **Windows Graphics Capture** (no fallback backend; off Windows a synthetic stub) | Supported on Win10 1903+, per-window capture, no hook injection |
| Audio | **WASAPI** game or device audio, optional microphone and application tracks | Separate game and app capture require process loopback. Full output is an explicit choice. |
| Encode | **NVENC / QuickSync / AMD AMF** in-process, through a Media Foundation hardware MFT; the bundled `ffmpeg` sidecar only *copies* the resulting stream | Hardware encoding on the GPU at near-zero CPU cost, and one code path for all three vendors. `encode.zero_copy` unset means the hardware path whenever the hardware is there; `false` hands the frames back to ffmpeg's encoder |
| Video I/O | **Bundled `ffmpeg`/`ffprobe` sidecars** | Lossless `-c copy`, thumbnails, remux — no libav build in-tree |
| Index | **SQLite (rusqlite, bundled)** | Single-file, zero-config, embedded; indexes matches/timestamps/tags |

### Rejected alternatives

- **Electron** — 150–300 MB RSS for a UI that shows a timeline. Violates principle 3.
- **Overwolf** — principle 2, and its ad model is the thing we exist to avoid.
- **FFmpeg `gdigrab` for capture** — CPU-bound, no per-window capture, drops frames
  under load. Acceptable as a debug fallback, never as the shipping path.
- **Raw-frame ring buffer** — the frames are ARGB32, 4 bytes a pixel, so 1080p60 raw is
  ~500 MB/s. A 120 s buffer would need ~60 GB of RAM. Compressed-packet buffering is the
  entire trick.

---

## Repository layout

```
replayed/
├── .github/workflows/          # CI: tests + cross-check + frontend (macOS), the workspace
│                               #   test suite (Windows), supply chain + packaging (Ubuntu/Windows);
│                               #   release.yml: gate / build / sign / publish on a version tag
├── Cargo.toml                  # workspace manifest
├── crates/
│   ├── capture/                # WGC + WASAPI backends (Windows) behind one trait; stub elsewhere
│   ├── encoder/                # the in-process hardware MFT + the ffmpeg sidecar that copies
│   │                            #   its stream, and the NVENC/QSV/AMF selection
│   ├── replay/                 # ring buffer, segment ledger, trigger windows, clip splice
│   ├── recorder/               # the recording engine both front-ends drive
│   ├── media/                  # ffmpeg/ffprobe sidecar driver, lossless trim
│   ├── events/                 # LoL Live Client, CS2/Dota2 GSI, Rocket League Stats API
│   ├── loopback/               # Windows TCP connection owner checks for audio and events
│   └── store/                  # SQLite schema + clip/session/event index, cleanup policy
├── apps/
│   ├── replayed-cli/          # headless binary: a hotkey driver over `recorder`
│   └── desktop/
│       ├── src-tauri/          # Tauri v2 app + IPC command layer over store/recorder
│       │   └── vendor/         #   patched copies of tao and muda (no SendInput); see its README
│       └── src/                # Svelte frontend (nav rail, library, clip page, sessions,
│                                #   storage, health, settings)
├── docs/
│   ├── USER-GUIDE.md           # for the people using the app: install, first run, troubleshooting
│   ├── verification-status.md  # what is verified and how — READ IT FIRST
│   ├── platform-traps.md       # OS behaviours (macOS/BSD vs Linux/Windows) that bite
│   ├── packaging.md            # what `tauri build` produces, and what a release still needs
│   ├── anti-cheat.md           # the rules for testing next to an anti-cheat
│   └── runbooks/               # manual (Windows) verification procedures
├── xtask/                      # build helpers: `xtask sidecars …`, `xtask probe`, `xtask verify`
├── scripts/                    # the anti-cheat guards (source + built-binary), the release
│                               #   scripts and their tests, and the PowerShell glue that runs the
│                               #   harness in a desktop session
├── config.example.toml
├── LICENSE-MIT
├── LICENSE-APACHE
└── .gitignore
```

Start with [`docs/verification-status.md`](docs/verification-status.md) — the honest
ledger of what is verified, what is only type-checked, and what is unverified — and
[`docs/platform-traps.md`](docs/platform-traps.md) for the OS behaviours that have already
caused bugs here. The architecture is described above; Phase 1 acceptance is in the runbooks under
[`docs/runbooks/`](docs/runbooks/).

### Game event integrations (Phase 4)

The League poll and GSI listener are enabled by default in `[events]`. Set
`gsi_port = 0` to turn off GSI. Rocket League and World of Warcraft require
explicit game profiles and setup in the respective games.

- **League of Legends** — polls Riot's Live Client Data API
  (`https://127.0.0.1:2999/liveclientdata/allgamedata`) once a second while a game is
  running. The endpoint's certificate is issued by a root the client **pins** (the
  platform roots are disabled), so nothing is relaxed but the host-name match — an IP
  literal has no name to satisfy. The relaxation lives in exactly one file, the one that
  also pins the address, and a guard test asserts that no file in the tree disables
  chain verification and that exactly one may relax the host-name check.
- **CS2 / Dota 2** — a `127.0.0.1`-bound HTTP listener for Valve's Game State Integration.
  It requires a generated token (which the game echoes back inside the payload's `auth`
  object), rejects anything that does not carry it, and generates the
  `gamestate_integration_replayed.cfg`. In the desktop app, **Settings > Game integrations**
  has an Install button that finds the game in your Steam libraries and writes that file into
  its `cfg` folder (after checking the destination stays inside the game's install folder);
  otherwise copy the generated file there yourself. Each game has its own token; a file installed
  by an earlier build (one shared token) is refreshed by the desktop app when a recording starts,
  and has to be installed again with the CLI.

- **Rocket League** uses the [Stats API](https://www.rocketleague.com/developer/stats-api).
  Add `RocketLeague.exe` by process name and follow the [setup guide](docs/USER-GUIDE.md#enabling-rocket-league-events).
  Replayed verifies the local peer and reads match-wide goals, assists, saves,
  demolitions, crossbar hits and match boundaries. It sends no application data.

- **World of Warcraft Retail** watches the [selected Logs folder](docs/USER-GUIDE.md#recording-world-of-warcraft-encounters)
  while `Wow.exe` is running. Choose boss kills, failed attempts or both. Each matched
  attempt can have its own Full match video. The reader never changes game settings.

Selected highlights use the same lossless clip path as the hotkey. Per-event timings
can override the default clip length. Full match and Full session support markers,
manual clips and optional automatic clips. Live-game verification is still outstanding.

---

## Prerequisites (target: Windows 10 1903+ / Windows 11)

- **Rust** 1.99.1 via rustup (MSVC toolchain on Windows, pinned in `rust-toolchain.toml`)
- **Node.js** 22.x (22.22.2 or newer in that series, as required by the frontend tests) and npm
- **WebView2 Runtime** (preinstalled on Win11, evergreen on Win10)
- A GPU with a hardware encoder: NVIDIA (NVENC), Intel (QuickSync), or AMD (AMF)
- `ffmpeg`/`ffprobe` — either install them on `PATH`, **or fetch the pinned sidecars**
  with `cargo xtask sidecars fetch` (see below). They are not committed.

> **Note:** the *capture path* is Windows-only. The repository builds and its test suite
> runs on macOS, Linux and Windows (CI runs it on Linux and Windows for every pull request, and on macOS
> as well once it is on `main`);
> off Windows the pipeline uses a synthetic `StubCapture`, so a green test run proves none
> of the acceptance criteria — see
> [`docs/verification-status.md`](docs/verification-status.md).

### Getting the sidecars

The last item is a command, not a manual download. The URL and the SHA-256 of the archive
it must serve live in `xtask/sidecars.toml`; `fetch` verifies the archive against that hash
and extracts only the two binaries it lists, into `binaries/` (gitignored):

```sh
cargo xtask sidecars fetch     # verify the recorded hash, then extract
# a Windows sidecar can be fetched and inspected from macOS or Linux:
cargo xtask sidecars fetch --target x86_64-pc-windows-msvc
```

Only maintainers updating the pin need `cargo xtask sidecars record`. It rewrites
the SHA-256 in the manifest. Use `fetch` alone for a normal build.

`record` writes a **trust-on-first-use** pin: it cannot attest who served the archive, only
the bytes to expect from then on, so the URL and the hash are meant to be reviewed in the
diff and committed. A release build of the desktop app requires both tools in its installed
`binaries/` directory, beside the executable on Windows or inside `Contents/Resources` on macOS.
Missing or linked tools stop recording. The CLI and development builds can also discover
tools in a checkout or on `PATH`. The packaging story — what
`tauri build` produces, where the sidecars land, and what a release still needs — is in
[`docs/packaging.md`](docs/packaging.md).

### Verifying a Windows box

The one command that runs the acceptance checks and writes down what it saw:

```powershell
cargo xtask verify
```

It starts the buffer with a bounded, documented configuration (printed in the report) and
takes a clip through the CLI's own in-process `--self-test-clip-after` trigger — **no
keyboard or mouse input is synthesised, sent or injected anywhere in it** — then probes
that clip with ffprobe: duration against the configured window, stream count, codec,
resolution, A/V drift and audio level, next to the process's own CPU and memory against
criterion 6's thresholds, the media-vs-wall-clock ratio, the RAM budget
(`buffer.ram_cap_bytes`) and the eviction row — which reads the ring's own `evicted=`
counter out of the status line, so it passes in buffer mode, where nothing is written to the
disk at all — and criterion 7's fail-loud encoder path. Everything lands in
`target\verify\report.md`, raw output inline; checks it cannot perform are marked *not
performed* with the reason, and it exits non-zero only when a check actually failed
(`--strict` makes a *not performed* row a non-zero exit too). From a remote
(non-interactive) shell — where there is no desktop to
capture — use `scripts\verify-in-interactive-session.ps1`, which runs it in the logged-on
user's session through a one-shot scheduled task and cleans the task up afterwards.

The harness first ran on Windows on 2026-10-15 (it was built on macOS against the synthetic
backends) and again on 2026-10-16, after the harness itself was corrected; its own report
is still part of what a fresh run checks. It cannot verify
the GUI window, a real keypress, anything needing a real game, or the live capture-clock
divergence; §9 of [`docs/verification-status.md`](docs/verification-status.md) lists what
stays manual.

---

## Roadmap

- [x] **Phase 0** — repo, tooling, design spec
- [x] **Phase 1** — capture + loopback audio + hardware encode + ring buffer + hotkey trigger (PoC).
      **Ran on real Windows hardware** and produced correct clips. The 4K shortfall found on
      2026-09-23 ([issue #1](https://github.com/FisiFla/replayed/issues/1), closed) is
      fixed by the zero-copy path, where captured textures go straight to the hardware encoder:
      59.6 of 60 fps with no dropped frames and 3.1–4.0% of one core
      ([`docs/verification-status.md`](docs/verification-status.md) §13–§15).
- [x] **Phase 2** — Tauri shell, timeline scrubber, clip trim. The window and its
      recording wiring exist, and so do the tray, the global clip hotkey and the
      hide-on-close behaviour that make it a background application; all of it is exercised
      **headlessly in CI**, and the window itself was opened once on the Windows test
      machine on 2026-09-26. The UI has since been read out of a real session through UI
      Automation (§54), and on 2026-10-24 hide-on-close and the hotkey *installation* were
      observed on the Windows box (§51) — the tray's icon and a physically pressed key still
      have not been.
- [x] **Phase 3** — SQLite index, storage manager, auto-cleanup policies *(host-verified,
      and the bundled-SQLite store now builds and its tests run on the Windows box too)*
- [x] **Phase 4** — LoL Live Client + CS2/Dota2 GSI event integrations *(implemented and
      tested against local mocks; **never run against a real game** — see
      [`docs/verification-status.md`](docs/verification-status.md))*
- [ ] **Phase 5** — full-session recording, chapter marks, packaging/installer. The recording
      and the chapter marks are **done**: full-session mode with lossless finalise and crash
      recovery, an optional microphone on its own track, game-driven auto-record (off by
      default), the session IPC and a desktop session view that plots the markers and cuts a
      clip out of a finished session. What keeps this item unticked is **packaging**: bundling
      and the sidecar resource mapping are configured and a macOS `.app` was built and
      inspected, and the **Windows installer now builds, installs, uninstalls and reinstalls on
      real hardware** ([`docs/packaging.md`](docs/packaging.md) §3.5 — measured 2026-09-26, first
      time any of it was observed rather than inferred). What is still missing is **code signing
      and notarisation**. The auto-updater **now exists** — a signed, user-initiated check
      against this project's own GitHub Releases, with the artifact checked against a pinned
      minisign key before it is installed — but it has **never been used end to end**: no
      release has been signed with the release key and offered to an installed copy yet, so
      what is missing there is the evidence, not the code
      ([`docs/verification-status.md`](docs/verification-status.md) §27).

> **Caveat on every `[x]` above.** The Windows-only surface has now run on Windows: on
> 2026-09-24 the whole Rust workspace was built **and its test suite executed** on the Windows test machine,
> and a real desktop session produced a clip — WGC capture, WASAPI loopback, a microphone
> track surviving the concat and `h264_nvenc` chosen by `vendor = "auto"`, all for the first
> time. Three test defects were found and fixed by doing it, and the fourth failure — the
> audio timeline, not a test defect at all — was later explained and fixed (ledger §10.4).
> The game integrations still need live verification. Testing uses no synthetic input.
> (The desktop GUI
> did run on the Windows test machine on 2026-09-26, and `cargo xtask verify` on 2026-10-15; on
> 2026-10-24 `cargo xtask verify` passed there (29 checks, §47–§48), the UI was read out of a real
> window (§54), hide-on-close and the hotkey install were observed (§51), and autostart wrote and
> then removed its registry value (§50). Still unobserved: the tray icon itself in the notification
> area, and a physically pressed key.) The per-item truth is in
> [`docs/verification-status.md`](docs/verification-status.md) — §10 is that session, and its
> headline paragraph is the short version.

Phase 1's eight acceptance criteria and how to run them are in the
[Phase 1 verification runbook](docs/runbooks/phase-1-verification.md).

---

## License

Dual-licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option. This is the Rust ecosystem convention and is compatible with
shipping an LGPL-licensed `ffmpeg` sidecar.

The desktop window also bundles the Inter and JetBrains Mono typefaces (SIL OFL 1.1) and a
subset of the Lucide icons (ISC); their licence texts are in
[apps/desktop/THIRD_PARTY_NOTICES.md](apps/desktop/THIRD_PARTY_NOTICES.md).

### A note on the `ffmpeg` build

Release builds use **hardware** encoders (`nvenc`/`qsv`/`amf`) and stream copy.
The bundled **LGPL** `ffmpeg` is sufficient for those operations. The
[software-encoder tests](CONTRIBUTING.md#build-and-test) need a separate ffmpeg
with `libx264`.
