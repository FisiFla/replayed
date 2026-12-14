//! Which audio the game track records: the game process alone, or everything the speakers play.
//!
//! A process input has no endpoint factory. Only an explicit system selection can open
//! a render endpoint. A missing process, a failed activation or a lost stream leaves
//! timed silence on that input until the process can be captured.

use crate::audio_recovery::{SourceAbsent, SourceOpener};
use crate::audio_timeline::PacketSource;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// `[capture] game_audio`: what the game-audio track records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum GameAudioSource {
    /// Only the watched game and its child processes. Silent while unavailable.
    #[default]
    App,
    /// Everything the default output device plays.
    System,
}

/// Finds the process id of the game to capture, or `None` when no watched game is running.
pub type GameFinder = Box<dyn FnMut() -> Option<u32> + Send>;

/// Opens an output endpoint, or a fake in tests.
pub(crate) trait EndpointFactory {
    type Stream: PacketSource;
    /// The default output, with its key (see [`SourceOpener::wanted`]).
    fn open_system(&mut self) -> Result<(Self::Stream, String)>;
    fn system_key(&mut self) -> Result<String>;
}

/// Only the system path owns a factory that can open an output endpoint.
/// The isolated path gets one capability, opening a single process tree by PID.
pub(crate) enum LoopbackOpener<F: EndpointFactory> {
    System {
        factory: F,
        announced: bool,
    },
    Isolated {
        find: GameFinder,
        open_process: fn(u32) -> Result<F::Stream>,
    },
}

impl<F: EndpointFactory> LoopbackOpener<F> {
    /// Build the endpoint factory lazily. Isolated capture works without an endpoint
    /// and never acquires the ability to open one, even when activation fails.
    pub fn select(
        source: GameAudioSource,
        find: Option<GameFinder>,
        open_process: fn(u32) -> Result<F::Stream>,
        endpoint: impl FnOnce() -> Result<F>,
    ) -> Result<Self> {
        match source {
            GameAudioSource::App => Ok(Self::Isolated {
                find: find.context("isolated audio needs a fresh process finder")?,
                open_process,
            }),
            GameAudioSource::System => Ok(Self::System {
                factory: endpoint()?,
                announced: false,
            }),
        }
    }
}

fn isolated_target(find: &mut GameFinder) -> Option<u32> {
    // Neither the idle/system processes nor an invalid PID can be an opted-in app.
    find().filter(|pid| !matches!(*pid, 0 | 4 | u32::MAX))
}

impl<F: EndpointFactory> SourceOpener for LoopbackOpener<F> {
    type Stream = F::Stream;

    fn open(&mut self) -> Result<(Self::Stream, String)> {
        match self {
            Self::System { factory, announced } => {
                // Log before the first potentially blocking call. Retries after a device
                // loss can arrive twice a second and should not flood the normal log.
                if !std::mem::replace(announced, true) {
                    tracing::info!("game audio: opening the audio source: output endpoint (Windows default output unless configured)");
                } else {
                    tracing::debug!("game audio: reopening the output endpoint");
                }
                let (stream, key) = factory.open_system()?;
                Ok((stream, format!("system:{key}")))
            }
            Self::Isolated { find, open_process } => {
                let pid = isolated_target(find).ok_or(SourceAbsent)?;
                tracing::debug!(pid, "opening isolated application audio");
                let stream = open_process(pid)?;
                // Activation is asynchronous. Do not retain a stale stream if the
                // selected process exited or changed while waiting for the OS.
                if isolated_target(find) != Some(pid) {
                    anyhow::bail!("selected application changed during audio activation");
                }
                Ok((stream, process_key(pid)))
            }
        }
    }

    fn wanted(&mut self) -> Result<String> {
        match self {
            Self::System { factory, .. } => Ok(format!("system:{}", factory.system_key()?)),
            Self::Isolated { find, .. } => Ok(isolated_target(find)
                .map(process_key)
                .unwrap_or_else(|| "waiting".into())),
        }
    }
}

