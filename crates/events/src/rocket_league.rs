//! Read-only access to the [Rocket League Stats API](https://www.rocketleague.com/developer/stats-api).
//! The game also accepts commands. We never write to the socket, resolve a name,
//! edit the game's configuration, or accept an address from a config or message.
mod derive;

use crate::process::{running_game_pid, WatchedGame};
use crate::EventSink;
use derive::Tracker;
use serde_json::Value;
use std::io::{self, Read};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[cfg(windows)]
const POLL: Duration = Duration::from_millis(200);
const SILENCE: Duration = Duration::from_secs(5);
const MAX_MESSAGE: usize = 256 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Waiting,
    Unavailable,
    Connected,
}

pub struct Handle {
    stop: Arc<AtomicBool>,
    state: Arc<AtomicU8>,
    thread: Option<JoinHandle<()>>,
}

impl Handle {
    pub fn state(&self) -> State {
        match self.state.load(Ordering::Acquire) {
            n if n == State::Connected as u8 => State::Connected,
            n if n == State::Unavailable as u8 => State::Unavailable,
            _ => State::Waiting,
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.thread.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

pub fn spawn(sink: EventSink) -> io::Result<Handle> {
    if !cfg!(windows) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Rocket League events require Windows",
        ));
    }
    let stop = Arc::new(AtomicBool::new(false));
    let state = Arc::new(AtomicU8::new(State::Waiting as u8));
    let flag = Arc::clone(&stop);
    let status = Arc::clone(&state);
    let worker = thread::Builder::new()
        .name("replayed-rocket-league".into())
        .spawn(move || drive(sink, &flag, &status))?;
    Ok(Handle {
        stop,
        state,
        thread: Some(worker),
    })
}

#[cfg(windows)]
fn connect(pid: u32) -> io::Result<TcpStream> {
    use std::net::{Ipv4Addr, SocketAddr};
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, 49123));
    let socket = TcpStream::connect_timeout(&address, POLL)?;
    let local = socket.local_addr()?;
    if !local.ip().is_loopback()
        || socket.peer_addr()? != address
        || replayed_loopback::owner(address, local.port())? != pid
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "unexpected Stats API peer",
        ));
    }
    socket.set_read_timeout(Some(POLL))?;
    Ok(socket)
}

#[cfg(not(windows))]
fn connect(_pid: u32) -> io::Result<TcpStream> {
    Err(io::ErrorKind::Unsupported.into())
}

fn drive(sink: EventSink, stop: &AtomicBool, state: &AtomicU8) {
    let watch = [WatchedGame::by_process("Rocket League", "RocketLeague.exe")];
    let running = || {
        running_game_pid(&watch)
            .ok()
            .flatten()
            .filter(|pid| *pid != 0)
    };
    let mut tracker = Tracker::default();
    let mut previous = None;
    let mut last_packet = Instant::now();
    while !stop.load(Ordering::Acquire) {
        let pid = running();
        if previous != pid || last_packet.elapsed() >= SILENCE {
            if let Some(end) = tracker.interrupt() {
                if sink.send(end).is_err() {
                    break;
                }
            }
        }
        previous = pid;
        if let Some(pid) = pid {
            if let Ok(mut stream) = connect(pid) {
                // Check the snapshot again after authenticating the established connection.
                if running() == Some(pid) {
                    state.store(State::Connected as u8, Ordering::Release);
                    if let Err(e) =
                        receive(&mut stream, &mut tracker, &sink, stop, &mut last_packet)
                    {
                        if e.kind() == io::ErrorKind::BrokenPipe {
                            break;
                        }
                        tracing::debug!(kind = ?e.kind(), "Rocket League Stats API stream stopped");
                    }
                }
            }
            state.store(State::Unavailable as u8, Ordering::Release);
        } else {
            state.store(State::Waiting as u8, Ordering::Release);
        }
        thread::park_timeout(Duration::from_secs(1));
    }
}

