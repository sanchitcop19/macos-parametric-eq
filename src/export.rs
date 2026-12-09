//! Writes the current sound as an Equalizer APO configuration, the format AutoEq, Peace,
//! Wavelet and most other equalizers read, so a curve made here can be used elsewhere.

use crate::dsp::stages::{BASS_HZ, Stages, TREBLE_HZ};
use crate::state::{EqState, FilterKind, Mode};
use std::fmt::Write;

/// Points of a graphic curve, from 20 Hz to 20 kHz: about 1/12 octave apart.
const GRAPHIC_POINTS: usize = 121;
const RATE: f64 = 48_000.0;

fn kind(kind: FilterKind) -> &'static str {
    match kind {
        FilterKind::Peak => "PK",
        FilterKind::LowShelf => "LSC",
        FilterKind::HighShelf => "HSC",
        FilterKind::LowPass => "LPQ",
        FilterKind::HighPass => "HPQ",
    }
}

/// Up to two decimals, without trailing zeros: 1.5, 0.71, 100.
fn num(value: f32) -> String {
    let text = format!("{:.2}", value);
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" { "0".into() } else { text.into() }
}

/// The configuration for `state`. Parametric bands become filters, as do bass and treble;
/// graphic sliders become a GraphicEQ line of the whole curve. Balance has no equivalent
/// that other equalizers share, so it is noted and left out.
pub fn equalizer_apo(state: &EqState, name: &str) -> String {
    let mut out = String::new();
    // Writing to a String cannot fail.
    _ = writeln!(out, "# {name}, exported from EQ");
    if state.balance != 0.0 {
        _ = writeln!(out, "# Balance is not included");
    }
    _ = writeln!(out, "Preamp: {} dB", num(state.preamp_db));
    match state.mode {
        Mode::Parametric => {
            let tone = [
                (FilterKind::LowShelf, BASS_HZ as f32, state.bass_db),
                (FilterKind::HighShelf, TREBLE_HZ as f32, state.treble_db),
            ];
            let tone = tone.iter().filter(|(_, _, gain)| *gain != 0.0);
            let mut n = 0;
            for &(filter, freq, gain) in tone {
                n += 1;
                _ = writeln!(out, "Filter {n}: ON {} Fc {} Hz Gain {} dB Q 0.71", kind(filter), num(freq), num(gain));
            }
            for band in &state.bands {
                n += 1;
                let on = if band.enabled { "ON" } else { "OFF" };
                let gain = if band.kind.has_gain() { format!(" Gain {} dB", num(band.gain_db)) } else { String::new() };
                _ = writeln!(out, "Filter {n}: {on} {} Fc {} Hz{gain} Q {}", kind(band.kind), num(band.freq), num(band.q));
            }
        }
        Mode::Graphic => {
            // The response with the preamp left out, since it has its own line.
            let curve = EqState { preamp_db: 0.0, ..state.clone() };
            let stages = Stages::new(&curve, RATE);
            let points: Vec<String> = (0..GRAPHIC_POINTS)
                .map(|i| {
                    let freq = 20.0 * 1000f64.powf(i as f64 / (GRAPHIC_POINTS - 1) as f64);
                    format!("{} {}", num(freq.round() as f32), num(stages.magnitude_db(freq, RATE) as f32))
                })
                .collect();
            _ = writeln!(out, "GraphicEQ: {}", points.join("; "));
        }
    }
    out
}

/// A file name for `name`, as AutoEq names its own: "Studio ParametricEQ.txt".
pub fn file_name(name: &str, mode: Mode) -> String {
    let safe: String = name.chars().map(|c| if matches!(c, '/' | ':' | '\\') { '-' } else { c }).collect();
    let kind = match mode {
        Mode::Parametric => "ParametricEQ",
        Mode::Graphic => "GraphicEQ",
    };
    format!("{} {kind}.txt", safe.trim())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Band;

    #[test]
    fn parametric_bands_survive_a_round_trip_through_import() {
        let mut low = Band::new(FilterKind::HighPass, 30.0);
        low.q = 0.71;
        let mut peak = Band::new(FilterKind::Peak, 1_234.5);
        peak.gain_db = -3.25;
        peak.q = 2.0;
        peak.enabled = false;
        let state = EqState { bands: vec![low, peak], preamp_db: -4.5, ..EqState::default() };
        let text = equalizer_apo(&state, "Test");
        let back = crate::import::parse(&text).unwrap();
        assert_eq!(back.skipped, 0);
        assert_eq!(back.curve.preamp_db, -4.5);
        assert_eq!(back.curve.bands.len(), 2);
        let peak = &back.curve.bands[1];
        assert_eq!((peak.kind, peak.freq, peak.q, peak.enabled), (FilterKind::Peak, 1_234.5, 2.0, false));
        assert!((peak.gain_db + 3.25).abs() < 0.01);
        assert_eq!(back.curve.bands[0].kind, FilterKind::HighPass);
    }

    #[test]
    fn bass_and_treble_become_shelf_filters() {
        let state = EqState { bands: Vec::new(), bass_db: 4.0, treble_db: -2.0, ..EqState::default() };
        let text = equalizer_apo(&state, "Tone");
        assert!(text.contains("Filter 1: ON LSC Fc 100 Hz Gain 4 dB Q 0.71"), "{text}");
        assert!(text.contains("Filter 2: ON HSC Fc 10000 Hz Gain -2 dB Q 0.71"), "{text}");
    }

    #[test]
    fn graphic_mode_writes_the_whole_curve() {
        let mut state = EqState { mode: Mode::Graphic, bass_db: 6.0, ..EqState::default() };
        state.graphic.set_band_count(10);
        let text = equalizer_apo(&state, "Graphic");
        let line = text.lines().find(|l| l.starts_with("GraphicEQ: ")).unwrap();
        let points: Vec<(f32, f32)> = line["GraphicEQ: ".len()..]
            .split("; ")
            .map(|p| {
                let (f, g) = p.split_once(' ').unwrap();
                (f.parse().unwrap(), g.parse().unwrap())
            })
            .collect();
        assert_eq!(points.len(), GRAPHIC_POINTS);
        assert_eq!(points[0].0, 20.0);
        assert_eq!(points.last().unwrap().0, 20_000.0);
        assert!((points[0].1 - 6.0).abs() < 0.5, "{:?}", points[0]);
        assert!(points.windows(2).all(|w| w[0].0 < w[1].0));
    }

    #[test]
    fn file_names_are_safe_and_say_the_format() {
        assert_eq!(file_name("Rock / Live", Mode::Parametric), "Rock - Live ParametricEQ.txt");
        assert_eq!(file_name("Flat", Mode::Graphic), "Flat GraphicEQ.txt");
    }
}
