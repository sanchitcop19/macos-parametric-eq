//! A live spectrum of what plays, drawn behind the curve the way studio EQs show one. The
//! audio thread only copies samples into a queue; the transform runs on the UI thread, and
//! only while the window shows it.

/// Samples in each transform: about 6 Hz per bin at 48 kHz, enough to tell bass notes apart.
pub const FFT_SIZE: usize = 8192;
/// Points drawn across 20 Hz to 20 kHz.
pub const POINTS: usize = 160;
/// Samples the queue from the audio thread holds, a few frames' worth.
pub const QUEUE: usize = 32_768;
/// Quietest level shown, in dBFS.
pub const FLOOR_DB: f32 = -90.0;
/// Each point averages the bins within this many octaves of it.
const SMOOTH_OCTAVES: f32 = 1.0 / 6.0;
/// Music has less energy the higher it goes, about this much per octave. The display
/// tilts up by as much around 1 kHz, so a balanced mix reads as roughly level.
const TILT_DB_PER_OCTAVE: f32 = 4.5;
/// How fast a point falls back once the sound under it gets quieter.
const FALL_DB_PER_SECOND: f32 = 36.0;

/// Frequency of display point `i`, spaced evenly on a log scale.
pub fn point_freq(i: usize) -> f32 {
    20.0 * 1_000f32.powf(i as f32 / (POINTS - 1) as f32)
}

pub struct Spectrum {
    /// The latest samples, as a ring: `next` is the oldest.
    history: Vec<f32>,
    next: usize,
    window: Vec<f32>,
    re: Vec<f32>,
    im: Vec<f32>,
    /// What is drawn, in dB, one per point.
    levels: Vec<f32>,
}

impl Default for Spectrum {
    fn default() -> Self {
        let window = (0..FFT_SIZE)
            .map(|i| {
                let t = i as f32 / FFT_SIZE as f32;
                0.5 - 0.5 * (2.0 * std::f32::consts::PI * t).cos()
            })
            .collect();
        Spectrum {
            history: vec![0.0; FFT_SIZE],
            next: 0,
            window,
            re: vec![0.0; FFT_SIZE],
            im: vec![0.0; FFT_SIZE],
            levels: vec![FLOOR_DB; POINTS],
        }
    }
}

impl Spectrum {
    /// Takes what the audio thread queued and analyses the latest samples. `dt` is the
    /// time since the last call, for the levels' fall.
    pub fn update(&mut self, queue: &mut rtrb::Consumer<f32>, sample_rate: f64, dt: f32) {
        let mut fresh = false;
        while let Ok(sample) = queue.pop() {
            self.history[self.next] = if sample.is_finite() { sample } else { 0.0 };
            self.next = (self.next + 1) % FFT_SIZE;
            fresh = true;
        }
        let fall = FALL_DB_PER_SECOND * dt.clamp(0.0, 0.5);
        if !fresh {
            self.levels.iter_mut().for_each(|l| *l = (*l - fall).max(FLOOR_DB));
            return;
        }
        let latest = self.measure(sample_rate);
        for (level, new) in self.levels.iter_mut().zip(latest) {
            *level = new.max(*level - fall).max(FLOOR_DB);
        }
    }

    /// Lets the queue go without analysing it, as while the window is closed, so the
    /// spectrum starts from silence and the queue never fills.
    pub fn discard(&mut self, queue: &mut rtrb::Consumer<f32>) {
        let n = queue.slots();
        if let Ok(chunk) = queue.read_chunk(n) {
            chunk.commit_all();
        }
        self.levels.fill(FLOOR_DB);
    }

    pub fn levels(&self) -> &[f32] {
        &self.levels
    }