fn process_key(pid: u32) -> String {
    format!("process:{pid}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_recovery::{RecoveringSource, SourceGone};
    use crate::audio_timeline::{AudioTimeline, PacketInfo};
    use crate::AudioFormat;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// A stream that says which source it is through the value of every sample.
    struct Tagged(u8, bool);

    impl PacketSource for Tagged {
        fn pull(&mut self, out: &mut Vec<u8>) -> Result<Option<PacketInfo>> {
            if self.0 == 0 {
                return Err(SourceGone("lost process loopback".into()).into());
            }
            if std::mem::take(&mut self.1) {
                out.extend(std::iter::repeat_n(self.0, 480 * 4));
                return Ok(Some(PacketInfo {
                    frames: 480,
                    time: None,
                    discontinuity: false,
                }));
            }
            Ok(None)
        }
    }

    #[derive(Default)]
    struct Fake {
        /// The log as it stood when the factory was asked to open: the proof that the
        /// attempt was announced before it was made.
        log_at_open: Vec<String>,
        logs: Log,
    }

    impl EndpointFactory for Fake {
        type Stream = Tagged;
        fn open_system(&mut self) -> Result<(Tagged, String)> {
            self.log_at_open = self.logs.lines();
            Ok((Tagged(1, true), "speakers".into()))
        }
        fn system_key(&mut self) -> Result<String> {
            Ok("speakers".into())
        }
    }

    /// The log lines the events carried, in order.
    ///
    /// A subscriber of its own, because the claim under test is about *when* a line is
    /// written: the fake factory records the log as it was at the moment it was asked to
    /// open, so a line written only after the open succeeded would prove nothing.
    ///
    /// Only the levels a user reads are recorded: the debug lines are what a retry says,
    /// and the point of one test is that a retry is not one of them.
    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<String>>>);

    impl Log {
        fn lines(&self) -> Vec<String> {
            self.0.lock().unwrap_or_else(|p| p.into_inner()).clone()
        }
    }

    impl tracing::Subscriber for Log {
        fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
            *metadata.level() <= tracing::Level::INFO
        }

        fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }

        fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

        fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

        fn event(&self, event: &tracing::Event<'_>) {
            let mut message = String::new();
            event.record(&mut Message(&mut message));
            self.0
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(message);
        }

        fn enter(&self, _span: &tracing::span::Id) {}

        fn exit(&self, _span: &tracing::span::Id) {}
    }

    thread_local! {
        /// The [`Log`] this thread's events go to while a test is capturing them.
        static CAPTURING: std::cell::RefCell<Option<Log>> = const { std::cell::RefCell::new(None) };
    }

    /// Run `f` with the events this thread emits recorded in `logs`.
    ///
    /// Not `tracing::subscriber::with_default`. A callsite's interest is cached for the whole
    /// process when the callsite is first hit, and the other tests here hit `announce` on their
    /// own threads with no subscriber at all. The cache could then read "never" just as a
    /// capturing test began, and that test's subscriber was never asked: 12 runs in 400 with the
    /// tests in parallel, none alone or one thread at a time. One global subscriber that is always
    /// interested and routes events by thread has no such window.
    fn capture<R>(logs: &Log, f: impl FnOnce() -> R) -> R {
        static INSTALL: std::sync::Once = std::sync::Once::new();
        INSTALL.call_once(|| {
            tracing::subscriber::set_global_default(Router)
                .expect("nothing else in this test binary installs a global subscriber");
        });
        CAPTURING.with(|current| *current.borrow_mut() = Some(logs.clone()));
        let out = f();
        CAPTURING.with(|current| *current.borrow_mut() = None);
        out
    }

    /// The global subscriber behind [`capture`]: interested in every callsite, and handing each
    /// event to the [`Log`] of the thread that emitted it, if that thread is capturing.
    struct Router;

    impl tracing::Subscriber for Router {
        fn register_callsite(
            &self,
            _metadata: &'static tracing::Metadata<'static>,
        ) -> tracing::subscriber::Interest {
            tracing::subscriber::Interest::sometimes()
        }

        fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
            CAPTURING.with(|current| {
                current
                    .borrow()
                    .as_ref()
                    .is_some_and(|log| tracing::Subscriber::enabled(log, metadata))
            })
        }

        fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }

        fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

        fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

        fn event(&self, event: &tracing::Event<'_>) {
            CAPTURING.with(|current| {
                if let Some(log) = current.borrow().as_ref() {
                    tracing::Subscriber::event(log, event);
                }
            });
        }

        fn enter(&self, _span: &tracing::span::Id) {}

        fn exit(&self, _span: &tracing::span::Id) {}
    }

    /// Takes the event's `message`, which is where the text of a `tracing::info!` lives.
    struct Message<'a>(&'a mut String);

    impl tracing::field::Visit for Message<'_> {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            if field.name() == "message" {
                self.0.push_str(&format!("{value:?}"));
            }
        }
    }

    /// A game finder whose answer the test changes.
    fn finder() -> (Arc<Mutex<Option<u32>>>, GameFinder) {
        let pid = Arc::new(Mutex::new(None));
        let read = pid.clone();
        (pid, Box::new(move || *read.lock().unwrap()))
    }

    #[test]
    fn the_default_requires_a_target_finder_instead_of_opening_an_endpoint() {
        let result = LoopbackOpener::<Fake>::select(
            GameAudioSource::default(),
            None,
            |_| panic!("no finder"),
            || panic!("implicit system output"),
        );
        assert!(result.is_err());
    }

    fn isolated(find: GameFinder) -> RecoveringSource<LoopbackOpener<Fake>> {
        let opener = LoopbackOpener::select(
            GameAudioSource::App,
            Some(find),
            |pid| match pid {
                7 => anyhow::bail!("activation refused"),
                42 | 43 => Ok(Tagged(pid as u8, true)),
                44 => Ok(Tagged(0, false)),
                _ => panic!("unexpected process {pid}"),
            },
            || panic!("isolated capture must never acquire a system endpoint"),
        )
        .unwrap();
        RecoveringSource::waiting(
            opener,
            AudioTimeline::new(AudioFormat::default(), Duration::ZERO),
            Duration::ZERO,
        )
    }

    #[test]
    fn isolated_capture_waits_and_resumes_without_a_whole_output_sample() {
        let ms = Duration::from_millis;
        let (pid, find) = finder();
        let mut source = isolated(find);
        source.poll(ms(0)).unwrap();
        source.poll(ms(400)).unwrap();
        assert!(source.stream().is_none());
        *pid.lock().unwrap() = Some(7);
        source.poll(ms(500)).unwrap();
        assert!(source.stream().is_none(), "activation refused");
        *pid.lock().unwrap() = Some(42);
        source.poll(ms(1_000)).unwrap();
        source.poll(ms(1_010)).unwrap();
        assert_eq!(source.generation(), 1);
        *pid.lock().unwrap() = None;
        source.poll(ms(2_000)).unwrap();
        assert!(source.stream().is_none(), "the process exited");
        *pid.lock().unwrap() = Some(43);
        source.poll(ms(2_500)).unwrap();
        source.poll(ms(2_510)).unwrap();
        assert_eq!(source.generation(), 2);

        // The fake emits one packet per successful activation. Every other
        // block, including the first 900 ms and the entire outage, is padding.
        let blocks: Vec<_> = std::iter::from_fn(|| source.next_block()).collect();
        assert_eq!(blocks.len(), 241);
        for (i, block) in blocks.iter().enumerate() {
            let expected = match i {
                90 => 42,
                240 => 43,
                _ => 0,
            };
            assert_eq!(block.buffer.pts, ms(10 * i as u64));
            assert_eq!(block.buffer.data.len(), 480 * 4);
            assert_eq!(block.filler, expected == 0);
            assert!(block.buffer.data.iter().all(|&b| b == expected));
        }
    }

    #[test]
    fn isolated_capture_recovers_from_a_lost_stream_without_using_an_endpoint() {
        let ms = Duration::from_millis;
        let (pid, find) = finder();
        *pid.lock().unwrap() = Some(44);
        let mut source = isolated(find);
        source.poll(ms(0)).unwrap();
        assert!(source.stream().is_some());

        *pid.lock().unwrap() = Some(7);
        source.poll(ms(10)).unwrap(); // lost stream, replacement refused
        assert!(source.stream().is_none());
        *pid.lock().unwrap() = Some(42);
        source.poll(ms(500)).unwrap();
        assert!(source.stream().is_none(), "still in the retry interval");
        source.poll(ms(510)).unwrap();
        source.poll(ms(520)).unwrap();
        assert_eq!(source.generation(), 2);
        let blocks: Vec<_> = std::iter::from_fn(|| source.next_block()).collect();
        assert_eq!(blocks.len(), 42);
        assert!(blocks[..41].iter().all(|block| block.filler));
        assert!(blocks[41].buffer.data.iter().all(|&b| b == 42));
    }

    #[test]
    fn isolated_capture_never_opens_reserved_pids_or_keeps_a_stale_activation() {
        let ms = Duration::from_millis;
        let (pid, find) = finder();
        let mut source = isolated(find);
        for (at, id) in [(0, 0), (500, 4), (1_000, u32::MAX)] {
            *pid.lock().unwrap() = Some(id);
            source.poll(ms(at)).unwrap();
            assert!(source.stream().is_none());
        }
        let mut answers = [Some(42), None].into_iter();
        let mut source = isolated(Box::new(move || answers.next().flatten()));
        source.poll(ms(0)).unwrap();
        assert!(source.stream().is_none(), "the app quit during activation");
    }

    fn system(logs: Log) -> LoopbackOpener<Fake> {
        LoopbackOpener::select(
            GameAudioSource::System,
            Some(Box::new(|| {
                panic!("system capture must not search for games")
            })),
            |_| panic!("system capture must not open a process"),
            || {
                Ok(Fake {
                    logs,
                    ..Fake::default()
                })
            },
        )
        .unwrap()
    }

    #[test]
    fn whole_output_mode_never_looks_for_the_game() {
        let mut opener = system(Log::default());
        assert_eq!(opener.open().unwrap().1, "system:speakers");
        assert_eq!(opener.wanted().unwrap(), "system:speakers");
    }

    /// The attempt is announced before it is made.
    ///
    /// The claim is about the order, not the wording: a line written after the open returned
    /// says nothing about an open that never returns, which is the failure this guards. A
    /// backend that hangs or fails is invisible in the log without it.
    #[test]
    fn the_source_is_announced_before_the_open_is_attempted() {
        let logs = Log::default();
        let mut opener = system(logs.clone());
        let opened = capture(&logs, || opener.open().expect("the fake opens"));
        assert_eq!(opened.1, "system:speakers");

        let LoopbackOpener::System { factory, .. } = opener else {
            panic!("expected system capture");
        };
        let at_open = &factory.log_at_open;
        assert!(
            at_open
                .iter()
                .any(|line| line.contains("opening the audio source")
                    && line.contains("default output")),
            "the attempt must be announced, and named, before it is made: the log when the open \
             was attempted was {at_open:?}"
        );
    }

    /// The retry that follows a lost device is not announced again at the level a user reads.
    ///
    /// The device comes and goes twice a second while it is away, and the warning that
    /// reports the outage is the line to read; an announcement per retry would bury it.
    #[test]
    fn a_retry_after_a_lost_device_is_not_announced_again() {
        let logs = Log::default();
        let mut opener = system(logs.clone());
        capture(&logs, || {
            opener.open().expect("the fake opens");
            opener.open().expect("the fake opens again");
        });
        let announced = logs
            .lines()
            .into_iter()
            .filter(|line| line.contains("opening the audio source"))
            .count();
        assert_eq!(
            announced, 1,
            "the second attempt is a retry, and the log says so once"
        );
    }

    #[test]
    fn the_setting_reads_as_lowercase_words() {
        #[derive(Deserialize)]
        struct Section {
            game_audio: GameAudioSource,
        }
        let parse = |v: &str| {
            serde_json::from_str::<Section>(&format!("{{\"game_audio\":\"{v}\"}}"))
                .map(|s| s.game_audio)
        };
        assert_eq!(parse("app").unwrap(), GameAudioSource::App);
        assert_eq!(parse("system").unwrap(), GameAudioSource::System);
        assert!(parse("discord").is_err());
        assert_eq!(
            serde_json::to_string(&GameAudioSource::App).unwrap(),
            r#""app""#
        );
        assert_eq!(
            serde_json::to_string(&GameAudioSource::System).unwrap(),
            r#""system""#
        );
    }
}
