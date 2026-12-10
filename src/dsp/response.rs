use super::biquad::Coeffs;
use super::stages::{Stages, balance_db};
use crate::state::{Band, EqState, MAX_FREQ, MAX_GAIN_DB, MIN_FREQ, Mode};
use std::cell::RefCell;

/// Points the peak search samples between 20 Hz and 20 kHz, besides the band centres.
const PEAK_POINTS: usize = 512;

/// A result with the filters, rate and frequencies it was worked out for.
type Cached<T> = Option<(Stages, f64, Vec<f32>, T)>;

thread_local! {
    /// The last curve and peak worked out. The window asks for the same ones every frame
    /// until something changes.
    static CURVE: RefCell<Cached<Vec<f32>>> = const { RefCell::new(None) };
    static PEAK: RefCell<Cached<f32>> = const { RefCell::new(None) };
}

/// Response of a single band in dB at `freq`.
pub fn band_db(band: &Band, freq: f32, sample_rate: f64) -> f32 {
    Coeffs::for_band(band, sample_rate).magnitude_db(freq as f64, sample_rate) as f32
}

/// Response of everything that shapes the sound, in dB at each of `freqs`: the bands or
/// sliders, plus bass and treble. Preamp and balance are not included.
pub fn total_db(state: &EqState, freqs: &[f32], sample_rate: f64) -> Vec<f32> {
    let stages = Stages::new(state, sample_rate);
    CURVE.with_borrow_mut(|last| {
        if let Some((s, rate, f, dbs)) = last
            && *s == stages
            && *rate == sample_rate
            && f == freqs
        {
            return dbs.clone();
        }
        let dbs: Vec<f32> = freqs
            .iter()
            .map(|&f| stages.magnitude_db(f as f64, sample_rate) as f32)
            .collect();
        *last = Some((stages, sample_rate, freqs.to_vec(), dbs.clone()));
        dbs
    })
}

/// The loudest point of the response in dB, before the preamp.
pub fn peak_db(state: &EqState, sample_rate: f64) -> f32 {
    // A narrow peak can fall between the points, so look at each band's own frequency.
    let own: Vec<f32> = match state.mode {
        Mode::Parametric => state.bands.iter().map(|b| b.freq).collect(),
        Mode::Graphic => state.graphic.centres().to_vec(),
    };
    let stages = Stages::new(state, sample_rate);
    PEAK.with_borrow_mut(|last| {
        if let Some((s, rate, f, peak)) = last
            && *s == stages
            && *rate == sample_rate
            && *f == own
        {
            return *peak;
        }
        let peak = (0..PEAK_POINTS)
            .map(|i| MIN_FREQ * (MAX_FREQ / MIN_FREQ).powf(i as f32 / (PEAK_POINTS - 1) as f32))
            .chain(own.iter().copied())
            .filter(|&f| (f as f64) < sample_rate / 2.0)
            .map(|f| stages.magnitude_db(f as f64, sample_rate) as f32)
            .fold(f32::MIN, f32::max);
        let peak = if peak.is_finite() { peak } else { 0.0 };
        *last = Some((stages, sample_rate, own, peak));
        peak
    })
}

/// The A-weighting curve in dB at `freq`: how much quieter the ear hears a tone there
/// than at 1 kHz.
pub fn a_weighting_db(freq: f64) -> f64 {
    let f2 = freq * freq;
    let r = 12_194f64.powi(2) * f2 * f2
        / ((f2 + 20.6f64.powi(2))
            * ((f2 + 107.7f64.powi(2)) * (f2 + 737.9f64.powi(2))).sqrt()
            * (f2 + 12_194f64.powi(2)));
    20.0 * r.log10() + 2.0
}

/// How much louder or quieter the EQ makes music overall, in dB: the response's power
/// averaged over the audible range with equal weight per octave, as music carries it,
/// weighted the way the ear hears it, plus the preamp and the balance. Used to match the
/// two sides of an A/B, so neither wins for being louder.
pub fn loudness_db(state: &EqState, sample_rate: f64) -> f32 {
    let stages = Stages::new(state, sample_rate);
    let (mut sum, mut weights) = (0.0, 0.0);
    // Sixth-octave steps from 20 Hz to 20 kHz.
    for k in 0..=60 {
        let freq = (MIN_FREQ as f64 * 2f64.powf(k as f64 / 6.0)).min(MAX_FREQ as f64);
        if freq >= sample_rate / 2.0 {
            break;
        }
        let weight = 10f64.powf(a_weighting_db(freq) / 10.0);
        sum += weight * 10f64.powf(stages.magnitude_db(freq, sample_rate) / 10.0);
        weights += weight;
    }
    let balance = balance_db(state.balance).map(|db| 10f64.powf(db as f64 / 10.0));
    let balance = 10.0 * ((balance[0] + balance[1]) / 2.0).log10();
    let db = 10.0 * (sum / weights).log10() + effective_preamp_db(state, sample_rate) as f64 + balance;
    if db.is_finite() { db as f32 } else { 0.0 }
}

