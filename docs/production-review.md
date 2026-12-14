# Production review for replayed 0.3.0-rc.1

**Hold the public release pending the checks below.** The 14 December 2026
candidate passed local and native Windows tests with generated recordings.
Installation, real game matches and a signed update still need operator testing.
No tag or release was created. This review includes the changes on top of
[4320c66](https://github.com/FisiFla/replayed/commit/4320c662973fe15b75158f0d4c55d97d91e75f91).

The review covered the capture, encoder, events, replay, media, recorder and store crates,
the CLI, the Svelte frontend and Tauri shell, vendored code checks, dependencies,
packaging, CI and release tooling. The tests used disposable libraries and synthetic media.
The [verification ledger](verification-status.md) records earlier Windows runs separately.

**Unreleased recording and review changes.** The next pass started at
[6eeeff1](https://github.com/FisiFla/replayed/commit/6eeeff157cf8a1369a4bff9045150331cf00e8d0).
[Verification §58](verification-status.md#58-local-recording-and-review-on-macos-2026-12-13)
covers game profiles, match boundaries, separate application audio, editing and library
recovery. [Verification §59](verification-status.md#59-windows-cli-capture-2026-12-13)
records a native 4K30 NVENC clip with default output audio. The process-only clip
was effectively silent. [Verification §60](verification-status.md#60-offline-recording-and-editing-2026-12-14)
records a separate two-process audio test with known signals, native editor and
desktop checks, the 4K60 results under load and the [local feature comparison](local-parity.md).
Validate process audio with the games and voice applications you intend to use.

The table below describes the earlier candidate. The new build upgrades the
index to v8 on first open and writes v2 settings on save. Follow the
[backup and rollback instructions](runbooks/release-checklist.md#rollback-of-a-test-library)
before trying it on an existing library.

## Findings addressed

| Priority | What could go wrong | What changed and how it was checked |
|---|---|---|
| High | Recovery or cleanup could mistake an unrelated file for a session, overwrite output after a crash, or remove extra files in a session directory. | Recovery, retention and desktop deletion check ownership, names, links and contents. Recovery probes video and preserves the source on failure. Tests cover missing tools, partial recordings, conflicting paths, shared references and unexpected files. |
| High | The desktop could still capture game audio after an explicit opt-out. A damaged configuration could be mistaken for a fresh install. | Desktop and CLI respect video-only mode. An invalid recording configuration blocks starting. Tests cover disabled audio, invalid settings and unreadable paths. |
| High | A check or install invoked directly from the webview could bypass application controls. A recording could start while an installer was downloading. | Only Rust creates checked offers from the configured endpoint. Installation requires the exact release URL and signature verification. Tests cover the permissions, recording consent, an armed watcher and the final check under the recorder lock. |
| High | A damaged installation could run an unrelated copy of FFmpeg. Packaging checks missed a modified FFprobe. | Desktop release builds require the installed pair. The extracted tools are checked against the pinned archive. Tests reject a changed archive, an altered executable, a misplaced tool and duplicates. |
| High | Slow FFmpeg startup could push audio and video more than 150 ms apart. | Wait for the first authenticated game-audio connection before capture. The delayed-launch regression passes without relaxing the limit. Video-only capture skips the wait. |
| Medium | Clip failures lost their cause, the watcher could stay armed, and stopping could discard footage without a clear indication of what was being saved. | The UI distinguishes watching, buffering, saving a session and pending clips. Full-session clips include the game and microphone mix. Recorder, media and UI tests cover these states. |
| Medium | Encoder settings could overwrite a concurrent change to frame rate or output size. | The frontend sends edited keys and Rust validates and merges them under the settings lock. Tests distinguish omitted keys, explicit auto mode and invalid combinations. |
| Medium | Local event traffic could delay shutdown. The production web build contained a screenshot override. Browser errors did not block CI. | The loopback client has a total I/O deadline and bounded framing. The CLI observes shutdown between event bursts. Chromium uses a separate build. Production assets exclude the override and source maps. Failed browser and synthetic clip checks now fail CI. |

The release workflow also preserves existing drafts, checks the tag again before publication
and requires both signing secrets. The version check now covers the running CLI in CI.
The Rust toolchain is pinned to 1.99.1 to match the workflows.

## Local verification of the initial candidate

| Check | Result |
|---|---|
| Locked Rust workspace | 1,034 passed. The one ignored live archive test passed separately with the pinned Windows pair. |
| Desktop Rust | 360 unit tests and 6 updater tests passed. |
| Frontend | A clean install on Node 22 passed Svelte checks, 429 tests, the production build and 236 Chromium assertions across 21 screenshots. The Chromium harness uses mocked IPC. |
| Recording | Two 30-second software-encoder runs each passed 17 checks with 0 failures and 13 unavailable. The final clip was 8.061 s for an 8 s target, with 61 ms drift against a 100 ms limit. The ring evicted 23 fragments and stayed under its 16 MiB limit. |
| Windows code | Windows-target Clippy passed for both Rust workspaces, including release code. The Mac used LLVM and MinGW headers for C dependencies. There was no MSVC link, Windows execution or GPU capture. |
| Packaging | The unsigned Mac test bundle reported the candidate version. Both included Windows executables matched the pinned archive. The host tools are local Homebrew binaries. Do not distribute this bundle. |
| Release tooling | 49 Python tests passed. A temporary key signed a disposable fixture. The matching key verified it, the app's unrelated pinned key rejected it, and changing the bytes failed verification. Both Windows manifest entries matched the intended URL and signature. |
| Quality and supply chain | Formatting, Clippy, actionlint, the source API guard and its tests, both cargo-deny checks, npm audits and Gitleaks passed under repository policy. The existing test-only RSA advisory exception remains. Vendored Tao still emits warnings on Mac. |

Use [CONTRIBUTING.md](../CONTRIBUTING.md) for the test commands. The synthetic recording
check is `cargo --locked xtask verify --dev-software-encoder --seconds 30`. Its hardware
checks are explicitly unavailable. Rebuild the CLI without test features before using it
outside the harness.

## Offline feature review, 14 December

The latest pass covered the changes since
[249e120](https://github.com/FisiFla/replayed/commit/249e120958e4c7768ec50555c9944fd82a3bacaf).
The app remains a Windows pre-alpha. The highest-impact findings were these.

| Area | Finding and fix | Remaining check |
|---|---|---|
| Privacy | A missing game could open the entire audio endpoint. Game-only capture now stays silent or reports an unsupported backend. The camera must close before a new recording can start. | Verify real game and voice process boundaries and camera permission on the target PC. |
| File safety | A recycled database ID or redirected output could change an unrelated recording. Desktop operations check row versions, render privately and publish without replacing a destination. | Exercise external drives and interrupted transfers. Keep an independent backup. |
| Video | Concurrent Intel encoder discovery crashed a process. GPU frames could be reused while a consumer held them, and a stalled writer could leave playback behind. Discovery is serialized, texture leases survive outstanding references and the writer recovers its timing. | 4K60 dropped frames on a heavily loaded RTX 3090. Lower the rate or resolution if the drop count climbs. |
| Audio and editing | Zero-time input seeks lost the opening AAC samples on Windows. Some cuts leaked neighbouring audio. Whole-file renders start without seeking and edited cuts isolate decoders. | Check long projects and variable-rate footage on real storage. |
| Review | A match could close before the final selected highlight was admitted. Live labels could also outlast the recording. The end boundary now follows admission, and only the active ID and start time can mark a row as recording. | Test each game feed live with consent. Missing events can still leave incomplete sessions. |

## Release gates

1. **Verify the exact candidate on Windows.** Run native CI, unpack the NSIS installer,
   check the executable imports and both media tools, then exercise install, upgrade and
   uninstall with an isolated library. The default installation and data directories share
   a path. Ensure the library survives. Old sessions can remain listed after changing
   `sessions_dir`. Restore the original root and restart to operate on those recordings.
2. **Verify recording on hardware.** Follow the [release checklist](runbooks/release-checklist.md)
   for the tray, physical hotkeys, microphone playback, post-roll, resize, 4K60, CPU and
   memory measurements, and a 72-hour soak. Check NVENC, Quick Sync and AMF on available
   devices. A lost graphics device still ends the recording. The older estimate of roughly
   53 ms per segment join did not reproduce on synthetic constant-rate footage. Check
   variable-rate captures before closing that issue. Validate game events only on an
   approved setup with the operator's safety rules in effect.
3. **Configure signing and rehearse delivery.** The repository had no release environment,
   tags or published releases at review time. Configure required reviewers and both updater
   secrets as described in [packaging §5.10](packaging.md#510-the-release-pipeline-githubworkflowsreleaseyml).
   Confirm the private key matches the pinned public key. Run a prerelease through the
   workflow, then verify the signed update path from an older installed build. GitHub's
   latest endpoint excludes prereleases. Test cancellation, an armed watcher and recording
   during download. The Windows installer still lacks Authenticode signing. Decide on the
   placeholder icon before public distribution.