    /// The level at each display point, in dBFS plus the tilt, of the latest samples.
    fn measure(&mut self, sample_rate: f64) -> Vec<f32> {
        for i in 0..FFT_SIZE {
            self.re[i] = self.history[(self.next + i) % FFT_SIZE] * self.window[i];
        }
        self.im.fill(0.0);
        fft(&mut self.re, &mut self.im);
        // A full-scale sine through a Hann window peaks at N/4.
        let reference = (FFT_SIZE as f32 / 4.0).powi(2);
        let power: Vec<f32> = (0..=FFT_SIZE / 2)
            .map(|k| (self.re[k] * self.re[k] + self.im[k] * self.im[k]) / reference)
            .collect();
        let bin_hz = sample_rate as f32 / FFT_SIZE as f32;
        let half = 2f32.powf(SMOOTH_OCTAVES / 2.0);
        (0..POINTS)
            .map(|i| {
                let freq = point_freq(i);
                let lo = ((freq / half / bin_hz).ceil() as usize).max(1);
                let hi = ((freq * half / bin_hz).floor() as usize).min(power.len() - 1);
                let p = if hi >= lo {
                    // Peak, not mean, so a tone reads at its level however wide the band.
                    power[lo..=hi].iter().fold(0f32, |m, &v| m.max(v))
                } else {
                    // Fewer bins than points down low: read between the two nearest.
                    let at = (freq / bin_hz).min((power.len() - 2) as f32);
                    let k = at.floor() as usize;
                    let t = at - k as f32;
                    power[k] * (1.0 - t) + power[k + 1] * t
                };
                10.0 * p.max(1e-12).log10() + TILT_DB_PER_OCTAVE * (freq / 1_000.0).log2()
            })
            .collect()
    }
}

/// In-place radix-2 FFT. `re.len()` must be a power of two.
fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let angle = -2.0 * std::f64::consts::PI / len as f64;
        let (w_re, w_im) = (angle.cos(), angle.sin());
        for start in (0..n).step_by(len) {
            let (mut c_re, mut c_im) = (1f64, 0f64);
            for k in 0..len / 2 {
                let (a, b) = (start + k, start + k + len / 2);
                let t_re = re[b] as f64 * c_re - im[b] as f64 * c_im;
                let t_im = re[b] as f64 * c_im + im[b] as f64 * c_re;
                re[b] = (re[a] as f64 - t_re) as f32;
                im[b] = (im[a] as f64 - t_im) as f32;
                re[a] = (re[a] as f64 + t_re) as f32;
                im[a] = (im[a] as f64 + t_im) as f32;
                (c_re, c_im) = (c_re * w_re - c_im * w_im, c_re * w_im + c_im * w_re);
            }
        }
        len <<= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 48_000.0;

    fn play(spectrum: &mut Spectrum, freq: f64, amplitude: f32) {
        let (mut producer, mut consumer) = rtrb::RingBuffer::new(QUEUE);
        for i in 0..FFT_SIZE {
            let x = (2.0 * std::f64::consts::PI * freq * i as f64 / FS).sin() as f32 * amplitude;
            producer.push(x).unwrap();
        }
        spectrum.update(&mut consumer, FS, 0.0);
    }

    fn nearest(freq: f32) -> usize {
        (0..POINTS)
            .min_by(|&a, &b| (point_freq(a) / freq).ln().abs().total_cmp(&(point_freq(b) / freq).ln().abs()))
            .unwrap()
    }

    #[test]
    fn a_full_scale_tone_at_1_khz_reads_0_dbfs_where_it_is() {
        let mut spectrum = Spectrum::default();
        play(&mut spectrum, 1_000.0, 1.0);
        let levels = spectrum.levels();
        let at = nearest(1_000.0);
        assert!(levels[at].abs() < 1.5, "{}", levels[at]);
        // Two octaves away there is next to nothing.
        assert!(levels[nearest(250.0)] < -60.0, "{}", levels[nearest(250.0)]);
        assert!(levels[nearest(4_000.0)] < -50.0, "{}", levels[nearest(4_000.0)]);
    }

    #[test]
    fn a_quieter_tone_reads_quieter_and_a_bass_note_lands_low() {
        let mut spectrum = Spectrum::default();
        play(&mut spectrum, 55.0, 0.1);
        let at = nearest(55.0);
        let tilt = TILT_DB_PER_OCTAVE * (point_freq(at) / 1_000.0).log2();
        assert!((spectrum.levels()[at] - tilt + 20.0).abs() < 2.0, "{}", spectrum.levels()[at]);
    }

    #[test]
    fn levels_fall_back_in_silence() {
        let mut spectrum = Spectrum::default();
        play(&mut spectrum, 1_000.0, 1.0);
        let (_producer, mut consumer) = rtrb::RingBuffer::<f32>::new(4);
        spectrum.update(&mut consumer, FS, 0.5);
        let at = nearest(1_000.0);
        assert!((spectrum.levels()[at] + 18.0).abs() < 2.0, "{}", spectrum.levels()[at]);
        spectrum.discard(&mut consumer);
        assert!(spectrum.levels().iter().all(|&l| l == FLOOR_DB));
    }
}
