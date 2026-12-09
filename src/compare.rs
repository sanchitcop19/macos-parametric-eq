//! Side-by-side listening: your sound against the original, or smart EQ on against off,
//! always at matched loudness, so neither wins for being louder. A blind test plays the two
//! as X and Y in a random order for a few rounds and counts which you preferred.

use crate::dsp::chain::ChainParams;
use crate::dsp::response::a_weighting_db;
use crate::state::EqState;

/// Rounds in a blind test.
pub const ROUNDS: u32 = 5;

/// What your sound is compared with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Against {
    /// No EQ at all.
    #[default]
    Original,
    /// Your EQ without smart EQ.
    SmartOff,
}

impl Against {
    pub fn label(self) -> &'static str {
        match self {
            Against::Original => "Original",
            Against::SmartOff => "Smart EQ off",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Blind {
    /// Rounds answered so far.
    pub round: u32,
    /// Times your sound was picked.
    pub picked_yours: u32,
    /// X is your sound this round.
    x_is_yours: bool,
    pub hearing_x: bool,
    seed: u64,
}

impl Blind {
    fn new(seed: u64) -> Blind {
        let mut blind = Blind {
            round: 0,
            picked_yours: 0,
            x_is_yours: false,
            hearing_x: true,
            seed: seed | 1,
        };
        blind.shuffle();
        blind
    }

    /// xorshift64: plenty for hiding which side is which.
    fn shuffle(&mut self) {
        let mut x = self.seed;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.seed = x;
        self.x_is_yours = x & 1 == 1;
        self.hearing_x = true;
    }

    pub fn done(&self) -> bool {
        self.round >= ROUNDS
    }

    /// Records a preference for X or Y and starts the next round.
    pub fn pick(&mut self, x: bool) {
        if self.done() {
            return;
        }
        if x == self.x_is_yours {
            self.picked_yours += 1;
        }
        self.round += 1;
        self.shuffle();
    }
}

/// A comparison in progress.
#[derive(Clone, Debug, PartialEq)]
pub struct Compare {
    pub against: Against,
    /// The other side is playing instead of yours.
    pub hearing_other: bool,
    pub blind: Option<Blind>,
}

impl Compare {
    pub fn new(against: Against) -> Compare {
        Compare { against, hearing_other: false, blind: None }
    }

    pub fn start_blind(&mut self, seed: u64) {
        self.blind = Some(Blind::new(seed));
    }

    /// Your sound is the one playing.
    pub fn hearing_yours(&self) -> bool {
        match &self.blind {
            Some(blind) if !blind.done() => blind.hearing_x == blind.x_is_yours,
            _ => !self.hearing_other,
        }
    }

    /// What the audio thread should play. `yours` is the full chain as it is now, with smart
    /// EQ if it is on; `without_smart` the same without it. The louder side is turned down
    /// to the quieter's level.
    pub fn params(
        &self,
        current: &EqState,
        yours: ChainParams,
        without_smart: ChainParams,
        sample_rate: f64,
    ) -> ChainParams {
        let other = match self.against {
            Against::Original => {
                let flat = EqState {
                    bypass: current.bypass,
                    clip_protection: current.clip_protection,
                    sweep: current.sweep,
                    bands: Vec::new(),
                    ..EqState::default()
                };
                // Crossfeed and loudness compensation stay on both sides, so only the EQ
                // differs.
                ChainParams {
                    loudness: yours.loudness,
                    crossfeed: yours.crossfeed,
                    ..ChainParams::from_state(&flat, sample_rate)
                }
            }
            Against::SmartOff => without_smart,
        };
        let (a, b) = (loudness_db(&yours, sample_rate), loudness_db(&other, sample_rate));
        let target = a.min(b);
        if self.hearing_yours() {
            yours.trimmed(target - a)
        } else {
            other.trimmed(target - b)
        }
    }
}

/// How much louder or quieter a chain makes music overall, in dB, the way
/// [`crate::dsp::response::loudness_db`] measures a state: A-weighted, equal weight per
/// octave, preamp and balance included.
pub fn loudness_db(params: &ChainParams, sample_rate: f64) -> f32 {
    let (mut sum, mut weights) = (0.0, 0.0);
    for k in 0..=60 {
        let freq = (20.0 * 2f64.powf(k as f64 / 6.0)).min(20_000.0);
        if freq >= sample_rate / 2.0 {
            break;
        }
        let weight = 10f64.powf(a_weighting_db(freq) / 10.0);
        sum += weight * 10f64.powf(params.stages.magnitude_db(freq, sample_rate) / 10.0);
        weights += weight;
    }
    let gain = (params.gain[0] * params.gain[0] + params.gain[1] * params.gain[1]) / 2.0;
    // The gains carry the preamp and the balance.
    let db = 10.0 * (sum / weights).log10() + 10.0 * gain.log10();
    if db.is_finite() { db as f32 } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::response;
    use crate::state::{Band, FilterKind};

    const FS: f64 = 48_000.0;

    fn boosted() -> EqState {
        let mut band = Band::new(FilterKind::LowShelf, 120.0);
        band.gain_db = 6.0;
        band.q = 0.7;
        EqState { bands: vec![band], ..EqState::default() }
    }

    #[test]
    fn loudness_matches_the_state_measure() {
        let state = boosted();
        let a = loudness_db(&ChainParams::from_state(&state, FS), FS);
        let b = response::loudness_db(&state, FS);
        assert!((a - b).abs() < 0.01, "{a} {b}");
    }

    #[test]
    fn yours_and_the_original_play_at_the_same_loudness() {
        let state = boosted();
        let yours = ChainParams::from_state(&state, FS);
        let mut compare = Compare::new(Against::Original);
        let played_yours = compare.params(&state, yours, yours, FS);
        compare.hearing_other = true;
        let played_original = compare.params(&state, yours, yours, FS);
        let (y, o) = (loudness_db(&played_yours, FS), loudness_db(&played_original, FS));
        assert!((y - o).abs() < 0.01, "{y} {o}");
        // The original is flat and the quieter, so it is left as it is.
        assert!(o.abs() < 0.01 && played_original.stages.magnitude_db(100.0, FS).abs() < 1e-9);
    }

    #[test]
    fn smart_off_plays_your_eq_without_smart_eq() {
        let state = boosted();
        let without = ChainParams::from_state(&state, FS);
        let yours = without.with_smart(&crate::smart::HEAVY, FS);
        let mut compare = Compare::new(Against::SmartOff);
        compare.hearing_other = true;
        assert_eq!(compare.params(&state, yours, without, FS).stages, without.stages);
        compare.hearing_other = false;
        assert_eq!(compare.params(&state, yours, without, FS).stages, yours.stages);
    }

    #[test]
    fn a_blind_test_counts_picks_of_your_sound() {
        let mut compare = Compare::new(Against::Original);
        compare.start_blind(42);
        let mut yours_was_x = Vec::new();
        while !compare.blind.as_ref().unwrap().done() {
            let blind = compare.blind.as_mut().unwrap();
            blind.hearing_x = true;
            let x_is_yours = blind.x_is_yours;
            assert_eq!(compare.hearing_yours(), x_is_yours);
            yours_was_x.push(x_is_yours);
            // Always pick the side that is yours.
            compare.blind.as_mut().unwrap().pick(x_is_yours);
        }
        let blind = compare.blind.as_ref().unwrap();
        assert_eq!((blind.round, blind.picked_yours), (ROUNDS, ROUNDS));
        assert!(yours_was_x.contains(&true) && yours_was_x.contains(&false), "{yours_was_x:?}");
        // Finished, it plays your sound again.
        assert!(compare.hearing_yours());
    }
}
