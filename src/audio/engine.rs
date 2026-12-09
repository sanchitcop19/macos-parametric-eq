use super::aggregate::Aggregate;
use super::devices;
use super::tap::{Selection, Tap};
use crate::dsp::analyzer::{Analyzer, Reading};
use crate::dsp::chain::{Chain, ChainParams};
use crate::dsp::sweep::SweepGenerator;
use crate::rules::MAX_APP_RULES;
use objc2_core_audio::{
    AudioDeviceCreateIOProcID, AudioDeviceDestroyIOProcID, AudioDeviceIOProcID, AudioDeviceStart,
    AudioDeviceStop, AudioObjectID,
};
use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioTimeStamp};
use std::ffi::c_void;
use std::os::raw::c_int;
use std::panic::AssertUnwindSafe;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Peak levels since the last read, written by the audio thread.
#[derive(Default)]
pub struct Meters {
    input: AtomicU32,
    output: AtomicU32,
    /// The frequency the sweep is at right now, in bits of f32, or 0 when idle.
    sweep_freq: AtomicU32,
    /// How far through the sweep we are, 0..1, packed as f32 bits.
    sweep_progress: AtomicU32,
    /// The run of the last sweep played to its end, 0 for none.
    sweep_finished: AtomicU32,
    /// Processing panicked. The IOProc plays silence from then on, until the engine is replaced.
    failed: AtomicBool,
    /// The window is showing the spectrum, so the audio thread queues what it plays.
    spectrum_on: AtomicBool,
}

impl Meters {
    fn raise(slot: &AtomicU32, peak: f32) {
        if peak > f32::from_bits(slot.load(Ordering::Relaxed)) {
            slot.store(peak.to_bits(), Ordering::Relaxed);
        }
    }

    /// Returns (input, output) linear peaks and resets them.
    pub fn take(&self) -> (f32, f32) {
        (
            f32::from_bits(self.input.swap(0, Ordering::Relaxed)),
            f32::from_bits(self.output.swap(0, Ordering::Relaxed)),
        )
    }

    /// How far the sweep has progressed, or None when there is no sweep. Two numbers:
    /// the current frequency and the fraction through the sweep (0 to 1).
    pub fn sweep_position(&self) -> Option<(f32, f32)> {
        let freq = f32::from_bits(self.sweep_freq.load(Ordering::Relaxed));
        if freq <= 0.0 {
            return None;
        }
        let progress = f32::from_bits(self.sweep_progress.load(Ordering::Relaxed)).clamp(0.0, 1.0);
        Some((freq, progress))
    }

    /// The run of the last sweep that played to its end, or 0.
    pub fn sweep_finished(&self) -> u32 {
        self.sweep_finished.load(Ordering::Relaxed)
    }

    fn set_sweep(slot: &AtomicU32, value: f32) {
        slot.store(value.to_bits(), Ordering::Relaxed);
    }

    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    /// Whether the audio thread should queue what it plays for the spectrum.
    pub fn show_spectrum(&self, on: bool) {
        self.spectrum_on.store(on, Ordering::Relaxed);
    }
}

/// One app's audio, tapped apart from the rest and run through a chain of its own.
struct AppChain {
    chain: Chain,
    params: rtrb::Consumer<ChainParams>,
}

/// State owned by the IOProc.
struct Callback {
    chain: Chain,
    params: rtrb::Consumer<ChainParams>,
    /// The apps with their own preset, in the order of their taps after the main one.
    apps: Vec<AppChain>,
    meters: Arc<Meters>,
    /// Output channels for left and right, counted from 0. No right channel means a mono mix.
    left: usize,
    right: Option<usize>,
    /// The diagnostic sweep, if one is on. Created from the params and dropped when it is
    /// turned off. One played to its end stays, silent, so the same run cannot start again;
    /// the tapped audio passes through meanwhile.
    sweep: Option<SweepGenerator>,
    sample_rate: f64,
    /// What plays, after the EQ, for the spectrum. A full queue drops samples.
    spectrum: rtrb::Producer<f32>,
    /// Measures the tapped audio, before the EQ, for smart EQ.
    analyzer: Analyzer,
    readings: rtrb::Producer<Reading>,
}

