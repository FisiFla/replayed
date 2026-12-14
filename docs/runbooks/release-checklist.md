# Release checklist

Tick every box on the release candidate and attach the filled copy to the GitHub Release.

## Automated (must be green on the tagged commit)
- [ ] CI: macOS tests, Windows tests, supply-chain (cargo-deny, npm audit, gitleaks, API guard)
- [ ] Unpack NSIS and run `python -I scripts/check-bundled-sidecars.py <directory-containing-replayed.exe>`. Verify both tools match the pinned LGPL archive.
- [ ] `release.yml` ran end to end on a **prerelease tag** first (`vX.Y.Z-rc.N`): gate, build, sign, publish; the `release` environment has required reviewers and holds the two signing secrets (`docs/packaging.md` §5.10)
- [ ] The built executable passes the binary guard (`scripts/check-forbidden-apis.sh --binary <exe>`; the build job runs it)

## Windows hardware (human, interactive session — see `docs/anti-cheat.md` for the Vanguard operating rules)
- [ ] `cargo xtask verify` report attached; the row `capture_started` is real 3840x2160 (or native) capture
- [ ] Install from the NSIS artifact; first run; tray icon; hide-on-close
- [ ] In a disposable install, move one media tool aside with system FFmpeg available. Confirm recording is refused. Restore the bundled pair before continuing.
- [ ] Clip hotkey pressed by a person -> clip appears, plays, scrubs, trims, deletes
- [ ] Settings: folder picker, fps, mic toggle, start-with-system (check `HKCU\\...\\Run`, reboot)
- [ ] CSP: no console violations in the review window; thumbnails and video load
- [ ] Upgrade over an older build keeps clips, sessions, the index, settings and the Run key
- [ ] Install the older prerelease manually. Test an update to a newer signed stable build through *Settings → Updates* in a controlled rehearsal. The pinned latest URL excludes prerelease targets.
- [ ] Decline while armed and while recording. Verify recording continues. Accept, verify the session is playable and the watcher stops. Start a new recording during download and confirm installation waits for fresh consent.
- [ ] Record video only, game audio, and game plus microphone. Confirm the mix is audible in clips from both the buffer and full sessions. Check the original tracks and the exported file.
- [ ] Check NVENC, Quick Sync and AMF where available, including 4K60, resizing, device loss, post-roll, a quiet idle screen and A/V start skew within 150 ms. Preserve unavailable results as pending.
- [ ] Compare an idle GPU and a busy GPU with generated frames. Record power,
  frame rate and losses at both the handover and encoder. Verify the dashboard
  warns on real drops and skips surplus frames without a warning.
- [ ] On a disposable library, interrupt session capture, restart, recover, and run retention with foreign files and junctions present. Confirm unrelated files survive.
- [ ] Quit from the tray while recording: the last segment is finalised and the clip or session plays (the exit flush has not been checked on a real desktop)
- [ ] Log in with *Start with Windows* on: replayed starts in the tray, window hidden (`--background`), hotkey active
- [ ] `replayed-cli`: Ctrl+C in a real console finishes the clip in flight and exits 0 (`docs/runbooks/phase-1-verification.md`, manual step)
- [ ] Resize and close the captured window while recording: the buffer restarts at the new size, a closed window ends the recording with "The recording ended: ...", and a minimised one shows "No new frames for N s" (covered by tests with a fake capture only)
- [ ] Uninstall behaves as the installer text says
- [ ] 72 h soak: flat RSS, bounded `logs\\` directory, no console windows
- [ ] Validate game events only on an approved test setup. On the Vanguard host keep protected games closed during capture tests. Use physical input only and never mutate the League client.
- [ ] Anti-cheat run-alongside check recorded in docs/anti-cheat.md

## Recording and editing on Windows

Use disposable data, physical hotkeys and an approved test environment. Keep protected
games closed on the Vanguard host. Test the feeds with fixtures there. Live verification
requires a separate authorized setup.

- [ ] Arm the watcher with an older configuration. Verify default behavior, then set the
  four profiles and restart watching. Confirm Manual never creates a session file. Check
  that an unsupported game offers only Manual and Full session besides Use default.
- [ ] Test a menu, two consecutive matches, a missed end and process exit. Compare file
  boundaries, marker offsets and K/D/A with the source. Confirm unrelated games' events
  never appear in a profiled recording. Test a disabled feed and a busy GSI port.
