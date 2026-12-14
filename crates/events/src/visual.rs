//! Candidate moments from repeated, fixed-position indicators in saved video.
//! There is no capture source here. The caller supplies small greyscale crops at
//! a fixed cadence, one independent detector per user-selected indicator.

/// Two matching frames confirm a cue. Two low frames rearm it, even at the
/// beginning of a recording, so a permanent HUD element isn't an event.
pub const SAMPLE_MS: u64 = 250;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Match {
    pub offset_ms: u64,
    /// Normalised visual similarity, not a probability.
    pub confidence: u8,
}

pub struct Detector {
    sample: Vec<u8>,
    threshold: u8,
    cooldown_ms: u64,
    armed: bool,
    was_low: bool,
    pending: Option<Match>,
    next_allowed_ms: u64,
}

impl Detector {
    pub fn new(sample: Vec<u8>, threshold: u8, cooldown_ms: u64) -> Result<Self, &'static str> {
        if !(65..=99).contains(&threshold) || !(500..=60_000).contains(&cooldown_ms) {
            return Err("Choose a similarity of 65–99 and a cooldown of 0.5–60 seconds.");
        }
        if !(16..=4096).contains(&sample.len()) || similarity(&sample, &sample) == 0 {
            return Err(
                "Choose a tighter area containing a distinct, high-contrast symbol or word.",
            );
        }
        Ok(Self {
            sample,
            threshold,
            cooldown_ms,
            armed: false,
            was_low: false,
            pending: None,
            next_allowed_ms: 0,
        })
    }

    /// `offset_ms` is media time, not the time the decoder delivered the frame.
    /// A cue that returns during cooldown stays suppressed until it clears.
    pub fn observe(&mut self, offset_ms: u64, crop: &[u8]) -> Option<Match> {
        let confidence = similarity(&self.sample, crop);
        if !self.armed {
            let low = confidence < self.threshold - 5;
            self.armed = self.was_low && low;
            self.was_low = low;
            return None;
        }
        if confidence < self.threshold {
            self.pending = None;
            return None;
        }
        let Some(first) = self.pending.take() else {
            self.pending = Some(Match {
                offset_ms,
                confidence,
            });
            return None;
        };
        self.armed = false;
        self.was_low = false;
        if first.offset_ms < self.next_allowed_ms {
            return None;
        }
        self.next_allowed_ms = first.offset_ms.saturating_add(self.cooldown_ms);
        Some(Match {
            offset_ms: first.offset_ms,
            confidence: first.confidence.min(confidence),
        })
    }
}

/// Zero-mean normalised cross-correlation tolerates lighting changes. Require
/// at least ten luma levels of standard deviation on *both* sides, otherwise
/// a nearly blank patch with a little codec noise can score as a perfect cue.
fn similarity(a: &[u8], b: &[u8]) -> u8 {
    if a.len() != b.len() || a.is_empty() {
        return 0;
    }
    let (mut x, mut y, mut xx, mut yy, mut xy) = (0., 0., 0., 0., 0.);
    for (&left, &right) in a.iter().zip(b) {
        let (l, r) = (f64::from(left), f64::from(right));
        x += l;
        y += r;
        xx += l * l;
        yy += r * r;
        xy += l * r;
    }
    let n = a.len() as f64;
    let vx = n * xx - x * x;
    let vy = n * yy - y * y;
    if vx.min(vy) < 100. * n * n {
        return 0;
    }
    let score = (n * xy - x * y) / (vx * vy).sqrt();
    (score.clamp(0., 1.) * 100.).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    const ICON: [u8; 16] = [
        20, 200, 200, 20, 200, 20, 20, 200, 200, 20, 20, 200, 20, 200, 200, 20,
    ];

    #[test]
    fn preserves_shape_through_lighting_changes_but_refuses_blanks_and_inversions() {
        assert_eq!(similarity(&ICON, &ICON.map(|v| v / 2 + 70)), 100);
        assert_eq!(similarity(&ICON, &ICON.map(|v| 255 - v)), 0);
        assert_eq!(similarity(&ICON, &ICON.map(|v| v / 20)), 0);
        assert_eq!(similarity(&ICON, &[0; 8]), 0);
        assert!(Detector::new(vec![77; 16], 80, 1_000).is_err());
        assert!(Detector::new(ICON.to_vec(), 64, 1_000).is_err());
        assert!(Detector::new(ICON.to_vec(), 90, 0).is_err());
    }

    fn hits(sequence: &[u8]) -> Vec<u64> {
        let mut detector = Detector::new(ICON.to_vec(), 85, 2_000).unwrap();
        sequence
            .iter()
            .enumerate()
            .filter_map(|(i, present)| {
                let crop = if *present == b'+' { &ICON } else { &[0; 16] };
                detector
                    .observe(i as u64 * SAMPLE_MS, crop)
                    .map(|h| h.offset_ms)
            })
            .collect()
    }

    #[test]
    fn requires_a_rising_edge_and_confirms_it_at_the_first_frame() {
        assert!(hits(b"++++++++++++").is_empty());
        assert!(hits(b"---+---+---").is_empty());
        assert_eq!(hits(b"--++-++++++++--++"), [500, 3_750]);
    }

    #[test]
    fn a_reappearance_during_cooldown_does_not_trigger_late() {
        assert_eq!(hits(b"--++--++++++++++++--++"), [500, 5_000]);
    }
}
