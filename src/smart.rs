//! Smart EQ: a gentle tone balance worked out from the music as it plays.
//!
//! It is an estimate, not a measurement of what any song "should" sound like. It listens
//! to how each song spreads its energy across five regions, compares that with the
//! average of everything you have played, and nudges each region part of the way back
//! towards that average: a thin, bright master gets a little warmth, a muddy one a little
//! clarity. A song is told apart from the next by the silence between them; on a gapless
//! album it simply follows the music over the last few seconds. Changes glide at a decibel
//! a second at most, so they are not heard as jumps.
//!
//! The "Heavy & prog" tuning adds a fixed starting point on top, for dense guitar music:
//! a little more kick and bass, less low-mid mud and less upper-mid harshness.

use crate::dsp::analyzer::{BANDS, PERIOD_SECONDS, Reading};
use crate::dsp::biquad::Coeffs;
use crate::state::FilterKind;
use serde::{Deserialize, Serialize};

/// The filters smart EQ adds, one for each region the analyzer measures.
pub const FILTERS: usize = BANDS;
const KINDS: [FilterKind; FILTERS] = [
    FilterKind::LowShelf,
    FilterKind::Peak,
    FilterKind::Peak,
    FilterKind::Peak,
    FilterKind::HighShelf,
];
const FREQS: [f64; FILTERS] = [120.0, 300.0, 1_000.0, 3_200.0, 6_500.0];
const QS: [f64; FILTERS] = [0.7, 1.0, 0.8, 1.0, 0.7];

/// The heavy & prog tuning, in dB for each region.
pub const HEAVY: [f32; FILTERS] = [1.5, -1.0, 0.0, -1.0, -0.5];

/// Quieter than this, in dBFS, is a gap between songs rather than music.
const SILENCE_DB: f32 = -50.0;
/// A gap this long ends a song.
const GAP_SECONDS: f32 = 0.6;
/// A song is followed over roughly this much of its recent past.
const SONG_SECONDS: f32 = 12.0;
/// Seconds of a song heard before its balance is trusted.
const SONG_MIN_SECONDS: f32 = 3.0;
/// The average of your music settles over roughly this much listening.
const LIBRARY_SECONDS: f32 = 3.0 * 3600.0;
/// Listening needed before the average is trusted.
const LIBRARY_MIN_SECONDS: f32 = 60.0;
/// How much of the difference from the average is made up, unless the user changes it.
pub const DEFAULT_STRENGTH: f32 = 0.6;
/// The range the strength can be set in.
pub const STRENGTH_RANGE: std::ops::RangeInclusive<f32> = 0.2..=1.0;
/// No region moves further than this, in dB, for each unit of strength: 3 dB by default.
const MAX_CORRECTION_DB_PER_STRENGTH: f32 = 5.0;
/// Fastest change, in dB a second.
const GLIDE_DB_PER_SECOND: f32 = 1.0;

/// What smart EQ has learned about your music, kept between launches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Library {
    /// Average share of the energy in each region, in dB relative to the whole.
    pub balance: [f32; BANDS],
    /// Seconds of music it has heard.
    pub seconds: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SmartSettings {
    /// Each song is balanced as it plays.
    #[serde(default)]
    pub enabled: bool,
    /// The heavy & prog tuning is added.
    #[serde(default)]
    pub heavy: bool,
    /// How much of the difference from your usual sound is made up, within
    /// [`STRENGTH_RANGE`]. More makes songs sound more alike; less keeps each one's character.
    #[serde(default = "default_strength")]
    pub strength: f32,
    #[serde(default)]
    pub library: Library,
}

fn default_strength() -> f32 {
    DEFAULT_STRENGTH
}

impl Default for SmartSettings {
    fn default() -> Self {
        SmartSettings { enabled: false, heavy: false, strength: DEFAULT_STRENGTH, library: Library::default() }
    }
}

impl SmartSettings {
    pub fn active(&self) -> bool {
        self.enabled || self.heavy
    }
}

/// The part that follows the song playing now. Not saved.
#[derive(Clone, Debug, Default)]
pub struct Smart {
    song: [f32; BANDS],
    song_seconds: f32,
    quiet_seconds: f32,
    /// Gains being played now, in dB.
    pub gains: [f32; FILTERS],
}