- [ ] On the authorized setup, verify the Rocket League TCP feed, stats settings, owner
  lookup, goal replay suppression, interrupted connection and reconnect. Verify that a
  listener owned by another process is refused.
- [ ] With the player's consent, test a Retail v22 combat log in the selected Logs folder.
  Verify one boss kill and one failed encounter, the last highlight at match end,
  startup mid-attempt, interruption and log rotation. Confirm no game settings change,
  no character names enter markers and disconnecting stops the reader.
- [ ] Choose a short event inside another's long post-roll. Check both clip openings and
  chapters. Exercise a burst of simultaneous milestones and the missed-highlight notice.
- [ ] Use distinct sounds for the game, selected app and unrelated desktop source. Test
  app launch, exit and restart, a missing process, microphone removal and unsupported
  process loopback. With application isolation on, listen for desktop leakage in each
  original track, saved mix, session, recovered session, reel and export.
- [ ] In WebView2, scrub a long recording, build a reel and edit repeated cuts out of
  order. Verify chapter positions and inspect packets around the keyframe lead-in.
  Verify H.264 and HEVC with the shipped media binaries. Check Original, Compact MP4,
  Vertical and GIF. Confirm muted sources are absent and no hidden audio tracks remain.
- [ ] Exercise collections, move to Recently deleted, restart, restore, then permanently
  delete a disposable clip. Confirm favourites survive a cleanup preview and that other
  items in Recently deleted remain subject to normal cleanup.

- [ ] Use a disposable library for an MP4 import and a local backup. Cancel during
  decoding and copying. Quit while copying. Verify the source is unchanged, restore
  into an empty library and compare the files, markers, tags and Recently deleted.
  A modified copy must fail verification. Check that updates wait for transfers.
- [ ] Save a setting backup and inspect the JSON for just the portable fields.
  Preview without applying, then apply each group separately on a disposable
  profile. Check that hotkeys take effect after restart, a manual bitrate stays
  local and replacing profiles never turns on recording.
- [ ] Move a test clip, session and screenshot out of the library, then reconnect
  them in Storage. Verify markers, favourites, project references and playback.
  Check cancellation, an invalid file, a changed row and a new file appearing
  at the destination during transfer. Existing bytes must survive each case.
- [ ] On an approved system, verify the indicator and webcam windows on two displays
  at different scales. Deny camera permission and confirm capture continues. Check
  that camera access ends at Stop, including when hidden in the tray. Check what
  appears in monitor and window recordings separately. Verify a new session
  waits for the old camera window to close and starts without camera access.
- [ ] Verify all four shortcuts physically, including a conflict and a disabled
  shortcut. Test the separate watcher-on-launch switch with the tray available and
  unavailable. Confirm screen recording starts without microphone or game audio.
- [ ] Test automatic clips alongside Full match and Full session. Train visual cues
  on a finished recording, interrupt a review with a new recording and verify that
  it resumes without duplicate markers or reels. Compare results with actual play.
- [ ] Reopen a named project after restart. Check source protection, history,
  replacement of deleted media, inset audio exclusion, 0.5× and 2× playback, GIF
  colours and memory use, and chapter positions in a speed-adjusted export.

## Housekeeping
- [ ] CHANGELOG has a `## [X.Y.Z]` section, and the version agrees in all six places (`python3 -I scripts/check-release-version.py --tag vX.Y.Z`)
- [ ] docs match reality (README status, verification ledger)

## Rollback of a test library

1. Before testing, close the app and CLI, including the tray process. Preserve the full
   data directory, your `config.toml`, any custom media roots and the older installer.
   Start the candidate on a copy. The first open upgrades the database to schema 8.
   An existing populated v7 file gets a `replayed.db.v7.bak` snapshot. The application
   keeps the two newest database backups. This snapshot covers the index alone.
2. Before a rollback, quit both programs again. Preserve the upgraded database, its
   `-wal` and `-shm` files if present, the v2 configuration and all new media together
   in a separate location. Older builds cannot read schema 8 or config version 2.
3. Restore the complete pre-test copy in an isolated directory. If using the v7 snapshot,
   copy it as `replayed.db` alongside the saved v1 config and corresponding media.
   Never combine it with the newer SQLite side files. Check paths point to test media
   before starting the older app. Verify clip counts, favourites and playback.
   Newer recordings and organization changes are absent from this older index.
