# Using replayed

replayed is a local replay buffer and clipping tool for Windows games. It keeps the last 30
seconds of your gameplay in memory, so pressing a hotkey writes a clip of what just happened —
including the seconds *before* you pressed it — and it can also cut a clip by itself when your
game reports an event.

Nothing is uploaded. There is no account, no telemetry and no cloud. The app is a tray
application: it sits in the notification area, records whether or not its window is open, and
takes a clip when you press one key.

This guide is for people using the application. For how it is built, read the
[top-level README](../README.md); for what has actually been verified on real hardware, read
[`docs/verification-status.md`](verification-status.md) — the two are not the same thing, and
this guide does not claim more than that file records.

> **Release status**
>
> On an earlier Windows build a tester recorded video, pressed **Ctrl+F8**, trimmed a
> clip and quit from the tray. The [current candidate](production-review.md) still needs
> the [Windows checks](runbooks/release-checklist.md). Automatic game events have only
> been exercised with simulated data. Test your setup before relying on it for a match.

---

## Requirements

| Requirement | What you need |
|---|---|
| **Operating system** | Windows 10 1903+ or Windows 11, 64-bit (x64). The capture path is Windows-only: there is no macOS or Linux screen-capture backend. |
| **Graphics** | A GPU with a hardware encoder: NVIDIA (NVENC), Intel (QuickSync) or AMD (AMF). |
| **Disk** | Room for your clips. The default caps are 50 GiB for clips and 200 GiB for sessions, **and clips and sessions older than 7 days are deleted** unless you favourite them; see [Clips are deleted after 7 days](#clips-are-deleted-after-7-days-by-default). |
| **WebView2** | Bundled in the installer — the install touches no network. |

**On the hardware encoder.** `encode.vendor = "auto"` probes the GPU and tries NVENC, then
QuickSync, then AMF, in that order. Each candidate must actually encode a frame before it is
accepted, because ffmpeg lists encoders it was *built* with, including ones whose vendor
runtime is not installed — that is a real failure mode, and it is why the probe encodes rather
than asks.

**On a machine with two GPUs** (an NVIDIA card and an Intel iGPU, say), the zero-copy path uses
an encoder on the GPU the captured display is on, and only there: a frame is never copied from
one GPU to the other. Asking for `vendor = "qsv"` while the game runs on the NVIDIA card therefore
records through ffmpeg's Quick Sync encoder on the ordinary path, or refuses to start with
`encode.zero_copy = true`, saying which GPU the capture is on. Intel's Quick Sync encoders also
cannot be created from a Windows service or an SSH login (session 0); the desktop app never runs
there, but `replayed-cli` started over SSH does.

**There is no software fallback, and there is no way for you to turn one on.** If no hardware
encoder works, the recording refuses to start and the message names every encoder it tried and
why each one failed. That is deliberate: a CPU encode would quietly cost you frames in-game.
A software (libx264) path does exist in the tree, but it is compiled only into test and
development builds, behind a Cargo feature a release build does not carry, and no
`config.toml` key reaches it.

---

## Installing

### Getting the installer

The Windows installer will be named `replayed_<version>_x64-setup.exe` on
[GitHub Releases](https://github.com/FisiFla/replayed/releases). No release has been tagged.
For a local test build, follow [the packaging instructions](packaging.md) §3.

### Checking the installer

Windows may show an unknown publisher warning because the installer lacks an Authenticode
signature. Obtain it from the project's release page and compare
`Get-FileHash -Algorithm SHA256 .\replayed_<version>_x64-setup.exe` with the published
checksum. The checksum checks file integrity. It cannot establish the publisher's identity.
If the hash differs or you cannot verify the source, stop. The in-app updater separately
checks a signature against a key built into the app.

### What the installer does

- Installs per-user into `%LOCALAPPDATA%\replayed`. **No administrator prompt, no UAC.**
- Creates a Start Menu shortcut and an entry in *Add/Remove Programs*.
- Carries its own `ffmpeg` and `ffprobe`, so you do not need to install ffmpeg yourself, and
  embeds the WebView2 runtime, so the install needs no network.
- Refuses to install while replayed is running.

### The settings file

`%LOCALAPPDATA%\replayed\config.toml`. The file is optional — with no file, the values in
`config.example.toml` are in force and the Settings panel says so. The panel writes that file
when you change something, and the tray's **Open config file** item reveals it in Explorer.

**Before upgrading a test installation**, close the desktop and CLI and back up your config,
library folder and recordings. This build reads older settings and writes schema version 2
on save. It upgrades the index to version 8. Older builds refuse these versions. See
[the rollback procedure](runbooks/release-checklist.md#rollback-of-a-test-library).

---

## What it records, and what it does not

**Your screen.** The captured display, through Windows Graphics Capture — the same API an
OBS-style recorder uses. By default that is the primary monitor; *Settings → Capture* can pick
another monitor by index, or record one window instead by naming its title. One display or one
window at a time, never both.

**Audio.** Open **Settings → Capture** and choose what the next recording may hear.

| Option | What to expect |
|---|---|
| Game only (default) | A watched game and its child processes. A missing game produces silence. Process loopback requires Windows build 20348 or later. If unavailable, Replayed refuses to start in this mode. |
| All desktop sound | All applications on the selected output, including calls and notifications. Use this explicitly when process capture is unavailable or you want the entire mix. |
| Video only | No game, application or microphone audio. Turn off the extra sources before applying. |

If a game or separate app track is nearly silent for ten seconds the recorder shows a
warning. It clears when sound returns. Check that the selected executable actually owns
the sound. A game launcher often has a different name from the game.

**Microphone.** Off by default. When enabled it has a separate track. A missing microphone
at startup stops recording from starting. Unplugging it during a session inserts silence
until it returns. If your microphone records your voice on one side, enable **Force mono**.
It averages both channels and sends the result to both ears. With only one live channel
the result is quieter. Game and application audio keep their stereo channels.

**Separate application audio.** In *Settings → Capture*, enter one executable name such
as `Discord.exe` and apply the change. The setting affects every recording until cleared.
It includes the selected app's child processes and may record other people's voices.
This mode requires audio on, `game_audio = "app"` and Windows process loopback. Missing
processes leave their track silent. Replayed refuses unsupported configurations and never
substitutes desktop audio while this option is enabled.

**Check what you share.** Sessions keep the original tracks in game, microphone, application
order, skipping disabled inputs. Multi-source clips also have a first track that mixes the
enabled sources for ordinary players. Muting playback leaves all the original tracks in
the file. To exclude a voice or an app from a copy, [export with its level at zero](#combining-clips-and-exporting-one).

**Game events.** While recording or watching, enabled integrations read local data. Full
match mode can use an event to start the recording. See the [game list](#the-games-that-are-supported).

### What it does not do

- **Live events need a supported feed.** For other titles, including Rainbow Six
  Siege and Valorant, save a full session and use [visual review](#watch-a-session-and-find-highlights).
  A visual match is an estimate based on saved video.
- There are no accounts, cloud uploads or social features. Backups and exports are local files.
- The camera appears in a separate window. There is no independent webcam video track.
- It does not fall back to a software encoder in a release build: if the hardware encoder
  cannot keep up, the app says so rather than silently switching to a slower path.
- It does not send anything anywhere on its own. Its running traffic is to your own machine: a
  read-only poll of `127.0.0.1:2999` for League, and a listener bound to `127.0.0.1` for Valve's
  Game State Integration. The listener requires a token. The optional Rocket League reader
  uses only `127.0.0.1:49123`. The one request to another machine is the **Check for updates** button
  ([Updating](#updating)), and it happens only when you press it.
- It does not send keystrokes or mouse input, and it never writes to a game client's API. The
  file it installs in a game's folder is the Game State Integration config. The desktop
  can also refresh an existing integration when recording starts.
- It does not read other processes' memory, inject anything, or hook anything.

### One thing worth knowing before you share a log

The game-event payload is stored **verbatim**: in-game player names, kill/death/assist totals
and, for League, the match scoreboard. That is a record of the match, not a clip of it. It
lives in the database and in the log file — see [Reporting a problem](#how-do-i-report-a-problem).

---

## Where the files are

Recordings and the library index use this per-user folder by default. Edit projects and
visual cues live separately in the desktop app’s local WebView2 profile. Resetting that
profile removes them. Back up your work as finished clips before resetting the app.

```
%LOCALAPPDATA%\replayed\
├── clips\                          the clip files
├── sessions\                       full-session recordings
├── scratch\                        the shared scratch folder (nothing is written here while buffering)
├── thumbnails\                     the thumbnail cache (safe to delete)
├── logs\replayed.log                the app's own log
├── logs\replayed.lock               the log's lock file (empty; do not delete while running)
├── recorder.lock                    held by whichever process is recording (empty)
├── replayed.db                      the SQLite index
├── config.toml                      your settings
├── gsi-token-cs2.txt                the CS2 integration token
├── gsi-token-dota2.txt              the Dota 2 integration token
└── gsi\cs2\gamestate_integration_replayed.cfg
    gsi\dota2\gamestate_integration_replayed.cfg
```

The clips directory can be moved: *Settings → Library → Clips directory*, or
`[storage] clips_dir` in `config.toml`. To change the sessions directory, edit
`[storage.sessions] sessions_dir` and restart the app. Changing a directory leaves old files
in place. Old sessions can remain listed. Restore their original directory setting and
restart before extracting clips from them or deleting them through replayed.

- **A move takes effect for the recorder when it restarts.** Changing the directory while a
  recording is running does not redirect that recording; the panel says so. Stop and start the
  recording to write into the new folder.
- **The window only reads a folder you picked in the folder picker** (or that the config file
  already named when replayed started). Once the window has stopped reading a folder, it cannot
  be pointed back at it until replayed restarts.
- **Automatic cleanup only deletes inside the clips and sessions folders.** If you move one,
  index rows that were written under the old folder are no longer cleaned up for you.
- **`recorder.lock`** is how the app and the CLI avoid recording into one data folder at the
  same time. The operating system drops the lock when the process ends, however it ends, so a
  crash does not leave it stuck. A second recorder that finds it held refuses to start and says
  so. Do not delete it to get around that message: find the other replayed first.
- **`scratch\`** is the shared scratch folder (`[buffer] scratch_dir` moves it). The replay
  buffer is held in memory and writes no segment files, so buffering puts nothing here. A full
  session writes its segments into a `session-<timestamp>` folder of its own under `sessions\`,
  not into `scratch\`. Automatic cleanup never deletes the scratch folder or what is in it, so
  it is safe to point it at a folder that holds other files, but nothing tidies it for you.

**Opening it from the application.** The **Storage** page has an *Open the data folder* button
next to the clips directory: it opens the folder that holds everything above in Explorer. There
is also:

- the **Health** page shows the log file's path, as text;
- a clip's page has a **Show in folder** button that reveals that clip in Explorer;
- the tray's **Open config file** reveals `config.toml` in Explorer — or opens the folder it
  belongs in, when there is no file yet.

---

## Your first minute

**The window tells you this itself on the first run.** An empty library shows a three-step
checklist — start recording, press the clip hotkey (the chord this process actually installed),
find the clip in the grid — so nothing here has to be remembered from a manual.

1. **Start the app.** It opens a window and puts an icon in the notification area. The window is
   a review pane; you open it when you want it.
2. **Press "Start recording"** — in the window's recorder bar at the top, or **Start recording**
   in the tray menu.
3. **Play.** The replay buffer keeps the last 30 seconds of footage in memory, so a clip is 30
   seconds before the trigger and 5 seconds after it — 35 seconds in total, by default.
   Buffering writes nothing to the disk.
4. **Press `Ctrl+F8`.** The clip is written to `clips\`, indexed, and appears in the Library.
5. **Close the window whenever you like.** Closing it hides it; it does not quit and it does not
   end the recording. Quit from the tray menu.

### Record the screen or show an overlay

For a single recording outside the game watcher, select **Record screen** while idle.
Confirm the monitor or window shown in the menu. **Record video only** saves a silent
session. **Include all desktop sound this time** adds the selected output for this run.
The microphone, separate app track and automatic game events stay off. **Stop recording**
finishes the video in **Sessions**. This leaves your normal recording settings untouched.

**Overlay** can show a compact status indicator, a dashboard, a camera or a camera
with status. Choose a display and corner. **Dashboard** has portrait and landscape
layouts for a second display. It shows live recording health, recent markers, indexed
clip storage against your cap and the number of enabled or failed game event sources.
A running event source can still be waiting for game data. By default clicks pass
through. Turn on **Enable clip and bookmark buttons** to save clips or drop markers
on the current recording. The interactive dashboard can take focus when clicked.

For a camera, start a recording, pick a size and choose **Show overlay**. Select the
camera in the overlay and click **Turn on camera**. Accept the system permission if
prompted. If additional devices appear after permission, select one and click again.
Replayed asks only for video. The overlay becomes click-through.
Use **Overlay → Hide overlay** to close it. A camera overlay closes when that recording ends.
A new recording needs fresh consent. Replayed waits up to 1.5 seconds for Windows to
confirm that the old camera window closed. If the next recording is blocked, close
the overlay and retry. Restart Replayed if the window stays open.

The overlay is a desktop window. Display capture can include it if it is visible on the
recorded monitor. A game-window recording excludes it. An exclusive full-screen game
may hide it. Make a short private test first.

**Settings → Notifications** controls two kinds of Windows alerts. Clip alerts show
the file name and start enabled. Captured game events are opt-in. They group recent
events by name and leave out player identities. Monitor recordings can include both.
Choose **Apply notifications** to change them without restarting the recorder.

### Clips are deleted after 7 days by default

**Out of the box, a clip that is not a favourite is deleted when it is more than 7 days old.**
The same goes for full-session recordings. Two rules apply, and each clips-or-sessions library
has its own numbers:

| Rule | Clips | Sessions |
|---|---|---|
| Older than | `[storage] max_age_days = 7` | `[storage.sessions] max_age_days = 7` |
| Total size over | `max_total_bytes` = 50 GiB | `max_total_bytes` = 200 GiB |

**Favourite a clip to keep it.** A favourite is exempt from both rules (it still counts toward the
total). A session that is still recording is never deleted. Clips and sessions are cleaned
independently, so a large session library cannot push your clips out. Raise or lower the numbers
in `config.toml`; a zero is refused rather than read as "keep nothing". Cleanup only ever
deletes inside the clips and sessions folders: a session is only deleted if it lives under the
sessions folder (`[storage.sessions] sessions_dir`, which when empty means
`%LOCALAPPDATA%\replayed\sessions`).

### Collections and Recently deleted

Use the checkboxes on library cards to select clips or screenshots. Type a collection
name or choose an existing one, then press **Add**. An item can belong to several collections.
Select a collection in the library view menu to see its items. To remove a membership,
select its items and name, then **Remove from collection**. Empty collections disappear.
Names are case-sensitive, up to 64 characters. Select up to 500 items for a batch change.

**Move to Recently deleted** hides an item from the main library. **Restore** returns it
with its tags, favourite, collection memberships and event links. The file stays in place
and counts toward storage. **Normal cleanup still applies**, so there is no guaranteed
recovery period. Favourites keep their protection. Permanent deletion requires confirmation
inside Recently deleted. Session deletion and automatic storage cleanup bypass this view.

### When the captured window changes size or goes away

- **The window is resized, or the display changes mode.** What happens depends on the kind of
  recording:
  - *Replay buffer:* a new buffer is started at the new size, and the footage it held before
    is gone, so the pre-roll starts again from nothing. A clip that was already waiting for its
    post-roll is cut first. The output follows the new size unless `encode.output_size` pins one.
  - *Full session:* the output size is held at what the recording started with, and the new
    picture is scaled to it. If the aspect ratio changed, the picture is stretched. That looks
    wrong, but the file plays.
  - *Zero-copy sessions, and a replay buffer that also saves its session:* these cannot follow
    a size change, so the recording ends cleanly with a message that says why, and the session
    is kept as far as it went.
- **The captured window is closed (or the game exits).** The recording ends cleanly and what was
  recorded is kept. It is not treated as a failure. The window shows *"The recording ended: …"*
  with the reason.
- **No new frames for a while.** A minimised window, or one whose picture is not changing, gives
  the recorder nothing to encode. After 5 seconds the window shows *"No new frames for N s"* and
  clears it when frames resume.
- **The graphics device is lost for good** (a driver reset the app could not recover from) is a
  failure, not a clean end, and the message names the reason.

These resize and close paths are covered by tests with a fake capture; none has been watched on a
real Windows game yet.

### Import, back up and restore

- **Library → Import MP4** copies one local video into your library. The original stays
  where it is. The copy has the `imported` tag and is subject to normal cleanup. It
  retains encoded media packets and discards container tags, chapters and subtitle
  tracks. Spoken or visible private information remains in the video.
- Supported imports are progressive H.264 (8-bit 4:2:0, square pixels, no rotation),
  up to 4K, 240 fps, two hours and 4 GiB. Use silence or one mono/stereo AAC-LC track at
  44.1 or 48 kHz. A full decode checks for unreadable media. Large files can hit the
  five-minute processing limit. **Cancel import** stops the check. If a render
  or import fails and Replayed cannot confirm ownership of a partial file,
  it keeps the working folder for review. Check the log and the folder contents
  before removing anything.
- **If you moved or renamed a recording**, stop recording or watching and open
  **Storage → Locate missing files…** before you remove its library entry. Select
  the missing clip, screenshot or finished session and click **Choose original…**.
  Pick the MP4 or PNG, even if you changed its name. Replayed copies it into its
  original library location without overwriting an existing file. Markers, favourites
  and project references stay attached. **Cancel transfer** stops a copy in progress.
  Check the result in the library before discarding your separate copy.
- Replayed checks the type, file size and any known video duration. A matching file
  could still contain a different recording. The checksum verifies the transfer.
  Older entries have no original checksum to compare against. Turn on the original
  drive and restore the folder setting first if the item is missing from the picker.
  Recently deleted items, working files and ambiguous paths are ineligible.
- To make a backup, stop recording or watching, finish any import, then open
  **Storage → Back up or restore recordings → Create backup**. Choose a local folder
  outside your library. Keep the entire new `replayed-backup-…` folder together.
- A backup includes MP4 clips, PNG screenshots, closed session history and videos,
  markers, tags, collections, favourites and Recently deleted items. **It can include
  private audio, footage and player names.** It is unencrypted. Store it privately.
  Settings, credentials, thumbnails, edit projects, visual cues and separate export
  copies are excluded. Pending cleanup, missing files or unsupported media can prevent
  a complete backup. A backup can only read the currently configured recording folders.
  Check for older clips left in a previous folder before you change locations.
- **Restore from folder** requires an empty library. Select the backup folder itself.
  Only use backups you trust. Checksums detect damaged copies, but anyone with write
  access could change both the files and the checksums. Replayed uses the current
  recording folders and cleanup limits. Existing files are never overwritten.
  Cancel an in-progress copy with **Cancel transfer**.

### Back up recording settings

Use **Settings → Settings backup → Back up settings…** and choose a local folder
outside the library. Replayed creates a new `replayed-setup-….json` file from
your saved settings. Keep it private. It includes game names, executable names,
clip rules, the four hotkeys, frame rate, output size and the selected quality
preset. It leaves out custom bitrates, paths, devices, account details, tokens,
audio choices, notifications and startup or recording switches.

To restore, select **Review backup…** and check the game list and event timings.
Select **Video**, **Hotkeys** or **Replace game profiles** and choose
**Apply selected** while idle. The game list replaces the existing list in full.
Turn off automatic recording and watching on launch before replacing it.
Set up game integrations and audio devices on the new machine separately.
Restart Replayed to use changed shortcuts. A custom bitrate in the source
backup leaves the destination bitrate unchanged.

### Watch a session and find highlights

Open a finished recording in **Sessions**. Under **Extract a range**, choose **Watch
session**. The player starts muted. Click a marker or scrub to a moment, then choose
**Set start here** and **Set end here**. **Extract clip** creates a new library item.
The original session is unchanged.

**Session activity** summarizes markers and busy periods. Select a period to jump to it.
K/D/A depends on the events available. For Dota 2 you can load a local OpenDota match
JSON file to see recorded player activity. Replayed does not count your keyboard or mouse
input. Activity from a file describes that match, independently of your recording.

To find a recurring on-screen indicator even in games without a feed, use **Find visual highlights**.

1. Pause on a frame showing the indicator. Drag around its fixed text or symbol and
   select an event type. Avoid player names and changing numbers. Press **Save cue**.
2. **Scan session** checks four frames per second. Review the confidence scores, preview
   matches and add only the markers you want. Short flashes and layout changes can
   produce misses. Similar text can produce false matches.
3. **Add marker here** creates a manual annotation. **Remove** is available for your
   manual and visual annotations. Original game and clip markers stay intact.
4. Optionally enable automatic visual markers for future recordings of this named game.
   You can also save a reel using ten seconds before and five seconds after matching
   event types. The reel can include existing markers of those types. Scanning runs on
   saved footage while idle. If recording resumes, the interrupted scan waits its turn.

Replayed keeps up to eight small grayscale cue samples per game in the local webview
profile. Remove cues you no longer want. A buffer-only session has no source video to scan.

### Combining clips, and exporting one

- Choose two or more videos in the Library and press **Combine** for a straight join.
- Choose one or more videos and press **Edit sequence** to set in and out times in seconds.
  Preview, split at the playhead, duplicate, reorder or remove cuts. Use **Library clip →
  Add clip** to bring in another source. **Undo**, **Redo** and **Action history** cover
  up to 50 edits. Making a fresh edit after undo clears the future steps.
- **Cut volume** controls the current cut and **Project volume** applies to all of them.
  They multiply. For example, 50% on a cut and 80% on the project plays that cut at 40%.
  Use **Mute** to silence a cut or the whole project. **Reset** returns that control to 100%.
- Choose **Projects**, enter a name and save. This marks every source as a favourite.
  Reopen from **Library → Projects**. Removing a project leaves those favourites in place.
  Manual deletion of a source can still break the project. Projects live in the local
  webview profile. Choose the output before saving if you want to keep those settings.
- **Output → Copy video** keeps the original video and audio tracks. At 100% volume
  it copies the audio too. Changing levels re-encodes each audio track. Choose **Save
  as new clip** to add the result to your library.
- For different clip sizes, frame rates or audio layouts, choose **Landscape** (1920×1080),
  **Portrait** (1080×1920) or **Square** (1080×1080) under **Output**. On each cut,
  **Fit inside** shows the entire picture with black bars where needed. **Fill and crop**
  keeps the centre. **Render MP4** writes a new 30 fps H.264 clip to your library. It uses
  the default audio mix and adds silence under silent cuts. A project with no audio stays
  video only. Use **Cancel render** to keep editing. Leave space on the clips drive
  for the output and temporary files. Each cut needs an intermediate video with
  uncompressed audio until the final MP4 is ready.
- In **Sessions**, open a finished recording to see the timeline, match durations, marker
  counts, and any result and scoreboard supplied by the game. Your K/D/A appears when
  exactly one local player has complete figures. Marker counts cover the captured
  portion only. A buffer-only session has no source video to extract from.
- Under **Highlight reel**, choose the session or one match, the marker types and the
  seconds to include on each side (0–60 each, at least one side positive). Replayed
  combines overlapping ranges, shows an estimate, and saves the result as a new clip
  when you press **Create highlight reel**.

Sequences and reels are limited to 64 cuts and 30 minutes. A rendered project rounds
cuts to whole frames. For lossless joins use compatible video and audio layouts. A lossless cut can start at
the preceding keyframe and timing can change by a packet or a frame. A player may hide
lead-in that is still in the file. **Do not rely on a lossless cut to redact private footage.**

**Export** creates a copy of the full clip next to its source, outside the library and
its storage limits. Save a trim or sequence first to export just that part.

| Format | Output |
|---|---|
| Original resolution | MP4 with stream-copied video when no effects are applied |
| Compact MP4 | H.264 video fitted inside 1280×720 |
| Vertical 9:16 | H.264 at 1080×1920 with adjustable framing |
| GIF | 480 px wide, 15 fps, silent |

Use the muted preview to check zoom (100–300%), framing, speed (0.5×–2×), colour
and fades of up to two seconds. A second library video can play as a muted picture
in a corner at 10–45% width. It disappears when it ends. Applying video effects
re-encodes the export, including at the original resolution. Speed changes adjust
the running time, audio tempo and MP4 chapter positions. Keep the original for future edits.

For MP4 choose the default audio, silence, or **Adjust levels**. Set each identified
source from 0 to 100%. The export carries one audio track at most. A zero level excludes
that source and muting every source removes audio. If the clip has just one track, only
its overall level can change. If Replayed cannot identify multiple tracks, individual
mixing is unavailable. The library original keeps all its tracks.

### The hotkey

**Settings → Hotkeys** lists four actions. The default **Save clip** shortcut is
`Ctrl+F8`. Type the new shortcuts, choose **Apply hotkeys** and restart Replayed.
Clear any of the three optional fields to turn that action off. The app validates
the whole set together so you can swap two shortcuts in one edit.

A chord is Ctrl, Alt and Shift in any combination plus one key: `F1` to `F24`, one letter or one
digit. **A letter or a digit must carry Ctrl or Alt.** The chord is claimed system-wide, so a
bare `K` would stop you typing K in every other program, and `Shift+K` still types a capital K.
Both are refused with that explanation. A function key is fine on its own or with Shift.
Holding the chord down counts as one press, and two presses within 300 ms count as one, so a
held or bouncing key does not save a burst of clips.

Two things the panel is honest about:

- **A saved chord takes effect when replayed restarts.** `RegisterHotKey` is system-wide and the
  chord is registered once, at startup, and owned until the process exits; the panel says which
  chord is in force now beside the one you typed.
- **It checks the chord is free before writing it.** Another application — or another replayed,
  because the CLI and the app cannot both hold one chord — may already own it, and that is
  refused with a message rather than saved into a file that could not install it. The check is
  "free right now": anything can take the chord afterwards, which is why the startup's own
  registration failure is still reported.

The recorder bar always shows the chord in force and whether it is really installed.

### The command-line recorder

`replayed-cli` is the headless recorder: a console program with no window, tray or settings
page, and it is never started with Windows. It reads the same `config.toml` and refuses to start
on a bad one. It holds `recorder.lock` while it records, so it will not start while the app is
recording and the app will not record while it runs.

**Quit it with Ctrl+C in its console.** One press stops the recorder: a clip that is already
being written is finished and indexed, a session recording is joined into its `session-<timestamp>.mp4`,
and the program exits with status 0. A second Ctrl+C ends it at once without waiting. Closing
the console window does the same as the first press, but Windows allows only a few seconds
(4.5 s here), so a long session may not finish. This has not been run in a real console yet: it
is covered by unit tests and listed as a manual step in
[`docs/runbooks/phase-1-verification.md`](runbooks/phase-1-verification.md).

### Screenshots

**The Screenshot button** in the recorder bar (and the optional `[hotkeys] screenshot` chord)
saves one frame of the configured capture target as a lossless PNG in the library. It works while
nothing is recording — that is most of the time it is useful — and it needs no game running.

A screenshot is a real library entry: tag it, favourite it (which protects it from the storage
policy), delete it. Its card shows the picture with a `PNG` chip, and its page has no player, no
trim and no export, because there is nothing to play or cut. It cannot be combined.

### The optional chords

The three optional actions are off by default. You can also set them in `config.toml`.

```toml
[hotkeys]
clip = "Ctrl+F8"
toggle_recording = "Ctrl+F9"   # start / stop the recording
bookmark = "Ctrl+F10"          # a marker on the session timeline, no clip
screenshot = "Ctrl+F7"         # one frame of the display → a PNG in the library
```

### Starting with Windows

**Settings → Startup → Start with Windows** gives replayed an entry under
`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, so the tray icon and the hotkey are there
after a reboot. It is **off by default**, and the equivalent key is
`[app] start_with_system = true` in `config.toml`.

The entry starts replayed with `--background`: a launch by the login leaves the window hidden
and only the tray icon and the hotkey are there, so a 1280×880 window does not appear on top of
whatever you log in to. Starting replayed by hand, or from the Start Menu, shows the window as
usual. (The window may flash briefly on a background launch; that has not been checked on a
real desktop.)

The file is still the switch: applying the checkbox asks Windows for the entry immediately and
says what happened, and the next launch re-syncs the registry from the file either way. The entry
is per-user (no elevation) and only this application's value is touched, so a Run entry you added
by hand survives. Applying on a non-Windows build saves the setting and registers nothing, and
the notice says so.

To arm the game watcher on each launch, enable both **Record watched games automatically**
and **Watch for games when replayed opens** under **Settings → Automatic recording**.
This is separate from **Start with Windows**. A game already running at launch can
trigger recording with your saved audio settings. **Stop watching** disarms it for
this run. Turning off automatic recording in Settings clears the launch choice.

### Where the settings live

Two places, and they are not the same thing:

- the **Settings page** in the window — *Library*, *Startup*, *Hotkeys*, *Capture*, *Encoder*,
  *Automatic recording*, *Game integrations*, *Notifications* and *Updates*. It edits the clips directory, the
  start-with-Windows entry, the four hotkeys, frame rate, resolution, quality preset, monitor and
  window to capture, microphone and application audio, output device, session and watcher
  switches, watched games, capture modes and per-event highlight windows.
- **`config.toml`** also controls the GSI port and global event rules.

Both the desktop app and CLI honor `[audio] enabled = false` for video-only recording.
Leave `[mic] enabled = false` and `[capture] application_audio = ""` in this mode. Enabling the microphone without game audio
prevents recording from starting. The desktop app always keeps a replay buffer.
Set `[recorder] save_session = true` to save a continuous session alongside it.
Only the CLI uses `[recorder] mode` and accepts `--mode session`. Use buffer mode with
automatic per-game profiles so the selected profile controls session saving.

**Zero is refused where it would do damage.** A zero for `segment_time`, `post_seconds`, `fps`,
`[storage] max_total_bytes` or `max_age_days` (clips or sessions), a `ram_cap_bytes` below 8 MiB,
or a `gsi_port` below 1024 other than 0 is refused, with the key named, instead of being
clamped or guessed at. A zero storage cap would otherwise delete every clip that is not a
favourite. In the GSI settings, `gsi_port = 0` turns the listener off; **leaving the key out does
not**, because an omitted `gsi_port` means the default, 45671, with the listener on.

**The frame rate is yours to pick, and the panel tells you what the display can show.** The
encoder section names the display being recorded and the rate that display runs at — *"Recording
display 0 — 3840×2160 at 120 Hz"* — and offers that rate in the list next to your saved one. It
**does not choose it for you**: your saved rate stands until you change it. If you pick a rate
above the display's own, the panel says what that costs (*"a rate above 60 fps records frames it
never shows"*), because the frames are real and the display simply never shows them. A rate your
operating system does not really report is shown as *not reported* rather than guessed at.

If **dropped frames** keeps rising, lower the frame rate or output resolution.
For example, try 4K30 or 1080p60 if a game is already using most of your GPU.
The counter includes frames lost while waiting for a free GPU surface or a place
in the encoder queue. Brief freezes can result. **Skipped frames** are normal
when the game supplies more frames than the recording needs. The initial speed
test cannot predict every load change during play.

**The quality preset is a target, not a cap: expect about 1.8–2× the bitrate it names.** Two
paired runs on the test machine, both asked for 20 Mbit/s, wrote 39.6 Mbit/s with H.264 (1.98×)
and 35.7 Mbit/s with HEVC (1.79×), and the measurement is in the ledger (§18). The encoder's own
rate-control interface was set to the target afterwards and the file did not move (§19), so this
is the hardware encoder aiming near a number rather than holding it. Budget disk from the
overshoot: the preset says "Balanced (20 Mbit/s)" but a 4K/60 recording is closer to 40 Mbit/s,
which is about 18 GB an hour rather than 9.

---

## The games that are supported

Automatic recording uses a watch list. Event detection needs a supported local feed.
The integrations below have been tested with fixtures. Live games remain unverified.

| Game | Detection | Match signal and selectable events |
|---|---|---|
| Counter-Strike 2 | `cs2.exe` | Valve GSI. Kills, deaths, assists, headshots, round wins and losses, round MVP, bomb planted or defused and game end. Round changes are markers. |
| Dota 2 | `dota2.exe` | Valve GSI. Kills, deaths, assists, reaching a three-kill streak, level changes upwards and game end. |
| League of Legends | Live Client Data API | Personal combat events, objectives, milestones and game end. |
| Rocket League | `RocketLeague.exe` | Optional Stats API. Goals, assists, saves, demolitions, crossbar hits and game end. Events cover both teams. |
| World of Warcraft Retail | `Wow.exe` | Local combat log. Boss defeated and encounter failed. One boss attempt counts as a match. |
| Other games, including Valorant, Rainbow Six Siege and Overwatch 2 | Watched executable | Manual clips and full sessions. |

### What each integration actually reports

League distinguishes first blood, aces, double through pentakills, other multi-kills,
dragons, barons, heralds, void grubs, first turret, other turrets and inhibitors. Some
markers describe the match as a whole. A missing player identity suppresses personal
events. The first snapshot establishes a baseline so joining mid-match does not create
clips for earlier plays. Only events the local client actually reports are available.
In CS2, a missing team or spectator information can prevent a personal round result.
A Dota streak marker fires when the reported streak crosses three. It can fire again
after the streak resets. In Rocket League a save or assist can belong to any player.

**League is read-only, and that is the point.** The app issues a `GET` to
`https://127.0.0.1:2999/liveclientdata/allgamedata` — the game's own local API — and reads the
answer. To decide whether a match is running at all it also reads
`/liveclientdata/gamestats`, and only a reply that describes a game counts. It never writes to the League client (the LCU), never POSTs or PUTs, and never opens
the game process. The project's [anti-cheat policy](anti-cheat.md) says the same thing and
names the rules it holds itself to. If you run a kernel-level anti-cheat, read that file
before you run the app.

### Recording World of Warcraft encounters

1. While the recorder is idle, open **Settings → Game integrations → World of Warcraft Retail**.
   Use **Choose Logs folder** and select the local `_retail_\Logs` folder. This choice
   is also available as `warcraft_logs` in the `[events]` section of `config.toml`.
2. Under **Automatic recording**, add **World of Warcraft**. Choose **Highlights** for
   clips, **Full match** for a video of each attempt or **Full session** to keep the
   time between attempts. For either full recording mode, enable **Save automatic clips**
   to save separate clips of victories, failures or both. Save the list and start watching.
3. Enable combat logging in the game before the attempt. The in-game `/combatlog`
   command toggles it. Check the message in the game and the reader status in **Health**.
   Replayed leaves the game's logging settings alone.

The Windows reader follows new Retail v22 records while `Wow.exe` is present. It looks
for the newest `WoWCombatLog.txt` or `WoWCombatLog-MMDDYY_HHMMSS.txt`. It ignores old
attempts and saves no character names or log lines. Start watching before the pull.
If the file rotates, logging stalls for a minute, or the end is missing or invalid,
the open recording can close without a result. The reader also limits an attempt
to one hour. Replayed cannot recover footage from before the start signal. Full match
can shorten the last clip because recording ends at the encounter result.

To stop reading logs, switch to **Manual clips** or **Use default** and choose
**Disconnect logs** while idle. Full session with no automatic clips also works
without a selected folder. Classic and other log formats have no encounter support.

### Installing the CS2 / Dota 2 integration

**Start a recording first.** The integration file names the port the listener is bound to and
the token the listener accepts, and those only exist while a recording is running — so the
*Install* button refuses, with the reason, when nothing is listening.

Then: *Settings → Game integrations → Install*. The app looks for Counter-Strike 2 and Dota 2
in your Steam libraries and writes one file — `gamestate_integration_replayed.cfg` — into that
game's own `cfg` folder, refusing any destination outside the game's install. Nothing else in
the game folder is touched. **Restart the game afterwards.**

If the port changes between runs, the app rewrites the file it installed with the new one and
says so in the log, so a stale port does not silently stop the events. The same refresh happens
when a recording starts and the file is found in a Steam library, so a token that was regenerated
reaches the game's copy without pressing *Install* again.

**Upgrading from an earlier build:** a build that kept one shared `gsi-token.txt` is not read by
this one. Every game now has its own token (`gsi-token-cs2.txt`, `gsi-token-dota2.txt`), and the
installed `gamestate_integration_replayed.cfg` still carries the old one, so its events are
refused until the file is replaced. The desktop app replaces a file it finds in your Steam
libraries when a recording starts; for the CLI, or for a game that is outside a library it
detected, press *Install* or copy the file from `gsi\<game>\` by hand. Then restart the game.
This path has not been run on Windows against a real game.

If the game is not found in your Steam libraries, the same file is also written into
`%LOCALAPPDATA%\replayed\gsi\<game>\` when a recording starts, so you can copy it in by hand.

Each game has its own token and its own path, so a token lifted from one game's installed file
cannot forge the other game's events.

### Enabling Rocket League events

The [Rocket League Stats API](https://www.rocketleague.com/developer/stats-api) is off by
default. Its socket can accept commands from other software. Enable it only if you are
comfortable exposing that interface and keep external access blocked. Replayed never sends
commands or edits game files.

With the game closed, use `TAGame\Config\TAStatsAPI.ini` under the game installation
(or `DefaultStatsAPI.ini` if absent). In the existing `[TAGame.MatchStatsExporter_TA]`
section set `PacketSendRate=1`, `Port=49123` and `WebPort=0`. Add `RocketLeague.exe`
by process name in Replayed. Choose Highlights, Full match or Full session. Apply,
enable automatic recording and start watching before launching the game.

**Health** shows the connection state. Replayed reads only the fixed local TCP port
after checking the connection owner against the named game process. It saves match-wide
event types without player names or match IDs. A lost feed can interrupt a Full match
recording. Reconnecting can start a new one. To disable the game API, restore your
previous settings with the game closed.

### Adding a game to the watch list

**Settings → Automatic recording → Watched games.** Type the executable name
(`RainbowSix.exe`) or select **Browse for game…**. The picker uses only the file name.
It does not launch the game. Add an optional name for the tray, press **Add game** and
then **Apply automatic recording** to write the list to `config.toml`. Use the trash icon beside a game to remove it. The list cannot be emptied: with
no entries the six default titles are watched, so the panel refuses to write an empty list
rather than bring them back without saying so.

The same list by hand, for a config file you are editing yourself:

```toml
[[games.watch]]
name = "Dota 2"
exe = "dota2.exe"
signal = "process"            # or "live_client_api"
```

`exe` is compared to the process's image name exactly, case-insensitively — never by
substring, so `notcs2.exe` and `cs2.exe.bak` do not match `cs2.exe`. `signal` is `process` for
every title except League, which Riot publishes a local game-state API for. Two entries with the
same executable are one game, and both the panel and a start refuse the list.

Use the game executable itself. The **+** buttons add missing watch entries for the
five supported event feeds. They do not install integrations or change game settings.
A custom title without an integration supports manual
clips and automatic full-session recording.

The default list is six titles: League of Legends, Counter-Strike 2, Dota 2, Rainbow Six
Siege, Valorant and Overwatch 2 — always the *game* process, never the launcher, so a launcher
left open in the background does not start a recording.

### Automatic recording is off by default

`games.auto_record = false` is the shipped default, and it is the whole safety posture of the
feature: with it off, no watcher thread exists at all and nothing is watched on your behalf.
Turn it on in *Settings → Automatic recording*, or with `games.auto_record = true` in
`config.toml`.

Press **Start recording** to arm the watcher now. To arm it on future launches,
[enable the separate launch switch](#starting-with-windows). Changes to the
watch list take effect the next time you start watching. Detection needs two consecutive
polls, and encoder startup takes time. The opening seconds of a match can be missing.
One recording runs at a time.

| Capture mode | What you keep |
|---|---|
| Use default | Existing global event settings and the *Also save the full session* switch. Rocket League and Warcraft events stay off. |
| Manual clips | A rolling buffer for the hotkey and Save clip. No automatic clips, game markers or full-session file. |
| Highlights | A rolling buffer with a clip for each selected event or short burst. Other events remain as timeline markers. |
| Full match | A separate video per detected match, plus markers and hotkey clips. Requires presence and the corresponding event feed. |
| Full session | Video from detection until exit, including menus when using process detection. Available events become markers. Hotkey clips are available throughout. |

Explicit modes override the default session switch for that game. The League Live Client
signal is available during a game, so Full session with this signal also excludes the lobby.
Use the Live Client signal and enable event polling for League Full match. Install the GSI file
for each Valve title. A match with a missing start signal may never start recording.

In **Full session** and **Full match**, turn on **Save automatic clips** to keep
selected highlights alongside the video. This option starts off. Full match closes
at game end, so its game-end event is a marker only. Full session can continue
when an integration stops sending events as long as detection stays active.

For **Highlights**, choose at least one event. Set 1–120 whole seconds before each event and
0–60 after. A zero-second tail still includes the whole video segment containing the
event. A short burst uses the longest requested lead and tail. The recorder sizes its
buffer for that profile. Memory limits and a recording ending early can shorten the clip.
The app can have eight automatic clips in progress at once. If it reaches that limit, it
keeps the next event as a marker and shows a missed-highlight warning. Shorter post-rolls
reduce the number of pending clips.

---

## Troubleshooting

### The hotkey does nothing

The app tells you when this happens rather than letting you guess:

- the recorder bar shows **"Clip hotkey is not active"**;
- the tray icon goes to its **attention** state, and the tooltip says the chord is not
  installed and that the tray menu still records and saves clips;
- the engine-counters popover in the recorder bar gives the reason in full;
- the log has it too.

The reason is almost always that the chord is already held by something else. `RegisterHotKey`
is system-wide, so another application — **or another replayed**, because the CLI and the
desktop app cannot both hold one chord — can own `Ctrl+F8`. The message says so by name.

To fix it: close the other application, or set a different chord under `[hotkeys] clip` in
`config.toml` and restart replayed.

A chord that breaks the rules is refused rather than half-installed: a **letter or digit needs Ctrl
or Alt** (`K` and `Shift+K` are refused), while `F8` or `Shift+F8` are fine. The desktop app then
reports that no hotkey was installed, and `replayed-cli` will not start; the message names the
chord.

### Recording will not start: "another replayed process is already recording"

Only one recorder may use a data folder at a time, and `recorder.lock` is how that is enforced:
the desktop app and `replayed-cli` each take it while they record. The message means exactly
that, so look for the other replayed (the tray icon, or a console window running the CLI) and
stop it. The lock is released by the operating system when its holder exits, however it exits,
so there is no need to delete the file, and deleting it is not a way round the message.

You can still clip without the hotkey: the window's **Save clip** button and the tray's
**Save clip now** item do the same thing. Both need a recording running.

### My game is not detected

**Automatic recording is off by default**, so unless you turned it on nothing is watching for
any game at all. That is the first thing to check.

If it is on and the game is still not detected:

- the title must be on the watch list (the six defaults, or your own `[[games.watch]]` entry);
- the match must be the *game* process, not the launcher — `cs2.exe`, not `steam.exe`;
- for League, the Live Client API only answers **during a match**, so a game in the lobby or
  in champion select is not a match;
- a change needs two polls, so a start is noticed a few seconds late — the replay buffer's
  30-second pre-roll covers that gap;
- process detection includes menus. For Full match, check that the corresponding
  local integration is enabled and sending events. With no match start, the watcher waits.

The recorder bar says which of these you are in: *Automatic recording is off*, *Watching for a
game*, or *<game> detected — recording*.

### There are no clips, or the clip is not in the library

The library is a SQLite index (`replayed.db`); the clips are the files in the clips directory.
The window lists the rows whose file is still there.

**If a clip's index write failed, the file is on disk but has no row**, so it does not appear
in the library and the storage policy cannot manage it. The log says exactly that:

> could not index the clip that was just written (…): … The file is kept — it is on disk and it
> is what was asked for — but it will not appear in the clip list, and the storage policy cannot
> manage it.

If a clip is missing from the library, look for that line in the log and then look in the
clips directory. The Storage page counts those files as bytes the index does not name.

Other reasons a clip is not there:

- **The storage policy deleted it.** Clips that are not favourites are deleted when they are
  older than `storage.max_age_days` (**7 days by default**; see
  [above](#clips-are-deleted-after-7-days-by-default)) or when the clips directory goes over
  `storage.max_total_bytes` (50 GiB by default). Favourites are exempt from both.
- **The clip was never written**, because the recording had not been running.
- **The clip is shorter than you expected.** The pre-roll is clamped to what the buffer
  actually held, so a clip taken in the first seconds of a recording is short. The log says
  so: "only Nms of pre-roll was buffered for a 30000ms request".
- **The file is gone but the row remains.** The library skips missing files.
  Use **Storage → Locate missing files…** to reconnect a moved original. Removing
  the entry prevents recovery of its metadata through this tool.

### The app does not start

A **malformed `config.toml` does not stop the desktop app**. It starts *degraded*: the values
in `config.example.toml` are in force and the window opens. The warning appears on the
**Storage** page (the startup warnings are shown there) and in the log.

**But a recording will not start** while the file is malformed: the capture sections are read
when a recording starts, and a file that cannot be read fails that command, with the reason:

> the config file's [buffer], [encode] and [storage] sections could not be read, so a recording
> cannot be started: …

So the symptom is "the app opens, but Start recording fails and names the key". Fix the file —
or delete it, and the example's values are used again.

The reason the app does not simply refuse to open is that the settings panel is where a broken
file gets repaired, and a panel that refuses to open cannot repair anything.

If the file cannot be read **at all**, the hotkey is not installed either. The app says so —
"the config file could not be read, so no hotkey is installed and the start-with-Windows
setting was not applied" — and the recorder bar shows "Clip hotkey is not active".

The headless CLI is the opposite: it refuses to start on a bad config file, because it has no
window to say why in.

Two things that *do* end the process:

- **The index cannot be opened** (`replayed.db`). There is nothing to show and nothing to
  repair it from, so the app exits. The reason is in the log.
- **A second launch.** The app is single-instance: launching it again hands over to the running
  one rather than fighting it for the hotkey.

### Windows SmartScreen warned me

That is expected — see [Installing](#installing). *More info → Run anyway*.

### How do I report a problem?

**replayed has no telemetry, so nothing reaches the maintainer automatically.** If you want a
bug fixed you have to hand it over yourself. That is the trade the project made, and it is the
reason this section exists.

The **Health** page is the first place to look. It shows the recorder's state, the encoder the
last recording ran, free disk space where the clips are stored, how each game-event source
started, the last warnings and errors from the log, and the log file's path.

The Health page's **Copy diagnostics** button puts a report on your clipboard and sends nothing
anywhere; you decide where to paste it. It holds the version and platform, your effective
configuration, the problems the app knows about, and the last 256 KiB of the log. What it
removes, and what it does not:

- **Removed:** credential keys in the configuration, the Game State Integration tokens
  wherever they appear (configuration or log), and `Authorization: Bearer` headers.
- **Shortened:** your Windows account name. Paths that start with your profile folder become
  `%LOCALAPPDATA%`, `%APPDATA%` or `%USERPROFILE%`.
- **Not removed:** game names, window titles, paths outside your profile folder, and the
  game-event payloads in the log, including player names and the League scoreboard. The report
  says so in its own heading. Read it, and edit it, before you paste it into a public issue.

The panel shows what was copied, so the text on your clipboard and the text on screen are the
same. If you would rather attach the log itself, it is here:

```
%LOCALAPPDATA%\replayed\logs\replayed.log
```

It rotates at 5 MB and three older files are kept beside it. The log holds file paths and
error text; it never holds the GSI token and never holds footage. It **does** hold the
game-event payloads, which include in-game player names and, for League, the match scoreboard
— so read it before you paste it into a public issue.

Then open an issue on [GitHub](https://github.com/FisiFla/replayed/issues). Nothing leaves your
machine until you paste it somewhere.

### How do I report a security issue?

**Privately.** Do not open a public issue. See [`SECURITY.md`](../SECURITY.md) for how to
report it and what is in scope.

---

## Updating

**Settings → Updates → Check for updates.** That button is the whole feature. It makes one
request, to `https://github.com/FisiFla/replayed/releases/latest/download/latest.json`, and
nothing else in replayed ever contacts another machine. GitHub's "latest" is the newest
published release that is not marked a pre-release, so a release candidate is not offered.

If there is something newer, the panel shows its version, date and notes, with **Download and
install** and **Not now**. The download is checked against the minisign public key built into
the app before anything is installed; a file that does not match is refused and nothing is run.
The signature check is not a statement about the download link: the file is trusted because it
was signed with the project's key, not because it came over HTTPS. When the install finishes
the panel says to restart replayed.

**Installing an update closes replayed, and ends a recording that is running.** So the install
asks first. If a recording is running, the panel shows *Stop recording and install?*: the session
is saved first, exactly as the Stop button does it, but the replay buffer is not kept.
**Cancel** puts the offer back and changes nothing; nothing is stopped or downloaded until you
say yes. After an update that stopped a recording, start it again from the recorder bar.

This has not been exercised against a published release: none has been published. The unit and
component tests cover the panel and the refusal, and the ledger records the rest
([`docs/verification-status.md`](verification-status.md) §27).

---

## Uninstalling

Windows' *Add/Remove Programs → replayed → Uninstall* removes:

- the installed application files — `replayed.exe`, `uninstall.exe` and the bundled
  `binaries\ffmpeg.exe` / `binaries\ffprobe.exe`;
- the Start Menu shortcut.

**Your clips, the index, your settings and your logs survive.** This was measured, not
assumed: on 2026-09-26 the installer was built, installed, run, uninstalled and reinstalled on
the Windows test machine, and `clips\`, `thumbnails\`, `scratch\`, `config.toml` and the
`replayed.db` were all still there afterwards, with the recording in `clips\` intact
([`docs/packaging.md`](packaging.md) §3.5).

The install directory and the data directory are the same folder
(`%LOCALAPPDATA%\replayed`), and the uninstaller removes only the files it installed.

There is a checkbox in the uninstaller for deleting application data. **It does not delete
replayed's data** — it removes Tauri's own directories, which this app does not use. It errs in
the safe direction, but do not rely on it.

**To remove everything**, delete `%LOCALAPPDATA%\replayed` by hand after uninstalling.

One thing the uninstall has not been tested against: an upgrade from a *different* version.
Only the same build has been reinstalled over itself.

---

## Privacy

There is **no telemetry, crash reporting, account or cloud upload**. Session summaries,
visual matching and optional match-file analysis run locally.
While watching or recording, the app uses local connections for League, Valve's Game
State Integration and optionally Rocket League. The only external requests happen when
you check for updates or choose to download one from GitHub. See [Updating](#updating).

The following files use `%LOCALAPPDATA%\replayed` by default. You can choose other
media folders in Settings.

| File | What it is |
|---|---|
| `replayed.db` | the SQLite index of clips, sessions, favourites, collections, deletion status, event markers and payloads |
| `logs\replayed.log` | the app's own warnings and errors, with paths and error text — and the event payloads, which include player names and the League scoreboard |
| `clips\`, `sessions\`, `thumbnails\` (and `scratch\`, if anything is in it) | the footage itself and the thumbnail cache |
| `gsi-token-cs2.txt`, `gsi-token-dota2.txt` | the generated integration tokens. They are never logged |
| `config.toml` | your settings |

The README's [Privacy](../README.md#privacy) section has the detail, including what the event
payloads carry and why the microphone is opt-in.

To follow the game's own audio, the app reads the process list to find that game's process id —
the same enumeration Task Manager performs. It opens no process, requests no access right and
reads no memory; it copies the image names out of a snapshot and compares them to your watch
list.