/// Running tap → EQ → output pipeline. Dropping it restores normal system audio.
pub struct Engine {
    // Declaration order is teardown order after `drop` stops the IOProc.
    aggregate: Aggregate,
    _tap: Tap,
    _app_taps: Vec<Tap>,
    proc_id: AudioDeviceIOProcID,
    callback: *mut Callback,
    params: rtrb::Producer<ChainParams>,
    app_params: Vec<rtrb::Producer<ChainParams>>,
    pub meters: Arc<Meters>,
    /// What plays, after the EQ, while the window shows the spectrum.
    pub spectrum: rtrb::Consumer<f32>,
    /// What the analyzer measured, a reading every tenth of a second.
    pub readings: rtrb::Consumer<Reading>,
    pub output_device: AudioObjectID,
    pub sample_rate: f64,
}

// The callback pointer is only dereferenced by the IOProc and freed in `drop` after the
// IOProc has stopped, so the handle can move between threads.
unsafe impl Send for Engine {}

impl Engine {
    /// Starts processing audio headed for `output_device`. Each list in `apps` is the
    /// processes of one app with a preset of its own, tapped and processed apart from the
    /// rest; none may be empty. `make_params` gets the sample rate the filters will run at,
    /// and returns the main parameters and those for each app, in order.
    pub fn start(
        output_device: AudioObjectID,
        apps: &[Vec<AudioObjectID>],
        make_params: impl FnOnce(f64) -> (ChainParams, Vec<ChainParams>),
    ) -> Result<Engine, String> {
        let apps = &apps[..apps.len().min(MAX_APP_RULES)];
        let output_uid =
            devices::device_uid(output_device).ok_or("Could not read the output device")?;

        // The IOProc writes 32-bit floats. Written into an output passing encoded audio
        // through, they would play as loud noise, so such an output is left alone. If the
        // formats cannot be read at all, the output is assumed to be the usual float one.
        // The aggregate's output streams are the device's own, in the same order.
        let formats = devices::output_formats(output_device);
        if !formats.iter().all(devices::is_float32) {
            return Err("EQ can't process this output's audio format. If it passes encoded \
                        audio through to a receiver, switch that off in Audio MIDI Setup."
                .into());
        }
        let streams: Vec<usize> = formats.iter().map(|f| f.mChannelsPerFrame as usize).collect();
        let (left, right) = devices::speaker_channels(devices::stereo_channels(output_device), streams.iter().sum());

        // Only what plays on the stream with the speakers is tapped, and muted: apps playing
        // to other devices, such as a call on a headset, are left where they are.
        // Apps with a preset of their own are left out of the main tap, and each gets a tap
        // of its own, so that every sound is processed once.
        let stream = devices::stream_of_channel(&streams, left).unwrap_or(0);
        let separate: Vec<AudioObjectID> = apps.concat();
        let tap = Tap::new(&output_uid, stream, Selection::AllBut(&separate))?;
        let app_taps = apps
            .iter()
            .map(|processes| Tap::new(&output_uid, stream, Selection::Only(processes)))
            .collect::<Result<Vec<_>, _>>()?;
        let all_taps: Vec<&Tap> = std::iter::once(&tap).chain(&app_taps).collect();
        let aggregate = Aggregate::new(&output_uid, &all_taps)?;
        let sample_rate = devices::sample_rate(aggregate.id)
            .or_else(|| devices::sample_rate(output_device))
            .ok_or("Could not read the output sample rate")?;

        let (producer, consumer) = rtrb::RingBuffer::new(32);
        let meters = Arc::new(Meters::default());
        let (main_params, app_params) = make_params(sample_rate);
        let mut app_producers = Vec::new();
        let app_chains = app_params
            .iter()
            .take(app_taps.len())
            .map(|params| {
                let (producer, consumer) = rtrb::RingBuffer::new(32);
                app_producers.push(producer);
                AppChain {
                    chain: Chain::new(sample_rate, params),
                    params: consumer,
                }
            })
            .collect();
        let (spectrum_producer, spectrum) = rtrb::RingBuffer::new(crate::dsp::spectrum::QUEUE);
        // A minute of readings, so none are lost while the app is busy.
        let (reading_producer, readings) = rtrb::RingBuffer::new(600);
        let callback = Box::into_raw(Box::new(Callback {
            chain: Chain::new(sample_rate, &main_params),
            params: consumer,
            apps: app_chains,
            meters: meters.clone(),
            left,
            right,
            sweep: None,
            sample_rate,
            spectrum: spectrum_producer,
            analyzer: Analyzer::new(sample_rate),
            readings: reading_producer,
        }));

        let mut proc_id: AudioDeviceIOProcID = None;
        let mut status = unsafe {
            AudioDeviceCreateIOProcID(
                aggregate.id,
                Some(io_proc),
                callback.cast(),
                NonNull::from(&mut proc_id),
            )
        };
        if status == 0 {
            // Only the taps are read: the output device's own inputs stay off.
            if !devices::read_last_inputs_only(aggregate.id, proc_id, all_taps.len()) {
                eprintln!("could not limit audio input to the tap");
            }
            // With the tap set to start the aggregate, this waits until something plays.
            status = unsafe { AudioDeviceStart(aggregate.id, proc_id) };
            if status != 0 {
                unsafe { AudioDeviceDestroyIOProcID(aggregate.id, proc_id) };
            }
        }
        if status != 0 {
            drop(unsafe { Box::from_raw(callback) });
            return Err(start_error(status));
        }

        Ok(Engine {
            aggregate,
            _tap: tap,
            _app_taps: app_taps,
            proc_id,
            callback,
            params: producer,
            app_params: app_producers,
            meters,
            spectrum,
            readings,
            output_device,
            sample_rate,
        })
    }