/// How much headroom a curve needs, in dB: its loudest boost, sampled exactly as
/// [`peak_db`] samples it, clamped so it is never negative. That is the bands or sliders
/// plus the bass and treble shelves — preamp and balance are excluded, as in
/// [`total_db`] — and so are smart EQ and the loudness lift, which sit after the curve
/// and carry their own trim or the limiter. Rounded up to a tenth of a dB (and capped at
/// the preamp range), like the suggested preamp below, so the value the window shows is
/// the value that is used.
pub fn required_headroom_db(state: &EqState, sample_rate: f64) -> f32 {
    -suggested_preamp_db(peak_db(state, sample_rate))
}

/// The preamp playback actually uses. With auto headroom on it is the more conservative
/// of the stored preamp and the one that exactly fits this curve's loudest boost:
/// `min(stored, -required_headroom)`. So EQ plus preamp together never boost past
/// 0 dB, a stored preamp that is already lower wins, and a positive stored preamp is
/// capped at 0 because a flat part of the curve would otherwise be boosted too. A
/// headphone correction's preamp is the stored preamp, so the two compose by taking the
/// lower one rather than adding: no double-counting, and the safer one wins. With auto
/// headroom off the stored preamp is used untouched, as before. The stored preamp is
/// never mutated here — presets save it, and this is worked out afresh wherever the
/// sound is built, exported or measured.
pub fn effective_preamp_db(state: &EqState, sample_rate: f64) -> f32 {
    if state.auto_headroom {
        state.preamp_db.min(-required_headroom_db(state, sample_rate))
    } else {
        state.preamp_db
    }
}