/// Each region's share of the energy, in dB, or None for silence.
fn balance(reading: &Reading) -> Option<[f32; BANDS]> {
    let total = reading.total;
    if !total.is_finite() || 10.0 * total.max(1e-30).log10() <= SILENCE_DB {
        return None;
    }
    Some(reading.bands.map(|b| 10.0 * (b.max(1e-30) / total).log10()))
}

impl Smart {
    /// Takes in one reading of the music. Learns into `library` only while smart EQ is on.
    pub fn hear(&mut self, reading: &Reading, library: &mut Library) {
        let step = PERIOD_SECONDS as f32;
        let Some(now) = balance(reading) else {
            self.quiet_seconds += step;
            if self.quiet_seconds >= GAP_SECONDS {
                self.song_seconds = 0.0;
            }
            return;
        };
        self.quiet_seconds = 0.0;
        // A running mean until the window is full, then an exponential average.
        self.song_seconds += step;
        let k = step / self.song_seconds.min(SONG_SECONDS);
        for (s, n) in self.song.iter_mut().zip(now) {
            *s += (n - *s) * k;
        }
        library.seconds += step;
        let k = step / library.seconds.min(LIBRARY_SECONDS);
        for (l, n) in library.balance.iter_mut().zip(now) {
            *l += (n - *l) * k;
        }
    }

    /// The gains to aim for, or None while there is not enough to go on yet.
    pub fn target(&self, settings: &SmartSettings) -> Option<[f32; FILTERS]> {
        let taste = if settings.heavy { HEAVY } else { [0.0; FILTERS] };
        if !settings.enabled {
            return Some(taste);
        }
        let library = &settings.library;
        if self.song_seconds < SONG_MIN_SECONDS || library.seconds < LIBRARY_MIN_SECONDS {
            return None;
        }
        let strength = settings.strength.clamp(*STRENGTH_RANGE.start(), *STRENGTH_RANGE.end());
        let most = MAX_CORRECTION_DB_PER_STRENGTH * strength;
        let mut correction: [f32; FILTERS] =
            std::array::from_fn(|i| strength * (library.balance[i] - self.song[i]));
        // Only the balance between regions changes, not the overall level.
        let mean = correction.iter().sum::<f32>() / FILTERS as f32;
        correction = correction.map(|c| (c - mean).clamp(-most, most));
        Some(std::array::from_fn(|i| taste[i] + correction[i]))
    }

    /// Moves the gains towards the target over `seconds`. Returns true if they changed.
    pub fn glide(&mut self, settings: &SmartSettings, seconds: f32) -> bool {
        let Some(target) = self.target(settings) else {
            return false;
        };
        let most = GLIDE_DB_PER_SECOND * seconds.max(0.0);
        let mut changed = false;
        for (gain, target) in self.gains.iter_mut().zip(target) {
            let next = *gain + (target - *gain).clamp(-most, most);
            if (next - *gain).abs() > 1e-4 {
                *gain = next;
                changed = true;
            }
        }
        changed
    }
}