    /// Hands new parameters to the audio thread. Returns false if the queue is full and
    /// the caller should retry.
    pub fn send(&mut self, params: ChainParams) -> bool {
        self.params.push(params).is_ok()
    }

    /// The same for the app at `index` in the list the engine started with. Returns true
    /// for an app it has no chain for.
    pub fn send_app(&mut self, index: usize, params: ChainParams) -> bool {
        self.app_params.get_mut(index).is_none_or(|p| p.push(params).is_ok())
    }
}

/// Why the output would not start, in words where the code is a common one.
fn start_error(status: i32) -> String {
    let code = devices::os_status(status);
    let reason = match &status.to_be_bytes() {
        b"!hog" => "another app has exclusive use of the output",
        b"!dev" | b"nope" => "the output can't be used this way",
        b"stop" => "the output has stopped",
        _ => return format!("Could not start audio processing (error {code})"),
    };
    format!("Could not start audio processing: {reason} ({code})")
}

impl Drop for Engine {
    fn drop(&mut self) {
        unsafe {
            // AudioDeviceStop returns only once the IOProc is no longer running.
            AudioDeviceStop(self.aggregate.id, self.proc_id);
            AudioDeviceDestroyIOProcID(self.aggregate.id, self.proc_id);
            drop(Box::from_raw(self.callback));
        }
    }
}

#[derive(Clone, Copy)]
struct Channel {
    data: *mut f32,
    stride: usize,
    frames: usize,
}

unsafe fn buffers<'a>(list: *mut AudioBufferList) -> &'a [AudioBuffer] {
    unsafe {
        let first = (&raw const (*list).mBuffers).cast::<AudioBuffer>();
        std::slice::from_raw_parts(first, (*list).mNumberBuffers as usize)
    }
}

fn usable(buffer: &AudioBuffer) -> bool {
    !buffer.mData.is_null() && buffer.mNumberChannels > 0
}

fn channel_count(buffers: &[AudioBuffer]) -> usize {
    buffers
        .iter()
        .filter(|b| usable(b))
        .map(|b| b.mNumberChannels as usize)
        .sum()
}

/// Finds channel `index` counting across all buffers, whether they are interleaved or not.
fn channel(buffers: &[AudioBuffer], mut index: usize) -> Option<Channel> {
    for buffer in buffers.iter().filter(|b| usable(b)) {
        let channels = buffer.mNumberChannels as usize;
        if index < channels {
            return Some(Channel {
                data: unsafe { buffer.mData.cast::<f32>().add(index) },
                stride: channels,
                frames: buffer.mDataByteSize as usize / (size_of::<f32>() * channels),
            });
        }
        index -= channels;
    }
    None
}