// TCP can split a UTF-8 character or combine a number of objects. Count bytes per
// envelope, discard partial data on disconnect and bound the wait for each update.
fn receive(
    stream: &mut impl Read,
    tracker: &mut Tracker,
    sink: &EventSink,
    stop: &AtomicBool,
    last_packet: &mut Instant,
) -> io::Result<()> {
    let mut pending = Vec::new();
    let mut block = [0; 8192];
    let mut last = Instant::now();
    while !stop.load(Ordering::Acquire) {
        if last.elapsed() >= SILENCE {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match stream.read(&mut block) {
            Ok(0) if pending.is_empty() => return Ok(()),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => pending.extend_from_slice(&block[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::Interrupted
                ) =>
            {
                continue
            }
            Err(e) => return Err(e),
        }

        let mut objects = serde_json::Deserializer::from_slice(&pending).into_iter::<Value>();
        let mut consumed = 0;
        while let Some(value) = objects.next() {
            if stop.load(Ordering::Acquire) {
                return Ok(());
            }
            let mut value = match value {
                Ok(value) if objects.byte_offset() - consumed <= MAX_MESSAGE => value,
                Err(e) if e.is_eof() => break,
                _ => return Err(io::ErrorKind::InvalidData.into()),
            };
            consumed = objects.byte_offset();
            // The documented object and the TCP exporter's JSON-encoded Data
            // string share one schema. Decode at most one extra layer.
            if let Some(text) = value.get("Data").and_then(Value::as_str) {
                value["Data"] =
                    serde_json::from_str(text).map_err(|_| io::ErrorKind::InvalidData)?;
            }
            if !value["Event"].is_string() || !value["Data"].is_object() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            last = Instant::now();
            if last.duration_since(*last_packet) >= SILENCE {
                if let Some(end) = tracker.interrupt() {
                    sink.send(end).map_err(|_| io::ErrorKind::BrokenPipe)?;
                }
            }
            *last_packet = last;
            for event in tracker.observe(&value) {
                sink.send(event).map_err(|_| io::ErrorKind::BrokenPipe)?;
            }
        }
        pending.drain(..consumed);
        if pending.iter().all(u8::is_ascii_whitespace) {
            pending.clear();
        }
        if pending.len() > MAX_MESSAGE {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EventKind, Source};
    use std::sync::mpsc;

    struct Fragments<'a>(&'a [u8]);
    impl Read for Fragments<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(&mut buf[..1])
        }
    }

    #[test]
    fn fragmented_tcp_and_adjacent_packets_support_both_data_encodings() {
        let messages = r#"{"Event":"MatchInitialized","Data":{}}{"Event":"GoalScored","Data":"{\"GoalSpeed\":82.2,\"GoalTime\":12,\"Scorer\":{\"Name\":\"é\"}}"}
        {"Event":"CrossbarHit","Data":{"BallSpeed":250,"ImpactForce":8}} "#;
        let (tx, rx) = mpsc::channel();
        receive(
            &mut Fragments(messages.as_bytes()),
            &mut Tracker::default(),
            &tx,
            &AtomicBool::new(false),
            &mut Instant::now(),
        )
        .unwrap();
        let events: Vec<_> = rx.try_iter().collect();
        assert_eq!(
            events.iter().map(|e| e.kind).collect::<Vec<_>>(),
            [
                EventKind::GameStart,
                EventKind::Goal,
                EventKind::CrossbarHit
            ]
        );
        assert!(events.iter().all(|e| e.source == Source::RocketLeague
            && e.payload.as_deref() == Some(r#"{"game":"rocket_league"}"#)));
    }

    #[test]
    fn malformed_partial_or_oversized_packets_cannot_emit_an_event() {
        let (tx, rx) = mpsc::channel();
        for invalid in [
            r#"{"Event":"MatchInitialized","Data":"broken"}"#.to_owned(),
            r#"{"Event":"MatchInitialized","Data":{}"#.to_owned(),
            r#"{"Event":"MatchInitialized","Data":"[]"}"#.to_owned(),
            format!(
                r#"{{"Event":"MatchInitialized","Data":{{"padding":"{}"}}}}"#,
                "x".repeat(MAX_MESSAGE)
            ),
            format!(
                r#"{{"Event":"MatchInitialized","Data":{{"padding":"{}"#,
                "x".repeat(MAX_MESSAGE)
            ),
        ] {
            assert!(receive(
                &mut invalid.as_bytes(),
                &mut Tracker::default(),
                &tx,
                &AtomicBool::new(false),
                &mut Instant::now()
            )
            .is_err());
        }
        assert!(rx.try_recv().is_err());
    }
}