/// The filters for `gains`, and how far to turn the whole signal down so a boost does not
/// push loud music into the limiter.
pub fn filters(gains: &[f32; FILTERS], sample_rate: f64) -> ([Coeffs; FILTERS], f32) {
    let coeffs = std::array::from_fn(|i| {
        if gains[i] == 0.0 {
            Coeffs::IDENTITY
        } else {
            Coeffs::design(KINDS[i], FREQS[i], gains[i] as f64, QS[i], sample_rate)
        }
    });
    let boost = gains.iter().fold(0f32, |m, &g| m.max(g));
    (coeffs, -boost)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reading whose regions have these shares of the energy, in dB.
    fn reading(shares: [f32; BANDS], level_db: f32) -> Reading {
        let total = 10f32.powf(level_db / 10.0);
        Reading {
            bands: shares.map(|s| total * 10f32.powf(s / 10.0)),
            total,
        }
    }

    fn play(smart: &mut Smart, library: &mut Library, shares: [f32; BANDS], seconds: f32) {
        for _ in 0..(seconds / PERIOD_SECONDS as f32).round() as usize {
            smart.hear(&reading(shares, -12.0), library);
        }
    }

    const TYPICAL: [f32; BANDS] = [-4.0, -6.0, -8.0, -12.0, -18.0];

    #[test]
    fn a_bright_song_is_warmed_towards_your_average() {
        let mut settings = SmartSettings { enabled: true, ..SmartSettings::default() };
        let mut smart = Smart::default();
        play(&mut smart, &mut settings.library, TYPICAL, 600.0);
        assert_eq!(smart.target(&settings).map(|t| t.map(|g| g.abs() < 0.01)), Some([true; 5]));

        // Silence, then a thin, bright song.
        play(&mut smart, &mut settings.library, [-60.0; 5], 0.0);
        for _ in 0..10 {
            smart.hear(&reading(TYPICAL, -90.0), &mut settings.library);
        }
        let bright = [-9.0, -7.0, -8.0, -9.0, -12.0];
        play(&mut smart, &mut settings.library, bright, 2.0);
        assert_eq!(smart.target(&settings), None, "too early to judge");
        play(&mut smart, &mut settings.library, bright, 20.0);
        let target = smart.target(&settings).unwrap();
        assert!(target[0] > 1.0 && target[4] < -1.0, "{target:?}");
        assert!(target.iter().all(|g| g.abs() <= MAX_CORRECTION_DB_PER_STRENGTH * DEFAULT_STRENGTH + 1e-4));
        assert!(target.iter().sum::<f32>().abs() < 0.5, "overall level kept: {target:?}");
    }

    #[test]
    fn nothing_changes_until_enough_music_was_heard() {
        let mut settings = SmartSettings { enabled: true, ..SmartSettings::default() };
        let mut smart = Smart::default();
        play(&mut smart, &mut settings.library, TYPICAL, 30.0);
        assert!(!smart.glide(&settings, 1.0));
        assert_eq!(smart.gains, [0.0; FILTERS]);
    }

    #[test]
    fn gains_glide_at_a_decibel_a_second() {
        let settings = SmartSettings { heavy: true, ..SmartSettings::default() };
        let mut smart = Smart::default();
        assert!(smart.glide(&settings, 0.5));
        assert_eq!(smart.gains, [0.5, -0.5, 0.0, -0.5, -0.5]);
        for _ in 0..10 {
            smart.glide(&settings, 0.5);
        }
        assert_eq!(smart.gains, HEAVY);
        assert!(!smart.glide(&settings, 0.5));
    }

    #[test]
    fn boosts_turn_the_whole_signal_down() {
        let (coeffs, trim) = filters(&HEAVY, 48_000.0);
        assert_eq!(trim, -1.5);
        assert_eq!(coeffs[2], Coeffs::IDENTITY);
        let low = coeffs[0].magnitude_db(30.0, 48_000.0);
        assert!((low - 1.5).abs() < 0.1, "{low}");
        assert_eq!(filters(&[0.0; FILTERS], 48_000.0).1, 0.0);
    }

    #[test]
    fn old_settings_files_load_with_smart_eq_off() {
        let settings: SmartSettings = serde_json::from_str("{}").unwrap();
        assert!(!settings.active());
        assert_eq!(settings.strength, DEFAULT_STRENGTH);
    }

    #[test]
    fn a_stronger_song_fix_moves_further() {
        let mut settings = SmartSettings { enabled: true, ..SmartSettings::default() };
        let mut smart = Smart::default();
        play(&mut smart, &mut settings.library, TYPICAL, 600.0);
        play(&mut smart, &mut settings.library, [-9.0, -7.0, -8.0, -9.0, -12.0], 20.0);
        let at = |strength| {
            let settings = SmartSettings { strength, ..settings };
            smart.target(&settings).unwrap()[0]
        };
        assert!(at(0.2) > 0.0);
        assert!(at(0.2) < at(DEFAULT_STRENGTH) && at(DEFAULT_STRENGTH) < at(1.0));
        assert!(at(1.0) <= MAX_CORRECTION_DB_PER_STRENGTH + 1e-4);
    }
}
