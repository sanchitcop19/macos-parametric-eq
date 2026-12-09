//! Measures how the music playing is spread across five frequency regions, so smart EQ can
//! tell a dark song from a bright one. Runs on the audio thread, allocation-free.

use super::biquad::{BiquadState, Coeffs};
use crate::state::FilterKind;

/// Regions measured: bass, low mids, mids, presence and treble.
pub const BANDS: usize = 5;
/// Where one region ends and the next begins, in Hz.
const EDGES: [f64; BANDS - 1] = [160.0, 500.0, 2_000.0, 5_000.0];
/// Seconds of audio in each reading.
pub const PERIOD_SECONDS: f64 = 0.1;
const BUTTERWORTH_Q: f64 = std::f64::consts::FRAC_1_SQRT_2;

/// Mean power in each region, and of the whole signal, over one period.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reading {
    pub bands: [f32; BANDS],
    pub total: f32,
}

pub struct Analyzer {
    /// A high pass then a low pass for each region. The outer regions use one of the two.
    filters: [[Coeffs; 2]; BANDS],
    state: [[BiquadState; 2]; BANDS],
    sums: [f64; BANDS],
    total: f64,
    count: u32,
    period: u32,
}

impl Analyzer {
    pub fn new(sample_rate: f64) -> Analyzer {
        let pass = |kind, freq| Coeffs::design(kind, freq, 0.0, BUTTERWORTH_Q, sample_rate);
        let filters = std::array::from_fn(|i| {
            let high = if i == 0 { Coeffs::IDENTITY } else { pass(FilterKind::HighPass, EDGES[i - 1]) };
            let low = if i == BANDS - 1 { Coeffs::IDENTITY } else { pass(FilterKind::LowPass, EDGES[i]) };
            [high, low]
        });
        Analyzer {
            filters,
            state: [[BiquadState::default(); 2]; BANDS],
            sums: [0.0; BANDS],
            total: 0.0,
            count: 0,
            period: (sample_rate * PERIOD_SECONDS).round().max(1.0) as u32,
        }
    }

    /// Takes one sample of the mono mix. Returns a reading once a period is complete.
    #[inline]
    pub fn tick(&mut self, x: f32) -> Option<Reading> {
        let x = if x.is_finite() { x as f64 } else { 0.0 };
        for ((filters, state), sum) in self.filters.iter().zip(&mut self.state).zip(&mut self.sums) {
            let [high, low] = state;
            let y = low.tick(&filters[1], high.tick(&filters[0], x));
            *sum += y * y;
        }
        self.total += x * x;
        self.count += 1;
        if self.count < self.period {
            return None;
        }
        let n = self.count as f64;
        let reading = Reading {
            bands: self.sums.map(|s| (s / n) as f32),
            total: (self.total / n) as f32,
        };
        self.sums = [0.0; BANDS];
        self.total = 0.0;
        self.count = 0;
        Some(reading)
    }

    pub fn flush_denormals(&mut self) {
        self.state.iter_mut().flatten().for_each(BiquadState::flush);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 48_000.0;

    fn measure(freq: f64) -> Reading {
        let mut analyzer = Analyzer::new(FS);
        let mut last = None;
        for i in 0..(FS as usize / 2) {
            let x = (2.0 * std::f64::consts::PI * freq * i as f64 / FS).sin() as f32;
            last = analyzer.tick(x).or(last);
        }
        last.unwrap()
    }

    #[test]
    fn a_tone_lands_in_its_own_region() {
        for (band, freq) in [60.0, 300.0, 1_000.0, 3_200.0, 10_000.0].into_iter().enumerate() {
            let reading = measure(freq);
            let loudest = (0..BANDS).max_by(|&a, &b| reading.bands[a].total_cmp(&reading.bands[b]));
            assert_eq!(loudest, Some(band), "{freq} Hz: {reading:?}");
            // A sine's mean power is a half.
            assert!((reading.total - 0.5).abs() < 0.01, "{reading:?}");
        }
    }

    #[test]
    fn a_reading_comes_every_tenth_of_a_second() {
        let mut analyzer = Analyzer::new(FS);
        let readings = (0..48_000).filter_map(|_| analyzer.tick(0.0)).count();
        assert_eq!(readings, 10);
    }
}