fn silence(buffers: &[AudioBuffer]) {
    for buffer in buffers.iter().filter(|b| usable(b)) {
        unsafe { std::ptr::write_bytes(buffer.mData.cast::<u8>(), 0, buffer.mDataByteSize as usize) };
    }
}

unsafe extern "C-unwind" fn io_proc(
    _device: AudioObjectID,
    _now: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    _input_time: NonNull<AudioTimeStamp>,
    output: NonNull<AudioBufferList>,
    _output_time: NonNull<AudioTimeStamp>,
    client: *mut c_void,
) -> c_int {
    let callback = unsafe { &mut *client.cast::<Callback>() };
    let input = unsafe { buffers(input.as_ptr()) };
    let output = unsafe { buffers(output.as_ptr()) };
    silence(output);
    if callback.meters.failed() {
        return 0;
    }
    // A panic must not unwind into Core Audio. Play silence instead, and let the window
    // know so it can start a fresh engine.
    if std::panic::catch_unwind(AssertUnwindSafe(|| process(callback, input, output))).is_err() {
        silence(output);
        callback.meters.failed.store(true, Ordering::Relaxed);
    }
    0
}

/// Runs the tap's stereo input through the chain into the output, which starts silent.
fn process(callback: &mut Callback, input: &[AudioBuffer], output: &[AudioBuffer]) {
    let mut latest = None;
    while let Ok(params) = callback.params.pop() {
        latest = Some(params);
    }
    if let Some(params) = latest {
        // Starting, stopping or editing a sweep takes effect from the next sample.
        match params.sweep {
            Some(sweep) => {
                let restart = callback
                    .sweep
                    .as_ref()
                    .is_none_or(|open| open.params() != sweep);
                if restart {
                    callback.sweep = Some(SweepGenerator::new(sweep, callback.sample_rate));
                    callback.meters.sweep_finished.store(0, Ordering::Relaxed);
                }
            }
            None => callback.sweep = None,
        }
        callback.chain.set_params(&params);
    }
    for app in &mut callback.apps {
        let mut latest = None;
        while let Ok(params) = app.params.pop() {
            latest = Some(params);
        }
        if let Some(params) = latest {
            app.chain.set_params(&params);
        }
    }

    // The taps' stereo streams come after any input streams of the output device itself:
    // the main one, then one for each app.
    let in_channels = channel_count(input);
    let apps = if in_channels >= 2 * (1 + callback.apps.len()) { callback.apps.len() } else { 0 };
    let first = in_channels.saturating_sub(2 * (1 + apps));
    let (Some(in_l), Some(in_r)) = (channel(input, first), channel(input, first + 1)) else {
        return;
    };
    let mut app_inputs: [Option<(Channel, Channel)>; MAX_APP_RULES] = [None; MAX_APP_RULES];
    for (app, slot) in app_inputs.iter_mut().enumerate().take(apps) {
        let at = first + 2 * (app + 1);
        *slot = channel(input, at).zip(channel(input, at + 1));
    }
    let Some(out_l) = channel(output, callback.left).or_else(|| channel(output, 0)) else {
        return;
    };
    let out_r = callback.right.and_then(|right| channel(output, right));

    let frames = in_l
        .frames
        .min(in_r.frames)
        .min(out_l.frames)
        .min(out_r.map_or(usize::MAX, |c| c.frames))
        .min(app_inputs.iter().flatten().map(|(l, r)| l.frames.min(r.frames)).min().unwrap_or(usize::MAX));
    let sweeping = callback.sweep.as_ref().is_some_and(|sweep| !sweep.is_complete());
    let (mut in_peak, mut out_peak) = (0f32, 0f32);
    let spectrum = callback.meters.spectrum_on.load(Ordering::Relaxed);
    for i in 0..frames {
        // While a sweep plays, it replaces the tapped audio: the system is muted, so the
        // tone is the only thing to listen to. When it ends, the tapped audio resumes.
        let x = match callback.sweep.as_mut().filter(|sweep| !sweep.is_complete()) {
            Some(sweep) => {
                let sample = sweep.advance_sample();
                [sample, sample]
            }
            None => {
                let x = unsafe {
                    [*in_l.data.add(i * in_l.stride), *in_r.data.add(i * in_r.stride)]
                };
                // Only the music is measured, never a sweep. A full queue drops the reading.
                if let Some(reading) = callback.analyzer.tick((x[0] + x[1]) * 0.5) {
                    let _ = callback.readings.push(reading);
                }
                x
            }
        };
        unsafe {
            let mut y = callback.chain.tick(x);
            in_peak = in_peak.max(x[0].abs()).max(x[1].abs());
            // Each app's audio through its own chain, mixed in. A sweep silences them all.
            for (app, input) in callback.apps.iter_mut().zip(app_inputs) {
                let Some((l, r)) = input else {
                    continue;
                };
                let a = if sweeping { [0.0; 2] } else { [*l.data.add(i * l.stride), *r.data.add(i * r.stride)] };
                let z = app.chain.tick(a);
                in_peak = in_peak.max(a[0].abs()).max(a[1].abs());
                y = [y[0] + z[0], y[1] + z[1]];
            }
            out_peak = out_peak.max(y[0].abs()).max(y[1].abs());
            if spectrum {
                let _ = callback.spectrum.push((y[0] + y[1]) * 0.5);
            }
            match out_r {
                Some(out_r) => {
                    *out_l.data.add(i * out_l.stride) = y[0];
                    *out_r.data.add(i * out_r.stride) = y[1];
                }
                None => *out_l.data.add(i * out_l.stride) = (y[0] + y[1]) * 0.5,
            }
        }
    }
    match &callback.sweep {
        Some(sweep) if !sweep.is_complete() => {
            Meters::set_sweep(&callback.meters.sweep_freq, sweep.current_freq());
            Meters::set_sweep(&callback.meters.sweep_progress, sweep.progress());
        }
        finished => {
            Meters::set_sweep(&callback.meters.sweep_freq, 0.0);
            Meters::set_sweep(&callback.meters.sweep_progress, 0.0);
            if let Some(sweep) = finished {
                callback.meters.sweep_finished.store(sweep.params().run, Ordering::Relaxed);
            }
        }
    }
    callback.chain.flush_denormals();
    callback.apps.iter_mut().for_each(|app| app.chain.flush_denormals());
    callback.analyzer.flush_denormals();
    Meters::raise(&callback.meters.input, in_peak);
    Meters::raise(&callback.meters.output, out_peak);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `blocks` IO cycles of 512 stereo frames of silent input and returns the
    /// output's peak.
    fn run(callback: &mut Callback, blocks: usize) -> f32 {
        let mut input = vec![0f32; 1024];
        let mut output = vec![0f32; 1024];
        let buffer = |data: &mut Vec<f32>| AudioBuffer {
            mNumberChannels: 2,
            mDataByteSize: (data.len() * 4) as u32,
            mData: data.as_mut_ptr().cast(),
        };
        let mut peak = 0f32;
        for _ in 0..blocks {
            let (i, o) = ([buffer(&mut input)], [buffer(&mut output)]);
            silence(&o);
            process(callback, &i, &o);
            peak = output.iter().fold(peak, |m, s| m.max(s.abs()));
        }
        peak
    }

    #[test]
    fn a_sweep_played_to_its_end_does_not_play_again() {
        let mut state = crate::state::EqState::default();
        state.sweep.duration = 0.5;
        state.sweep.toggle();
        let (mut producer, consumer) = rtrb::RingBuffer::new(4);
        let meters = Arc::new(Meters::default());
        let (reading_producer, mut readings) = rtrb::RingBuffer::new(600);
        let mut callback = Callback {
            chain: Chain::new(48_000.0, &ChainParams::from_state(&state, 48_000.0)),
            params: consumer,
            apps: Vec::new(),
            meters: meters.clone(),
            left: 0,
            right: Some(1),
            sweep: None,
            sample_rate: 48_000.0,
            spectrum: rtrb::RingBuffer::new(4).0,
            analyzer: Analyzer::new(48_000.0),
            readings: reading_producer,
        };
        let params = ChainParams::from_state(&state, 48_000.0);
        producer.push(params).unwrap();
        assert!(run(&mut callback, 10) > 0.1, "the sweep plays");
        assert!(meters.sweep_position().is_some());
        assert!(readings.pop().is_err(), "smart EQ never measures the sweep");
        run(&mut callback, 50);
        assert_eq!(meters.sweep_finished(), state.sweep.run);
        assert!(meters.sweep_position().is_none());
        // The same run again, as any later edit would send while the switch is still on.
        producer.push(params).unwrap();
        assert_eq!(run(&mut callback, 20), 0.0, "a finished run stays finished");
        // Switched on again: a new run plays.
        state.sweep.toggle();
        state.sweep.toggle();
        producer.push(ChainParams::from_state(&state, 48_000.0)).unwrap();
        assert!(run(&mut callback, 10) > 0.1, "a new run plays");
        assert_eq!(meters.sweep_finished(), 0);
    }

    /// Parameters that turn the audio down by `db` and change nothing else, or, with None,
    /// leave it alone.
    fn gain(db: Option<f32>) -> ChainParams {
        let mut state = crate::state::EqState::default();
        state.bands.clear();
        state.clip_protection = false;
        match db {
            Some(db) => state.preamp_db = db,
            None => state.bypass = true,
        }
        ChainParams::from_state(&state, 48_000.0)
    }

    /// Runs one IO cycle of 512 frames with a constant level on each of the main tap and
    /// the app taps, after the device's own two input channels, and returns the left output
    /// at the end.
    fn mix(callback: &mut Callback, levels: &[f32]) -> f32 {
        let channels = 2 + 2 * levels.len();
        let mut input = vec![0f32; 512 * channels];
        for frame in input.chunks_mut(channels) {
            for (tap, level) in levels.iter().enumerate() {
                frame[2 + 2 * tap] = *level;
                frame[3 + 2 * tap] = *level;
            }
        }
        let mut output = vec![0f32; 1024];
        let buffer = |data: &mut Vec<f32>, channels: usize| AudioBuffer {
            mNumberChannels: channels as u32,
            mDataByteSize: (data.len() * 4) as u32,
            mData: data.as_mut_ptr().cast(),
        };
        let (i, o) = ([buffer(&mut input, channels)], [buffer(&mut output, 2)]);
        silence(&o);
        process(callback, &i, &o);
        output[1022]
    }

    #[test]
    fn each_app_plays_through_its_own_chain_and_is_mixed_in() {
        let (_main, consumer) = rtrb::RingBuffer::new(4);
        let (mut app_params, app_consumer) = rtrb::RingBuffer::new(4);
        let mut callback = Callback {
            // The main EQ halves the level; the app plays as it is.
            chain: Chain::new(48_000.0, &gain(Some(-20.0 * 2f32.log10()))),
            params: consumer,
            apps: vec![AppChain { chain: Chain::new(48_000.0, &gain(None)), params: app_consumer }],
            meters: Arc::new(Meters::default()),
            left: 0,
            right: Some(1),
            sweep: None,
            sample_rate: 48_000.0,
            spectrum: rtrb::RingBuffer::new(4).0,
            analyzer: Analyzer::new(48_000.0),
            readings: rtrb::RingBuffer::new(4).0,
        };
        let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
        assert!(near(mix(&mut callback, &[0.4, 0.0]), 0.2), "the main tap through the main EQ");
        assert!(near(mix(&mut callback, &[0.0, 0.3]), 0.3), "the app as it is");
        assert!(near(mix(&mut callback, &[0.4, 0.3]), 0.5), "both, mixed");

        // The app's preset changes on its own.
        app_params.push(gain(Some(-20.0 * 4f32.log10()))).unwrap();
        for _ in 0..40 {
            mix(&mut callback, &[0.0, 0.4]);
        }
        assert!(near(mix(&mut callback, &[0.0, 0.4]), 0.1));

        // With fewer channels than taps, the main tap is still the last pair.
        assert!(near(mix(&mut callback, &[]), 0.0));
    }

    #[test]
    fn start_errors_say_what_went_wrong() {
        let code = |s: &[u8; 4]| i32::from_be_bytes(*s);
        assert_eq!(
            start_error(code(b"!hog")),
            "Could not start audio processing: another app has exclusive use of the output ('!hog')"
        );
        assert_eq!(start_error(-50), "Could not start audio processing (error -50)");
    }
}
