//! Interactive Windows check for the two real process-loopback inputs.
//!
//! `cargo run --locked -p replayed-capture --example process_audio -- --play-test-tones`
//! plays two quiet tones for two seconds from **sibling** processes. Each track must
//! contain its own tone while rejecting the other. The only capture targets are
//! these children. No desktop, endpoint or microphone capture, no audio written.
//! Run in a logged-on session with audio playback available.

#[cfg(any(windows, test))]
mod measurement {
    use anyhow::{ensure, Result};
    use replayed_capture::{AudioBuffer, AudioFormat};
    use std::{collections::BTreeSet, f64::consts::TAU};

    pub const TONES: [u32; 2] = [500, 1300];
    const RATE: u32 = 48_000;
    const FRAMES: usize = RATE as usize / 100;

    /// A two-second mono PCM wave. Ramp both ends over 10 ms to avoid clicks.
    pub fn wave(hz: u32) -> Vec<u8> {
        let frames = RATE * 2;
        let size = frames * 2;
        let mut bytes = Vec::with_capacity(44 + size as usize);
        bytes.extend(b"RIFF");
        bytes.extend((36 + size).to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16_u32.to_le_bytes());
        bytes.extend(1_u16.to_le_bytes()); // signed PCM
        bytes.extend(1_u16.to_le_bytes()); // channels
        bytes.extend(RATE.to_le_bytes());
        bytes.extend((RATE * 2).to_le_bytes());
        bytes.extend(2_u16.to_le_bytes()); // block alignment
        bytes.extend(16_u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend(size.to_le_bytes());
        for i in 0..frames {
            let gain = i.min(frames - 1 - i).min(FRAMES as u32) as f64 / FRAMES as f64;
            let phase = TAU * f64::from(hz) * f64::from(i) / f64::from(RATE);
            bytes.extend(((1024.0 * gain * phase.sin()).round() as i16).to_le_bytes());
        }
        bytes
    }

    /// Squared peak amplitude in each channel. Both frequencies complete an integer
    /// number of cycles per 10 ms block, so they are orthogonal at any starting phase.
    fn power(block: &AudioBuffer, hz: u32) -> [f64; 2] {
        let mut bins = [(0.0, 0.0); 2];
        for (i, frame) in block.data.as_chunks::<4>().0.iter().enumerate() {
            let (sin, cos) = (TAU * f64::from(hz) * i as f64 / f64::from(RATE)).sin_cos();
            for ((x, y), sample) in bins.iter_mut().zip(frame.as_chunks::<2>().0) {
                let value = f64::from(i16::from_le_bytes(*sample));
                *x += value * sin;
                *y += value * cos;
            }
        }
        bins.map(|(x, y)| (x * x + y * y) * (2.0 / FRAMES as f64).powi(2))
    }

    #[derive(Default)]
    pub struct Track {
        heard: BTreeSet<u128>,
        wanted: [f64; 2],
        other: [f64; 2],
    }

    impl Track {
        pub fn observe(&mut self, input: usize, block: &AudioBuffer) -> Result<()> {
            ensure!(
                block.format == AudioFormat::default()
                    && block.frames == FRAMES
                    && block.data.len() == FRAMES * 4,
                "expected 10 ms of 48 kHz stereo s16"
            );
            let wanted = power(block, TONES[input]);
            let other = power(block, TONES[1 - input]);
            // Require both channels above approximately −60 dBFS.
            if wanted.iter().all(|&p| p >= 32.0 * 32.0) {
                self.heard.insert(block.pts.as_millis() / 10);
            }
            for ch in 0..2 {
                self.wanted[ch] += wanted[ch];
                self.other[ch] += other[ch];
            }
            Ok(())
        }
    }

    pub fn check(tracks: &[Track; 2]) -> Result<()> {
        let overlap = tracks[0].heard.intersection(&tracks[1].heard).count() * 10;
        println!("Simultaneous stereo tones: {overlap} ms");
        for (index, track) in tracks.iter().enumerate() {
            println!(
                "{} Hz: {} ms audible, wanted energy {:?}, other energy {:?}",
                TONES[index],
                track.heard.len() * 10,
                track.wanted,
                track.other
            );
        }
        ensure!(overlap >= 1000, "missing or non-overlapping test tones");
        for (index, track) in tracks.iter().enumerate() {
            for ch in 0..2 {
                ensure!(
                    track.other[ch] * 1000.0 <= track.wanted[ch],
                    "input {} channel {} has less than 30 dB of separation",
                    index + 1,
                    ch + 1
                );
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    use anyhow::{ensure, Context};
    use measurement::{check, wave, Track, TONES};
    use replayed_capture::{platform, AudioFormat, GameAudioSource};
    use std::{
        io::{Read, Write},
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    use windows::core::PCSTR;
    use windows::Win32::Media::Audio::{PlaySoundA, SND_MEMORY, SND_NODEFAULT, SND_SYNC};

    let arg = std::env::args()
        .nth(1)
        .context("pass --play-test-tones to run")?;
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(12));
        eprintln!("process audio check timed out");
        std::process::exit(124);
    });
    if arg == "--tone-a" || arg == "--tone-b" {
        let bytes = wave(TONES[usize::from(arg == "--tone-b")]);
        let mut cue = [0];
        std::io::stdin().read_exact(&mut cue)?;
        ensure!(cue == [1], "invalid cue");
        // SAFETY: SND_MEMORY selects the complete in-memory WAVE above. SND_SYNC
        // keeps the bytes alive until playback finishes. No fallback sound.
        let played = unsafe {
            PlaySoundA(
                PCSTR(bytes.as_ptr()),
                None,
                SND_MEMORY | SND_SYNC | SND_NODEFAULT,
            )
        }
        .as_bool();
        // Keep this PID alive until the parent stops both streams and closes
        // the private pipe, including during the quiet tail after playback.
        ensure!(std::io::stdin().read(&mut cue)? == 0, "unexpected cue");
        ensure!(played, "unable to play the test tone");
        return Ok(());
    }
    ensure!(arg == "--play-test-tones", "expected --play-test-tones");
    let exe = std::env::current_exe()?;
    let spawn = |arg| Command::new(&exe).arg(arg).stdin(Stdio::piped()).spawn();
    let mut children = [spawn("--tone-a")?, spawn("--tone-b")?];
    let [game_pid, app_pid] = children.each_ref().map(std::process::Child::id);
    let mut sources = [
        platform::game_audio_backend(
            AudioFormat::default(),
            GameAudioSource::App,
            Box::new(move || Some(game_pid)),
            "",
        )?,
        platform::isolated_audio_backend(Box::new(move || Some(app_pid)))?,
    ];
    for source in &mut sources {
        source.start()?;
        // Isolated inputs activate on their first poll.
        source.next_buffer(Duration::from_millis(500))?;
    }
    for child in &mut children {
        child
            .stdin
            .as_mut()
            .context("missing cue pipe")?
            .write_all(&[1])?;
    }
    let mut tracks = [Track::default(), Track::default()];
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        for (idx, source) in sources.iter_mut().enumerate() {
            if let Some(block) = source.next_buffer(Duration::from_millis(15))? {
                tracks[idx].observe(idx, &block)?;
            }
        }
    }
    for source in &mut sources {
        source.stop()?;
    }
    for child in &mut children {
        drop(child.stdin.take());
        ensure!(child.wait()?.success(), "test playback failed");
    }
    check(&tracks)?;
    println!("PASS: game and application inputs isolated both test sounds");
    Ok(())
}

#[cfg(not(windows))]
fn main() -> anyhow::Result<()> {
    anyhow::bail!("this test requires an interactive Windows audio session")
}

#[cfg(test)]
mod tests {
    use super::measurement::{check, wave, Track, TONES};
    use replayed_capture::{AudioBuffer, AudioFormat};
    use std::time::Duration;

    #[test]
    fn both_live_inputs_and_separation_in_each_channel_are_required() {
        let mut clean = [Track::default(), Track::default()];
        let mut mixed = Track::default();
        for (idx, hz) in TONES.into_iter().enumerate() {
            let tone = wave(hz);
            assert_eq!(tone.len(), 44 + 48_000 * 4);
            for (i, mono) in tone[44..].as_chunks::<960>().0.iter().enumerate() {
                let mut block = AudioBuffer {
                    data: mono
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .flat_map(|&[a, b]| [a, b, a, b])
                        .collect(),
                    frames: 480,
                    pts: Duration::from_millis(10 * i as u64),
                    format: AudioFormat::default(),
                };
                clean[idx].observe(idx, &block).unwrap();
                // Simulate leaking the second source into the first's right channel.
                if idx == 1 {
                    for frame in block.data.as_chunks_mut::<4>().0 {
                        frame[0..2].fill(0);
                    }
                }
                mixed.observe(0, &block).unwrap();
            }
        }
        assert!(check(&clean).is_ok());
        let [first, second] = clean;
        assert!(check(&[first, Track::default()]).is_err());
        assert!(check(&[mixed, second]).is_err());
    }
}
