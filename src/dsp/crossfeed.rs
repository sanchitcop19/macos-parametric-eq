//! Headphone crossfeed, after Boris Mikhaylov's bs2b. On speakers each ear hears both
//! speakers, the far one a little later and with less treble; on headphones each ear hears
//! one channel only, which makes hard-panned mixes tiring. Crossfeed lets a low-passed share
//! of each channel into the other ear, keeping the sum of the two at the level it was.

/// The filters for one strength at one sample rate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bs2b {
    a0_lo: f64,
    b1_lo: f64,
    a0_hi: f64,
    a1_hi: f64,
    b1_hi: f64,
    gain: f64,
}

impl Bs2b {
    /// `cut_hz` is where the crossfed share starts to roll off; `feed_db` is how far under
    /// the direct sound it is, below that.
    pub fn new(cut_hz: f64, feed_db: f64, sample_rate: f64) -> Bs2b {
        let gb_lo = feed_db * -5.0 / 6.0 - 3.0;
        let gb_hi = feed_db / 6.0 - 3.0;
        let g_lo = 10f64.powf(gb_lo / 20.0);
        let g_hi = 1.0 - 10f64.powf(gb_hi / 20.0);
        let hi_hz = cut_hz * 2f64.powf((gb_lo - 20.0 * g_hi.log10()) / 12.0);
        let x_lo = (-2.0 * std::f64::consts::PI * cut_hz / sample_rate).exp();
        let x_hi = (-2.0 * std::f64::consts::PI * hi_hz / sample_rate).exp();
        Bs2b {
            a0_lo: g_lo * (1.0 - x_lo),
            b1_lo: x_lo,
            a0_hi: 1.0 - g_hi * (1.0 - x_hi),
            a1_hi: -x_hi,
            b1_hi: x_hi,
            gain: 1.0 / (1.0 - g_hi + g_lo),
        }
    }
}

/// Runs crossfeed on the audio thread, fading in and out instead of switching.
#[derive(Clone, Copy, Debug)]
pub struct Crossfeeder {
    coeffs: Option<Bs2b>,
    lo: [f64; 2],
    hi: [f64; 2],
    previous: [f64; 2],
    /// 1.0 is fully crossfed, 0.0 is the input untouched.
    mix: f64,
    /// Fading out, to stay off.
    target_off: bool,
}

impl Crossfeeder {
    pub fn new(coeffs: Option<Bs2b>) -> Crossfeeder {
        Crossfeeder {
            coeffs,
            lo: [0.0; 2],
            hi: [0.0; 2],
            previous: [0.0; 2],
            mix: if coeffs.is_some() { 1.0 } else { 0.0 },
            target_off: coeffs.is_none(),
        }
    }

    /// Switches to `coeffs`, or fades out for None. The filters keep their state, so a
    /// change of strength does not click.
    pub fn set(&mut self, coeffs: Option<Bs2b>) {
        if coeffs.is_some() {
            self.coeffs = coeffs;
        }
        self.target_off = coeffs.is_none();
    }

    /// Whether it changes the sound, or is still fading out.
    pub fn active(&self) -> bool {
        self.mix > 0.0 || !self.target_off
    }

    /// One stereo sample. `k` is the per-sample smoothing factor for fades.
    #[inline]
    pub fn tick(&mut self, x: [f64; 2], k: f64) -> [f64; 2] {
        let target = if self.target_off { 0.0 } else { 1.0 };
        self.mix += (target - self.mix) * k;
        if (target - self.mix).abs() < 1e-6 {
            self.mix = target;
        }
        let Some(c) = self.coeffs.filter(|_| self.mix > 0.0) else {
            self.lo = [0.0; 2];
            self.hi = [0.0; 2];
            self.previous = [0.0; 2];
            return x;
        };
        for (ch, &input) in x.iter().enumerate() {
            self.lo[ch] = c.a0_lo * input + c.b1_lo * self.lo[ch];
            self.hi[ch] = c.a0_hi * input + c.a1_hi * self.previous[ch] + c.b1_hi * self.hi[ch];
        }
        self.previous = x;
        let y = [(self.hi[0] + self.lo[1]) * c.gain, (self.hi[1] + self.lo[0]) * c.gain];
        if !(y[0].is_finite() && y[1].is_finite()) {
            *self = Crossfeeder { target_off: self.target_off, ..Crossfeeder::new(self.coeffs) };
            return x;
        }
        [x[0] + self.mix * (y[0] - x[0]), x[1] + self.mix * (y[1] - x[1])]
    }

    pub fn flush_denormals(&mut self) {
        for v in self.lo.iter_mut().chain(&mut self.hi).chain(&mut self.previous) {
            if v.abs() < 1e-20 {
                *v = 0.0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 48_000.0;

    /// Steady peaks of the left and right output for a sine of `left` and `right` amplitude.
    fn peaks(feeder: &mut Crossfeeder, freq: f64, left: f64, right: f64) -> [f64; 2] {
        let mut peak = [0f64; 2];
        for i in 0..48_000 {
            let s = (2.0 * std::f64::consts::PI * freq * i as f64 / FS).sin();
            let y = feeder.tick([s * left, s * right], 0.01);
            if i > 24_000 {
                peak = [peak[0].max(y[0].abs()), peak[1].max(y[1].abs())];
            }
        }
        peak
    }

    fn db(x: f64) -> f64 {
        20.0 * x.log10()
    }

    #[test]
    fn bass_panned_hard_left_reaches_the_right_ear_at_the_feed_level() {
        let mut feeder = Crossfeeder::new(Some(Bs2b::new(700.0, 4.5, FS)));
        let [l, r] = peaks(&mut feeder, 60.0, 1.0, 0.0);
        assert!((db(r / l) + 4.5).abs() < 0.5, "{} dB", db(r / l));
        // Treble stays mostly on its own side.
        let [l, r] = peaks(&mut feeder, 10_000.0, 1.0, 0.0);
        assert!(db(r / l) < -15.0, "{} dB", db(r / l));
    }

    #[test]
    fn centred_sound_keeps_its_level() {
        let mut feeder = Crossfeeder::new(Some(Bs2b::new(650.0, 9.5, FS)));
        for freq in [60.0, 1_000.0, 8_000.0] {
            let [l, r] = peaks(&mut feeder, freq, 0.5, 0.5);
            // bs2b trades a little treble on centred sound for natural bass.
            assert!(db(l / 0.5).abs() < 3.0 && (l - r).abs() < 1e-9, "{freq} Hz: {l} {r}");
        }
    }

    #[test]
    fn off_fades_out_to_the_untouched_input() {
        let mut feeder = Crossfeeder::new(Some(Bs2b::new(700.0, 6.0, FS)));
        feeder.set(None);
        peaks(&mut feeder, 100.0, 1.0, 0.0);
        assert!(!feeder.active());
        assert_eq!(feeder.tick([0.3, -0.2], 0.01), [0.3, -0.2]);
        feeder.set(Some(Bs2b::new(700.0, 6.0, FS)));
        let [_, r] = peaks(&mut feeder, 100.0, 1.0, 0.0);
        assert!(r > 0.3, "{r}");
    }
}
