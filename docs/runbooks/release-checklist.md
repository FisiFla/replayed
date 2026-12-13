# Release checklist

Tick every box on the release candidate; attach the filled copy to the GitHub Release.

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
- [ ] On a disposable library, interrupt session capture, restart, recover, and run retention with foreign files and junctions present. Confirm unrelated files survive.
- [ ] Quit from the tray while recording: the last segment is finalised and the clip or session plays (the exit flush has not been checked on a real desktop)
- [ ] Log in with *Start with Windows* on: replayed starts in the tray, window hidden (`--background`), hotkey active
- [ ] `replayed-cli`: Ctrl+C in a real console finishes the clip in flight and exits 0 (`docs/runbooks/phase-1-verification.md`, manual step)
- [ ] Resize and close the captured window while recording: the buffer restarts at the new size, a closed window ends the recording with "The recording ended: ...", and a minimised one shows "No new frames for N s" (covered by tests with a fake capture only)
- [ ] Uninstall behaves as the installer text says
- [ ] 72 h soak: flat RSS, bounded `logs\\` directory, no console windows
- [ ] Validate game events only on an approved test setup. On the Vanguard host keep protected games closed during capture tests. Use physical input only and never mutate the League client.
- [ ] Anti-cheat run-alongside check recorded in docs/anti-cheat.md

## Housekeeping
- [ ] CHANGELOG has a `## [X.Y.Z]` section, and the version agrees in all six places (`python3 -I scripts/check-release-version.py --tag vX.Y.Z`)
- [ ] docs match reality (README status, verification ledger)
