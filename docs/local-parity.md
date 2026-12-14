# Local recording and editing compared with Outplayed

14 December 2026 · Unreleased Windows candidate

Replayed implements the four capture modes in the [Outplayed recording guide](https://support.overwolf.com/support/solutions/articles/9000284659-how-to-use-outplayed).
**Game coverage is the largest difference.** Five games have code for automatic
event detection. Tests use synthetic feeds and recorded data formats. A live match
with each game still needs verification.

The other points of comparison are the [Outplayed editor guide](https://support.overwolf.com/support/solutions/articles/9000284658-how-to-use-the-outplayed-video-editor)
and [file recovery guide](https://support.overwolf.com/support/solutions/articles/9000284626-outplayed-faq).
This comparison covers local features. Accounts, cloud storage, upload, social
features and external sharing services are outside the project.

## What you can do

| Task | Replayed | Limits that affect use |
|---|---|---|
| Capture a game | Watch an executable, use a hotkey, save selected highlights or record a whole match or session. Configure lead and tail per event. | One active recording. A match needs a start signal. Ending the match can shorten the last clip. |
| Record the desktop | Pick the configured monitor or window and start a one-off recording. Desktop sound is opt-in. | The one-off recorder leaves the mic, application track and game feeds off. A visible desktop can contain sensitive material. |
| Separate sound | Choose game only, all desktop sound or video only. Use a selected microphone, optional mono and an extra application track. Adjust identified tracks on export. | Game-only capture requires Windows build 20348 or newer. An absent game produces silence. Calls or voice chat can originate in a separate process. |
| Control recording | Configure four shortcuts, notifications, a status indicator or a portrait or landscape dashboard. Opt in to interactive clip and bookmark buttons. | The dashboard is a desktop window. Exclusive fullscreen can hide it. Check physical hotkeys on the target machine. |
| Add a webcam | Select a camera and consent to video for one recording. Choose a corner and size. | The camera is visible in a monitor recording only if its window is visible on that monitor. Window-only capture excludes it. There is no separate camera track. |
| Review and build a highlight reel | Play a saved session, jump to markers, extract a range or match, combine selected event windows, or scan for visual cues. | A buffer-only session has no full video. Visual matching needs example frames and can miss events or produce false matches. |
| Inspect play | Review match summaries, activity peaks, event counts and K/D/A where supplied. Load a local Dota match export for additional statistics. | Coverage depends on the feed. APM comes from supplied match data. Replayed never logs global input. |
| Edit a project | Import an MP4, add clips, split, trim, repeat, reorder, change gain, undo and redo. Save named projects with favourite protection. | Up to 64 cuts and 30 minutes per sequence. Project definitions and visual cues are local to the WebView2 profile. Deleting a source by hand can break a project. |
| Export | Copy compatible video or render a landscape, portrait or square project. Single clips support speed, zoom, framing, fades, colour, muted picture-in-picture and GIF output. | Stream copies can begin at an earlier keyframe. Rendered projects use 30 fps H.264 and one stereo mix or silence. Single-clip effects do not form a multi-layer project timeline. |
| Manage files | Search and tag, rename clips, organise collections, mark favourites, restore from Recently deleted and apply disk limits. Reconnect a moved recording from a chosen original. | Trash still counts toward retention. Reconnecting copies one verified file into an eligible missing location. Original recordings have no stored content hash, so choose the correct original. |
| Back up recordings | Make a local copy with checksums and restore it into an empty library. | Backups are unencrypted. They omit settings, tokens, thumbnails, projects, cue templates and separate exports. Missing or unsupported files must be resolved first. |
| Move recording settings | [Back up settings separately](USER-GUIDE.md#back-up-recording-settings) and review which video presets, hotkeys and game profiles to restore. | Paths, devices, automatic recording switches and custom bitrates stay local. Game profiles replace the destination list. |

## Which games can supply events?

| Title | Required input | Examples and boundaries |
|---|---|---|
| League of Legends | Read-only Live Client API on loopback | Combat, objectives, milestones, match start and end. The first snapshot establishes a baseline. |
| Counter-Strike 2 | Game State Integration with its own local token | Kills, headshots, objectives, round results and MVP. Some events require team or player information. |
| Dota 2 | Game State Integration with its own local token | Kills, deaths, assists, streak threshold, level changes and match end. |
| Rocket League | Opt-in Stats API on loopback | Goals, assists, saves, demolitions and crossbar hits. Events cover the whole match. |
| World of Warcraft Retail | An explicitly chosen local Logs folder and combat logging enabled in the game | Boss defeated or encounter failed. Each logged attempt can be captured as a match. |

For another game, use **Full session** and a bookmark or clip shortcut. To find
recurring on-screen events later, select an example in a saved session and try
**Find visual highlights**. Check a sample of the matches before turning on automatic reels.
This works on saved footage and requires no game hooks or input monitoring.

## Readiness

[Set up the game and recording devices](USER-GUIDE.md#the-games-that-are-supported)
before relying on an automatic clip. See the [verification results](verification-status.md#60-offline-recording-and-editing-2026-12-14)
and the [Windows release checklist](runbooks/release-checklist.md) for what was
tested, which hardware was used and the remaining release checks.
