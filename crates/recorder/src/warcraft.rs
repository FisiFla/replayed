//! Opt-in Retail encounter markers. Only follow the selected Logs folder while
//! Wow.exe is present. No character, encounter name, path or log row is emitted.

use anyhow::{ensure, Context, Result};
use replayed_events::process::{running_game_pid, WatchedGame};
use replayed_events::{EventKind, EventSink, GameEvent, Source};
use replayed_store::archive::{is_local_path, local_file_id, open_local_log};
use std::fs::{self, File};
use std::hash::{DefaultHasher, Hasher};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_LINE: usize = 64 * 1024;
const POLL: Duration = Duration::from_millis(500);
const IDLE_MS: u64 = 60_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum State {
    Waiting,
    Unavailable,
    Ready,
}

pub(crate) struct Handle {
    stop: Arc<AtomicBool>,
    state: Arc<AtomicU8>,
    worker: Option<JoinHandle<()>>,
}

impl Handle {
    pub(crate) fn state(&self) -> State {
        match self.state.load(Ordering::Acquire) {
            n if n == State::Ready as u8 => State::Ready,
            n if n == State::Unavailable as u8 => State::Unavailable,
            _ => State::Waiting,
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

pub fn validate_directory(path: &Path) -> Result<()> {
    ensure!(
        path.file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case("Logs"))
            && is_local_path(path)
            && path.symlink_metadata().is_ok_and(|m| m.is_dir()),
        "Choose the existing local World of Warcraft Logs folder."
    );
    Ok(())
}

pub(crate) fn spawn(directory: &Path, sink: EventSink) -> Result<Handle> {
    validate_directory(directory)?;
    ensure!(cfg!(windows), "World of Warcraft events require Windows.");
    let dir = directory.to_owned();
    let stop = Arc::new(AtomicBool::new(false));
    let state = Arc::new(AtomicU8::new(State::Waiting as u8));
    let flag = stop.clone();
    let status = state.clone();
    let worker = thread::Builder::new()
        .name("replayed-warcraft".into())
        .spawn(move || {
            let watch = [WatchedGame::by_process("World of Warcraft", "Wow.exe")];
            let mut feed = Feed::default();
            while !flag.load(Ordering::Acquire) {
                let presence = running_game_pid(&watch);
                let unavailable = presence.is_err();
                let pid = presence.ok().flatten().filter(|&p| p != 0);
                let now = millis(SystemTime::now());
                let next = feed.poll(&dir, pid, now, &sink);
                let next = if unavailable {
                    State::Unavailable
                } else {
                    next
                };
                status.store(next as u8, Ordering::Release);
                if !flag.load(Ordering::Acquire) {
                    thread::park_timeout(if pid.is_some() {
                        POLL
                    } else {
                        Duration::from_secs(2)
                    });
                }
            }
        })?;
    Ok(Handle {
        stop,
        state,
        worker: Some(worker),
    })
}

fn millis(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn number(text: &str) -> Option<u32> {
    text.bytes()
        .all(|c| c.is_ascii_digit())
        .then(|| text.parse().ok())
        .flatten()
}

fn day(year: u32, month: u32, date: u32) -> Option<u64> {
    if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let february = 28 + u32::from(leap);
    let lengths = [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let month = (month - 1) as usize;
    if !(1..=lengths[month]).contains(&date) {
        return None;
    }
    let years = |n: u32| n * 365 + n / 4 - n / 100 + n / 400;
    Some(u64::from(
        years(year - 1) - years(1969) + lengths[..month].iter().sum::<u32>() + date - 1,
    ))
}

// Retail writes WoWCombatLog-MMDDYY_HHMMSS.txt. Do not glob arbitrary text.
fn filename(name: &str) -> Option<u64> {
    if name.eq_ignore_ascii_case("WoWCombatLog.txt") {
        return Some(0);
    }
    let lower = name.to_ascii_lowercase();
    let s = lower.strip_prefix("wowcombatlog-")?.strip_suffix(".txt")?;
    if !s.is_ascii() || s.len() != 13 || s.as_bytes()[6] != b'_' {
        return None;
    }
    let date = day(
        2000 + number(&s[4..6])?,
        number(&s[..2])?,
        number(&s[2..4])?,
    )?;
    let (h, m, s) = (number(&s[7..9])?, number(&s[9..11])?, number(&s[11..])?);
    (h < 24 && m < 60 && s < 60).then_some(date * 86400 + u64::from(h * 3600 + m * 60 + s))
}

fn latest(dir: &Path) -> Result<Option<File>> {
    validate_directory(dir)?;
    let mut newest = None;
    for (i, entry) in fs::read_dir(dir)?.enumerate() {
        ensure!(i < 4096, "Too many directory entries.");
        let entry = entry?;
        let Some(date) = entry.file_name().to_str().and_then(filename) else {
            continue;
        };
        let metadata = entry.metadata()?;
        ensure!(metadata.is_file(), "Expected an ordinary combat log.");
        let candidate = (metadata.modified()?, date, entry.path());
        if newest.as_ref().is_none_or(|old| candidate > *old) {
            newest = Some(candidate);
        }
    }
    newest.map(|(_, _, path)| open_local_log(&path)).transpose()
}

// https://wowcoach.gg/docs/combat-log/line-format
// The three milliseconds are immediately followed by the writer's UTC offset:
// .1232 is 123 ms in UTC+2, and .123-5 means UTC-5. No local timezone lookup.
fn timestamp(text: &str) -> Option<u64> {
    let (date, time) = text.split_once(' ')?;
    let mut parts = date.split('/');
    let (m, d, y) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || m.len() > 2 || d.len() > 2 || y.len() != 4 {
        return None;
    }
    let days = day(number(y)?, number(m)?, number(d)?)?;
    let (hours, time) = time.split_once(':')?;
    let (minutes, time) = time.split_once(':')?;
    let (seconds, fraction) = time.split_once('.')?;
    if hours.len() > 2
        || minutes.len() != 2
        || seconds.len() != 2
        || !fraction.is_ascii()
        || !(4..=6).contains(&fraction.len())
    {
        return None;
    }
    let (h, m, s) = (number(hours)?, number(minutes)?, number(seconds)?);
    let (ms, zone) = fraction.split_at(3);
    if zone.trim_start_matches('-').len() > 2 {
        return None;
    }
    let offset = if let Some(z) = zone.strip_prefix('-') {
        -i64::from(number(z)?)
    } else {
        i64::from(number(zone)?)
    };
    if h >= 24 || m >= 60 || s >= 60 || !(-12..=14).contains(&offset) {
        return None;
    }
    let local = days * 86400 + u64::from(h * 3600 + m * 60 + s);
    Some(local.checked_add_signed(-offset * 3600)? * 1000 + u64::from(number(ms)?))
}

fn split(line: &[u8]) -> Option<(&str, &str)> {
    let text = std::str::from_utf8(line)
        .ok()?
        .trim_end_matches(['\r', '\n']);
    let start = text.find(' ')? + 1;
    let end = start + text[start..].find([' ', '\t'])?;
    let fields = text[end..]
        .strip_prefix("  ")
        .or_else(|| text[end..].strip_prefix('\t'))?;
    (end <= 32).then_some((&text[..end], fields))
}

fn retail(header: &str) -> bool {
    let Some(rest) = header.strip_prefix("COMBAT_LOG_VERSION,22,ADVANCED_LOG_ENABLED,") else {
        return false;
    };
    let Some((advanced, rest)) = rest.split_once(",BUILD_VERSION,") else {
        return false;
    };
    matches!(advanced, "0" | "1")
        && rest
            .strip_suffix(",PROJECT_ID,1")
            .is_some_and(|build| !build.is_empty() && build.split('.').all(|v| number(v).is_some()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Encounter(u32, u32, u32);

// https://wowcoach.gg/docs/combat-log/metadata-events
// Skip the quoted name as one CSV field, including commas and doubled quotes.
fn encounter(fields: &str) -> Option<(Encounter, Option<EventKind>)> {
    let (event, rest) = fields.split_once(',')?;
    let (id, rest) = rest.split_once(',')?;
    let (name, tail) = rest.strip_prefix('"')?.rsplit_once("\",")?;
    if name.is_empty() || name.chars().any(char::is_control) {
        return None;
    }
    let mut quoted = name.split('"').skip(1);
    while let Some(escape) = quoted.next() {
        if !escape.is_empty() || quoted.next().is_none() {
            return None;
        }
    }
    let mut numbers = tail.split(',');
    let key = Encounter(
        number(id)?,
        number(numbers.next()?)?,
        number(numbers.next()?)?,
    );
    if key.0 == 0 || key.1 == 0 || key.2 == 0 {
        return None;
    }
    let outcome = match event {
        "ENCOUNTER_START" => {
            number(numbers.next()?)?;
            None
        }
        "ENCOUNTER_END" => {
            let result = match numbers.next()? {
                "1" => EventKind::BossKill,
                "0" => EventKind::Wipe,
                _ => return None,
            };
            number(numbers.next()?)?;
            Some(result)
        }
        _ => return None,
    };
    numbers.next().is_none().then_some((key, outcome))
}

#[derive(Default, Clone, Copy)]
struct Tracker {
    active: Option<(Encounter, u64)>,
    last: u64,
    unsupported: bool,
}

impl Tracker {
    fn interrupt(&mut self, events: &mut Vec<EventKind>) {
        if let Some((_, start)) = self.active.take() {
            self.last = self.last.max(start.saturating_add(1));
            events.push(EventKind::GameEnd);
        }
    }

    fn line(&mut self, line: &[u8], now: u64, events: &mut Vec<EventKind>) {
        let Some((time, fields)) = split(line) else {
            return;
        };
        match fields.split(',').next() {
            Some("COMBAT_LOG_VERSION") => {
                self.interrupt(events);
                self.unsupported = !retail(fields) || timestamp(time).is_none();
                return;
            }
            Some("ENCOUNTER_START" | "ENCOUNTER_END") if !self.unsupported => {}
            _ => return,
        }
        let Some(((key, outcome), at)) = encounter(fields).zip(timestamp(time)) else {
            self.interrupt(events);
            return;
        };
        if at < self.last {
            return;
        }
        let timely = now.abs_diff(at) <= 30_000;
        if let Some(result) = outcome {
            if self.active.is_some_and(|(active, _)| active == key) {
                if timely {
                    events.push(result);
                    self.last = at.saturating_add(1);
                }
                self.interrupt(events);
            }
        } else if timely && self.active != Some((key, at)) {
            self.interrupt(events);
            self.active = Some((key, at));
            self.last = at;
            events.push(EventKind::GameStart);
        }
    }
}

struct Cursor {
    id: (u64, u64),
    offset: u64,
    observed: u64,
    fingerprint: u64,
    discard: bool,
}

// A log may be truncated and regrown between polls without changing file id.
// Retain a short continuity hash, never the name or a partial row.
fn anchor(file: &mut File, end: u64) -> Result<(u64, bool)> {
    let mut buf = [0; 64];
    let start = end.saturating_sub(buf.len() as u64);
    file.seek(SeekFrom::Start(start))?;
    let bytes = &mut buf[..(end - start) as usize];
    file.read_exact(bytes)?;
    let mut digest = DefaultHasher::new();
    digest.write(bytes);
    Ok((digest.finish(), bytes.last().is_some_and(|b| *b != b'\n')))
}

#[derive(Default)]
struct Feed {
    pid: Option<u32>,
    cursor: Option<Cursor>,
    tracker: Tracker,
    last_poll: u64,
    last_activity: u64,
}

impl Feed {
    fn poll(&mut self, dir: &Path, pid: Option<u32>, now: u64, sink: &EventSink) -> State {
        let mut events = Vec::new();
        if self.pid != pid {
            self.tracker.interrupt(&mut events);
            *self = Self {
                pid,
                ..Self::default()
            };
        }
        let mut next_poll = now;
        let state = if pid.is_none() {
            State::Waiting
        } else {
            let mut next = self.tracker;
            let keep = events.len();
            match self.follow(dir, now, &mut next, &mut events) {
                Ok(()) => {
                    self.tracker = next;
                    if self.cursor.is_none()
                        || self.tracker.unsupported
                        || now.saturating_sub(self.last_activity) > IDLE_MS
                    {
                        self.tracker.interrupt(&mut events);
                        State::Unavailable
                    } else {
                        State::Ready
                    }
                }
                Err(_) => {
                    // A partial or flooded batch must not start recording.
                    events.truncate(keep);
                    self.tracker.interrupt(&mut events);
                    self.cursor = None;
                    next_poll = 0; // Attach at EOF after any rejected batch.
                    State::Unavailable
                }
            }
        };
        self.last_poll = next_poll;
        for kind in events {
            let _ = sink.send(GameEvent::bare(Source::Warcraft, kind));
        }
        state
    }

    fn follow(
        &mut self,
        dir: &Path,
        now: u64,
        tracker: &mut Tracker,
        events: &mut Vec<EventKind>,
    ) -> Result<()> {
        let Some(mut file) = latest(dir)? else {
            tracker.interrupt(events);
            self.cursor = None;
            return Ok(());
        };
        let id = local_file_id(&file)?;
        let meta = file.metadata()?;
        let len = meta.len();
        let same = if let Some(old) = &self.cursor {
            old.id == id
                && old.observed <= len
                && anchor(&mut file, old.observed)?.0 == old.fingerprint
        } else {
            false
        };
        if !same {
            tracker.interrupt(events);
            file.rewind()?;
            let mut head = [0; 512];
            let n = file.read(&mut head)?;
            let Some(end) = head[..n].iter().position(|b| *b == b'\n') else {
                self.cursor = None;
                return Ok(());
            };
            ensure!(
                split(&head[..end]).is_some_and(|(t, h)| timestamp(t).is_some() && retail(h)),
                "Expected a Retail combat log."
            );
            tracker.unsupported = false;
            let floor = if self.last_poll == 0 {
                now
            } else {
                self.last_poll
            };
            tracker.last = tracker.last.max(floor);
            let (fingerprint, discard) = anchor(&mut file, len)?;
            // Never play existing sessions on process attach. A new log may
            // begin with the current pull, so accept only rows since our poll.
            self.last_activity = millis(meta.modified()?).min(now);
            let baseline = self.last_poll == 0
                || len > MAX_BYTES
                || now.saturating_sub(self.last_activity) > IDLE_MS;
            self.cursor = Some(Cursor {
                id,
                offset: if baseline { len } else { 0 },
                observed: len,
                fingerprint,
                discard: baseline && discard,
            });
        }
        let cursor = self.cursor.as_mut().context("No log cursor.")?;
        let delta = len - cursor.offset;
        ensure!(delta <= MAX_BYTES, "Combat log backlog exceeded.");
        if delta > 0 {
            let mut buf = vec![0; delta as usize];
            file.seek(SeekFrom::Start(cursor.offset))?;
            file.read_exact(&mut buf)?;
            if len > cursor.observed {
                self.last_activity = now;
            }
            for (i, line) in buf.split_inclusive(|&b| b == b'\n').enumerate() {
                ensure!(
                    i < 32_768 && events.len() <= 6,
                    "Combat log burst exceeded."
                );
                let complete = line.ends_with(b"\n");
                if cursor.discard || line.len() > MAX_LINE {
                    if line.len() > MAX_LINE {
                        tracker.interrupt(events);
                    }
                    cursor.discard = !complete;
                } else if !complete {
                    break;
                } else {
                    tracker.line(line, now, events);
                }
                cursor.offset += line.len() as u64;
            }
            ensure!(events.len() <= 6, "Too many encounter events.");
            cursor.observed = len;
            cursor.fingerprint = anchor(&mut file, len)?.0;
        }
        if tracker
            .active
            .is_some_and(|(_, at)| now.saturating_sub(at) > 3_600_000)
        {
            tracker.interrupt(events);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, path::PathBuf, sync::mpsc};
    use EventKind::{BossKill, GameEnd, GameStart, Wipe};
    use State::{Ready, Unavailable, Waiting};

    const BASE: u64 = 1_767_225_600_000; // 2026-01-01 00:00 UTC
    const HEADER: &str =
        "COMBAT_LOG_VERSION,22,ADVANCED_LOG_ENABLED,1,BUILD_VERSION,12.0.0,PROJECT_ID,1";
    const START: &str = r#"ENCOUNTER_START,42,"Example, ""Boss""",16,20,1234"#;
    const KILL: &str = r#"ENCOUNTER_END,42,"Example, ""Boss""",16,20,1,1500"#;
    const WIPE: &str = r#"ENCOUNTER_END,42,"Example, ""Boss""",16,20,0,500"#;

    fn row(ms: u64, fields: &str) -> String {
        format!(
            "1/1/2026 2:00:{:02}.{:03}2  {fields}\r\n",
            ms / 1000,
            ms % 1000
        )
    }

    struct Fixture {
        _root: tempfile::TempDir,
        dir: PathBuf,
        path: PathBuf,
        feed: Feed,
    }

    impl Fixture {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().canonicalize().unwrap().join("Logs");
            fs::create_dir(&dir).unwrap();
            validate_directory(&dir).unwrap();
            Self {
                path: dir.join("WoWCombatLog.txt"),
                dir,
                _root: root,
                feed: Feed::default(),
            }
        }

        fn append(&self, bytes: impl AsRef<[u8]>) {
            let mut file = File::options()
                .create(true)
                .write(true)
                .truncate(false)
                .open(&self.path)
                .unwrap();
            file.seek(SeekFrom::End(0)).unwrap();
            file.write_all(bytes.as_ref()).unwrap();
            file.set_modified(UNIX_EPOCH + Duration::from_millis(BASE))
                .unwrap();
        }

        // Synthetic PID and clock. No tests call the process watcher or spawn a game.
        fn check(&mut self, pid: Option<u32>, at: u64, state: State, events: &[EventKind]) {
            let (sink, rx) = mpsc::channel();
            assert_eq!(self.feed.poll(&self.dir, pid, BASE + at, &sink), state);
            let expected: Vec<_> = events
                .iter()
                .map(|&kind| GameEvent::bare(Source::Warcraft, kind))
                .collect();
            assert_eq!(rx.try_iter().collect::<Vec<_>>(), expected);
        }
    }

    #[test]
    fn retail_offsets_dates_and_csv_have_exact_boundaries() {
        for s in [
            "1/1/2026 0:00:00.1230",
            "1/1/2026 2:00:00.1232",
            "1/1/2026 10:00:00.12310",
            "12/31/2025 19:00:00.123-5",
        ] {
            assert_eq!(timestamp(s), Some(BASE + 123));
        }
        for s in [
            "2/29/2025 1:00:00.0001",
            "1/1/2026 3:90:10.0001",
            "1/1/2026 1:00:00.123+1",
            "1/1/2026 1:00:00.123",
            "1/1/2026 8:00:00.12315",
        ] {
            assert!(timestamp(s).is_none());
        }
        assert!(filename("WoWCombatLog-022924_235959.txt").is_some());
        for s in [
            "WoWCombatLog-022925_235959.txt",
            "WoWCombatLog-010126_240000.txt",
            "WoWCombatLog-backup.txt",
            "WoWCombatLog.txt.old",
            "notes-WoWCombatLog.txt",
            "WoWCombatLog.txt:ads",
        ] {
            assert!(filename(s).is_none());
        }
        for invalid in [
            START.replace("42,", "0,"),
            START.replace(",20,", ",x,"),
            START.replace("Example", "bad\""),
            KILL.replace(",1,1500", ",2,1500"),
            KILL.replace(",1500", ""),
            format!("{KILL},1"),
        ] {
            assert!(encounter(&invalid).is_none());
        }
    }

    #[test]
    fn starts_at_eof_keeps_partial_rows_and_emits_only_matched_bare_events() {
        let mut f = Fixture::new();
        let initial = row(1, START);
        f.append(row(0, HEADER) + &row(0, START) + &row(1, KILL) + &initial[..35]);
        f.check(None, 0, Waiting, &[]);
        f.check(Some(7), 1, Ready, &[]);
        f.append(initial[35..].to_string() + &row(2, KILL));
        f.check(Some(7), 2, Ready, &[]);
        let start = row(100, START).replacen("  ", "\t", 1);
        f.append(&start[..50]);
        f.check(Some(7), 150, Ready, &[]);
        f.append(&start[50..]);
        f.check(Some(7), 500, Ready, &[GameStart]);
        f.append(
            start
                + &row(500, &KILL.replace("42,", "43,"))
                + &row(501, &KILL.replace(",16,", ",15,")),
        );
        f.check(Some(7), 550, Ready, &[]);
        f.append(row(1600, KILL) + &row(1600, KILL));
        f.check(Some(7), 1700, Ready, &[BossKill, GameEnd]);
        f.append(row(2000, START) + &row(2500, WIPE));
        f.check(Some(7), 2600, Ready, &[GameStart, Wipe, GameEnd]);
        f.check(Some(7), 2700, Ready, &[]);
    }

    #[test]
    fn a_new_file_can_begin_a_pull_but_rotation_rewrites_and_pid_changes_end_it() {
        let mut f = Fixture::new();
        f.check(Some(1), 1000, Unavailable, &[]);
        f.append(row(1000, HEADER) + &row(300, START) + &row(500, KILL) + &row(1300, START));
        f.check(Some(1), 1500, Ready, &[GameStart]);
        // Equal modification times: the newer dated leaf wins over the plain one.
        f.path = f.dir.join("WoWCombatLog-010126_020002.txt");
        f.append(row(1900, HEADER) + &row(1950, WIPE) + &row(2000, START));
        f.check(Some(1), 2100, Ready, &[GameEnd, GameStart]);
        fs::write(&f.path, row(2300, HEADER)).unwrap();
        f.append(row(2400, KILL) + &row(2500, START) + &row(2600, "SPELL_DAMAGE,1,Other"));
        f.check(Some(1), 2700, Ready, &[GameEnd, GameStart]);
        f.append(row(2800, WIPE));
        f.check(Some(2), 2900, Ready, &[GameEnd]);
        f.append(row(3000, START));
        f.check(Some(2), 3100, Ready, &[GameStart]);
        f.check(None, 3200, Waiting, &[GameEnd]);
        f.check(None, 3300, Waiting, &[]);
        f.append(row(3300, KILL));
        f.check(Some(3), 3400, Ready, &[]);
    }

    #[test]
    fn malformed_tails_lost_files_and_stopped_logging_close_without_a_result() {
        let mut f = Fixture::new();
        f.append(row(0, HEADER));
        f.check(Some(1), 0, Ready, &[]);
        f.append(row(100, START) + &row(200, &KILL.replace(",1,1500", ",2,1500")));
        f.check(Some(1), 300, Ready, &[GameStart, GameEnd]);
        f.append(row(100, START) + &row(350, KILL));
        f.check(Some(1), 375, Ready, &[]);
        f.append(row(400, START));
        f.check(Some(1), 500, Ready, &[GameStart]);
        fs::rename(&f.path, f.dir.join("closed.txt")).unwrap();
        f.check(Some(1), 600, Unavailable, &[GameEnd]);
        f.append(row(700, HEADER) + &row(800, START));
        f.check(Some(1), 900, Ready, &[GameStart]);
        f.check(Some(1), IDLE_MS + 1000, Unavailable, &[GameEnd]);
        f.check(Some(1), IDLE_MS + 2000, Unavailable, &[]);
    }

    #[test]
    fn a_delayed_end_cannot_claim_a_result_or_leave_a_recording_running() {
        let mut f = Fixture::new();
        f.append(row(0, HEADER));
        f.check(Some(1), 0, Ready, &[]);
        f.append(row(100, START));
        f.check(Some(1), 200, Ready, &[GameStart]);
        f.append(row(300, KILL) + &row(400, START));
        f.check(Some(1), 40_000, Ready, &[GameEnd]);
    }

    #[test]
    fn partial_headers_wait_and_appended_session_headers_must_still_be_retail() {
        let mut f = Fixture::new();
        let header = row(0, HEADER);
        f.append(&header[..40]);
        f.check(Some(1), 100, Unavailable, &[]);
        f.append(header[40..].to_string() + &row(200, START));
        f.check(Some(1), 300, Ready, &[GameStart]);
        f.append(row(400, &HEADER.replace("PROJECT_ID,1", "PROJECT_ID,2")));
        f.check(Some(1), 500, Unavailable, &[GameEnd]);
        f.append(row(520, START));
        f.check(Some(1), 550, Unavailable, &[]);
        f.append(row(600, START) + &row(700, WIPE));
        f.check(Some(1), 750, Unavailable, &[]);
        f.append(row(800, HEADER) + &row(900, START));
        f.check(Some(1), 1000, Ready, &[GameStart]);
    }

    #[test]
    fn links_non_retail_headers_and_unrelated_files_are_not_sources() {
        let mut f = Fixture::new();
        assert!(validate_directory(f.dir.parent().unwrap()).is_err());
        let other = f.dir.join("WoWCombatLog-notes.txt");
        fs::write(&other, row(0, HEADER) + &row(100, START)).unwrap();
        f.check(Some(1), 0, Unavailable, &[]);
        fs::hard_link(&other, &f.path).unwrap();
        f.check(Some(1), 200, Unavailable, &[]);
        let mut classic = Fixture::new();
        classic.append(row(0, &HEADER.replace("PROJECT_ID,1", "PROJECT_ID,2")));
        classic.check(Some(1), 0, Unavailable, &[]);
        classic.append(row(100, START) + &row(200, WIPE));
        classic.check(Some(1), 300, Unavailable, &[]);
        #[cfg(unix)]
        {
            let mut linked = Fixture::new();
            std::os::unix::fs::symlink(other, &linked.path).unwrap();
            linked.check(Some(1), 200, Unavailable, &[]);
        }
    }

    #[test]
    fn floods_never_queue_partial_pulls_or_resume_in_the_middle_of_a_line() {
        let mut f = Fixture::new();
        f.append(row(0, HEADER));
        f.check(Some(1), 0, Ready, &[]);
        f.append(vec![b'x'; MAX_LINE + 1]);
        f.check(Some(1), 100, Ready, &[]);
        f.append(row(200, START) + &row(300, WIPE));
        f.check(Some(1), 400, Ready, &[]);
        for i in 0..4 {
            f.append(row(500 + i * 2, START) + &row(501 + i * 2, KILL));
        }
        f.check(Some(1), 600, Unavailable, &[]);
        f.check(Some(1), 700, Ready, &[]);
        f.append(row(800, START));
        f.check(Some(1), 900, Ready, &[GameStart]);
        File::options()
            .write(true)
            .open(&f.path)
            .unwrap()
            .set_len(MAX_BYTES + 1_000_000)
            .unwrap();
        f.check(Some(1), 1000, Unavailable, &[GameEnd]);
        f.check(Some(1), 1100, Ready, &[]);
    }
}