/// A preamp that keeps a response peaking at `peak_db` from going over full scale: the peak
/// rounded up to a tenth of a dB, turned down, and never a boost.
pub fn suggested_preamp_db(peak_db: f32) -> f32 {
    if !peak_db.is_finite() || peak_db <= 0.0 {
        return 0.0;
    }
    let tenths = (peak_db as f64 * 10.0 - 1e-6).ceil();
    ((-tenths / 10.0) as f32).max(-MAX_GAIN_DB)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::FilterKind;

    #[test]
    fn suggested_preamp_rounds_up_and_never_boosts() {
        assert_eq!(suggested_preamp_db(5.01), -5.1);
        assert_eq!(suggested_preamp_db(5.1), -5.1);
        assert_eq!(suggested_preamp_db(0.01), -0.1);
        assert_eq!(suggested_preamp_db(11.99), -12.0);
        assert_eq!(suggested_preamp_db(40.0), -24.0);
        assert_eq!(suggested_preamp_db(0.0), 0.0);
        assert_eq!(suggested_preamp_db(-3.0), 0.0);
        assert_eq!(suggested_preamp_db(f32::NAN), 0.0);
    }

    fn peak_state(gain_db: f32, freq: f32) -> EqState {
        let mut band = Band::new(FilterKind::Peak, freq);
        band.gain_db = gain_db;
        EqState { bands: vec![band], bass_db: 0.0, treble_db: 0.0, ..EqState::default() }
    }

    #[test]
    fn required_headroom_is_the_loudest_boost_and_never_negative() {
        let fs = 48_000.0;
        // Flat: no headroom needed.
        let flat = EqState { bands: Vec::new(), bass_db: 0.0, treble_db: 0.0, ..EqState::default() };
        assert_eq!(required_headroom_db(&flat, fs), 0.0);
        // A single +8 dB peak needs 8 dB of headroom.
        let boosted = peak_state(8.0, 1_000.0);
        assert!((required_headroom_db(&boosted, fs) - 8.0).abs() < 0.05, "{}", required_headroom_db(&boosted, fs));
        // Shelf-only boosts count too: the bass shelf, and on its own the treble.
        let bass = EqState { bands: Vec::new(), bass_db: 6.0, ..flat.clone() };
        assert!((required_headroom_db(&bass, fs) - 6.0).abs() < 0.15, "{}", required_headroom_db(&bass, fs));
        let treble = EqState { bands: Vec::new(), treble_db: 5.0, ..flat.clone() };
        assert!((required_headroom_db(&treble, fs) - 5.0).abs() < 0.15, "{}", required_headroom_db(&treble, fs));
        // A curve that only cuts needs none: never a negative headroom that would force
        // a positive preamp.
        let cut = EqState { bass_db: -4.0, ..peak_state(-8.0, 1_000.0) };
        assert_eq!(required_headroom_db(&cut, fs), 0.0);
        // The preamp itself is not part of the curve, so it cannot inflate the need.
        let with_preamp = EqState { preamp_db: 12.0, ..boosted.clone() };
        assert!((required_headroom_db(&with_preamp, fs) - 8.0).abs() < 0.05);
    }

    #[test]
    fn overlapping_boosts_sum_at_the_sampled_peak_not_at_their_maxima() {
        let fs = 48_000.0;
        // Two +6 dB peaks an octave apart, wide enough to reach into each other: the
        // curve peaks where they overlap, below the 12 dB their maxima would sum to
        // and above either one alone.
        let mut a = Band::new(FilterKind::Peak, 1_000.0);
        a.gain_db = 6.0;
        a.q = 0.7;
        let mut b = Band::new(FilterKind::Peak, 2_000.0);
        b.gain_db = 6.0;
        b.q = 0.7;
        let state = EqState { bands: vec![a, b], bass_db: 0.0, treble_db: 0.0, ..EqState::default() };
        let headroom = required_headroom_db(&state, fs);
        assert!(headroom > 6.5 && headroom < 11.5, "{headroom}");
        // And it is the sampled peak: bass on top of a peak adds where they meet.
        let with_bass = EqState { bass_db: 6.0, ..peak_state(6.0, 100.0) };
        let headroom = required_headroom_db(&with_bass, fs);
        assert!(headroom > 6.5 && headroom < 11.5, "{headroom}");
    }

    #[test]
    fn required_headroom_follows_the_graphic_sliders() {
        let fs = 48_000.0;
        let mut state = EqState { mode: Mode::Graphic, bands: Vec::new(), ..EqState::default() };
        state.graphic.gains_db.fill(0.0);
        state.graphic.gains_db[5] = 8.0;
        let headroom = required_headroom_db(&state, fs);
        assert!((headroom - 8.0).abs() < 1.0, "{headroom}");
        state.graphic.gains_db.fill(0.0);
        assert_eq!(required_headroom_db(&state, fs), 0.0);
    }

    #[test]
    fn effective_preamp_is_the_stored_one_unless_auto_headroom_caps_it() {
        let fs = 48_000.0;
        let boosted = peak_state(8.0, 1_000.0);
        // Off: exactly the stored preamp, whatever the curve does.
        for preamp in [2.0, 0.0, -10.0] {
            let state = EqState { preamp_db: preamp, ..boosted.clone() };
            assert_eq!(effective_preamp_db(&state, fs), preamp);
        }
        // On: a stored preamp above the cap is clamped to it, and the stored value
        // itself is left alone for presets and the slider.
        let mut state = EqState { preamp_db: 2.0, auto_headroom: true, ..boosted.clone() };
        assert!((effective_preamp_db(&state, fs) + 8.0).abs() < 0.05, "{}", effective_preamp_db(&state, fs));
        assert_eq!(state.preamp_db, 2.0, "the stored preamp is never mutated");
        // A stored preamp already lower (more conservative) wins over the cap.
        state.preamp_db = -10.0;
        assert_eq!(effective_preamp_db(&state, fs), -10.0);
        // A headphone correction's preamp composes the same way: the lower one wins,
        // the two are not added together.
        state.preamp_db = -4.7;
        assert!((effective_preamp_db(&state, fs) + 8.0).abs() < 0.05);
        let mild = EqState { preamp_db: -4.7, auto_headroom: true, ..peak_state(3.0, 1_000.0) };
        assert_eq!(effective_preamp_db(&mild, fs), -4.7);
        // A flat curve needs no headroom, so the cap is 0: a positive stored preamp is
        // not boosted past full scale by a flat curve either, and a negative one stands.
        let flat = EqState { bands: Vec::new(), bass_db: 0.0, treble_db: 0.0, auto_headroom: true, ..EqState::default() };
        assert_eq!(effective_preamp_db(&EqState { preamp_db: 3.0, ..flat.clone() }, fs), 0.0);
        assert_eq!(effective_preamp_db(&EqState { preamp_db: -2.0, ..flat }, fs), -2.0);
    }

    #[test]
    fn the_peak_includes_tone_and_narrow_bands() {
        let mut band = Band::new(FilterKind::Peak, 1_234.0);
        band.gain_db = 9.0;
        band.q = 18.0;
        let mut state = EqState {
            bands: vec![band],
            ..EqState::default()
        };
        assert!((peak_db(&state, 48_000.0) - 9.0).abs() < 0.01);
        state.bands.clear();
        state.bass_db = 4.0;
        assert!((peak_db(&state, 48_000.0) - 4.0).abs() < 0.1);
        state.bass_db = -4.0;
        assert!(peak_db(&state, 48_000.0).abs() < 0.01);
    }

    #[test]
    fn repeated_questions_get_the_same_answer_until_something_changes() {
        let mut band = Band::new(FilterKind::Peak, 1_000.0);
        band.gain_db = 6.0;
        let mut state = EqState {
            bands: vec![band],
            ..EqState::default()
        };
        let freqs = [100.0, 1_000.0];
        let first = (peak_db(&state, 48_000.0), total_db(&state, &freqs, 48_000.0));
        assert_eq!((peak_db(&state, 48_000.0), total_db(&state, &freqs, 48_000.0)), first);
        state.bands[0].gain_db = 3.0;
        assert!((peak_db(&state, 48_000.0) - 3.0).abs() < 0.01);
        assert!((total_db(&state, &freqs, 48_000.0)[1] - 3.0).abs() < 0.01);
        // Another rate or other frequencies are asked afresh.
        assert_eq!(total_db(&state, &[1_000.0], 48_000.0).len(), 1);
        let at_96k: Vec<f32> = freqs.iter().map(|&f| band_db(&state.bands[0], f, 96_000.0)).collect();
        assert_eq!(total_db(&state, &freqs, 96_000.0), at_96k);
    }

    #[test]
    fn loudness_follows_what_the_ear_would_hear() {
        let fs = 48_000.0;
        let flat = EqState { bands: Vec::new(), ..EqState::default() };
        assert!(loudness_db(&flat, fs).abs() < 0.01);
        let quieter = EqState { preamp_db: -3.0, ..flat.clone() };
        assert!((loudness_db(&quieter, fs) + 3.0).abs() < 0.01);
        let louder = EqState { bass_db: 6.0, treble_db: 6.0, ..flat.clone() };
        assert!(loudness_db(&louder, fs) > 0.5);

        let with_cut = |q: f32| {
            let mut band = Band::new(FilterKind::Peak, 2_800.0);
            band.gain_db = -6.0;
            band.q = q;
            loudness_db(&EqState { bands: vec![band], ..flat.clone() }, fs)
        };
        // A narrow cut takes off a little, a wide one more.
        let (narrow, wide) = (with_cut(4.0), with_cut(0.5));
        assert!(narrow < 0.0 && narrow > -1.0, "{narrow}");
        assert!(wide < narrow - 0.5, "{wide} vs {narrow}");

        // The ear hears a 2 kHz boost as louder than a 60 Hz boost of the same size.
        let boost = |freq: f32| {
            let mut band = Band::new(FilterKind::Peak, freq);
            band.gain_db = 6.0;
            loudness_db(&EqState { bands: vec![band], ..flat.clone() }, fs)
        };
        assert!(boost(2_000.0) > boost(60.0) + 0.5);
        assert!(a_weighting_db(1_000.0).abs() < 0.01);
    }

    #[test]
    fn bands_sum_in_db() {
        let mut a = Band::new(FilterKind::Peak, 1_000.0);
        a.gain_db = 4.0;
        let mut b = a;
        b.gain_db = -1.5;
        let mut off = a;
        off.gain_db = 10.0;
        off.enabled = false;
        let state = EqState {
            bands: vec![a, b, off],
            preamp_db: 3.0,
            ..EqState::default()
        };
        let db = total_db(&state, &[1_000.0], 48_000.0)[0];
        assert!((db - 2.5).abs() < 1e-4, "{db}");
        assert!((band_db(&a, 1_000.0, 48_000.0) - 4.0).abs() < 1e-4);
    }
}
