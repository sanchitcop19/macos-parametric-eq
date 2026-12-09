//! Headphone crossfeed and loudness compensation: global effects that sit after the curve,
//! whichever preset or output is in use.

use super::biquad::Coeffs;
use super::crossfeed::Bs2b;
use crate::state::FilterKind;
use serde::{Deserialize, Serialize};

/// How strongly each ear hears the other channel, as bs2b's three settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Crossfeed {
    #[default]
    Off,
    Light,
    Medium,
    Strong,
}

impl Crossfeed {
    pub const ALL: [Crossfeed; 4] = [Crossfeed::Off, Crossfeed::Light, Crossfeed::Medium, Crossfeed::Strong];

    pub fn label(self) -> &'static str {
        match self {
            Crossfeed::Off => "Off",
            Crossfeed::Light => "Light",
            Crossfeed::Medium => "Medium",
            Crossfeed::Strong => "Strong",
        }
    }

    pub fn filters(self, sample_rate: f64) -> Option<Bs2b> {
        let (cut_hz, feed_db) = match self {
            Crossfeed::Off => return None,
            Crossfeed::Light => (700.0, 4.5),
            Crossfeed::Medium => (700.0, 6.0),
            Crossfeed::Strong => (650.0, 9.5),
        };
        Some(Bs2b::new(cut_hz, feed_db, sample_rate))
    }
}

/// The global effects, as saved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Effects {
    #[serde(default)]
    pub crossfeed: Crossfeed,
    /// Lift bass and treble as the system volume goes down, as the ear hears both less
    /// at low levels (equal-loudness contours).
    #[serde(default)]
    pub loudness: bool,
}

const LOUDNESS_BASS_HZ: f64 = 70.0;
const LOUDNESS_TREBLE_HZ: f64 = 3_500.0;
/// At or above this system volume, in dB, nothing is lifted.
const LOUDNESS_REFERENCE_DB: f32 = -10.0;
/// How far under the reference the full lift is reached.
const LOUDNESS_RANGE_DB: f32 = 30.0;
const LOUDNESS_MAX_BASS_DB: f32 = 9.0;
const LOUDNESS_MAX_TREBLE_DB: f32 = 4.0;

/// The bass and treble lift, in dB, for a system volume of `volume_db`.
pub fn loudness_db(volume_db: f32) -> (f32, f32) {
    let quietness = ((LOUDNESS_REFERENCE_DB - volume_db) / LOUDNESS_RANGE_DB).clamp(0.0, 1.0);
    // Rounded to a tenth of a dB so tiny volume steps do not resend the filters.
    let round = |db: f32| (db * 10.0).round() / 10.0;
    (round(quietness * LOUDNESS_MAX_BASS_DB), round(quietness * LOUDNESS_MAX_TREBLE_DB))
}

/// The two shelves loudness runs, identity when it is off or the volume is unknown.
pub fn loudness_filters(on: bool, volume_db: Option<f32>, sample_rate: f64) -> [Coeffs; 2] {
    let Some(volume_db) = volume_db.filter(|_| on) else {
        return [Coeffs::IDENTITY; 2];
    };
    let (bass, treble) = loudness_db(volume_db);
    let shelf = |kind, freq, db: f32| {
        if db == 0.0 { Coeffs::IDENTITY } else { Coeffs::design(kind, freq, db as f64, 0.707, sample_rate) }
    };
    [
        shelf(FilterKind::LowShelf, LOUDNESS_BASS_HZ, bass),
        shelf(FilterKind::HighShelf, LOUDNESS_TREBLE_HZ, treble),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loudness_lifts_more_as_the_volume_drops() {
        assert_eq!(loudness_db(0.0), (0.0, 0.0));
        assert_eq!(loudness_db(-10.0), (0.0, 0.0));
        let (bass, treble) = loudness_db(-25.0);
        assert!((bass - 4.5).abs() < 0.01 && (treble - 2.0).abs() < 0.01, "{bass} {treble}");
        assert_eq!(loudness_db(-90.0), (9.0, 4.0));
    }

    #[test]
    fn loudness_is_flat_when_off_or_loud() {
        assert_eq!(loudness_filters(false, Some(-40.0), 48_000.0), [Coeffs::IDENTITY; 2]);
        assert_eq!(loudness_filters(true, None, 48_000.0), [Coeffs::IDENTITY; 2]);
        assert_eq!(loudness_filters(true, Some(-3.0), 48_000.0), [Coeffs::IDENTITY; 2]);
        let [bass, treble] = loudness_filters(true, Some(-40.0), 48_000.0);
        assert!((bass.magnitude_db(20.0, 48_000.0) - 9.0).abs() < 0.5);
        assert!((treble.magnitude_db(16_000.0, 48_000.0) - 4.0).abs() < 0.5);
        assert!(bass.magnitude_db(1_000.0, 48_000.0).abs() < 0.3);
    }

    #[test]
    fn old_settings_load_with_effects_off() {
        let effects: Effects = serde_json::from_str("{}").unwrap();
        assert_eq!(effects, Effects::default());
        let effects: Effects = serde_json::from_str(r#"{"crossfeed":"Medium","loudness":true}"#).unwrap();
        assert_eq!(effects.crossfeed, Crossfeed::Medium);
    }
}
