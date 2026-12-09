use crate::ab::Ab;
use crate::appkit;
use crate::audio::devices;
use crate::audio::engine::Engine;
use crate::dsp::chain::ChainParams;
use crate::dsp::spectrum::{self, Spectrum};
use crate::history::History;
use crate::export;
use crate::headphones::{self, Headphone};
use crate::hotkeys::{self, Hotkeys};
use crate::import;
use crate::login;
use crate::menu::{AppMenu, Command, MenuState};
use crate::compare::{Against, Compare};
use crate::rules;
use crate::smart::{self, Smart};
use crate::state::{LoadProblem, MAX_BANDS, MAX_PRESET_NAME, Mode, Settings};
use crate::ui::controls::{Level, Status};
use crate::ui::presets::{self, Dialog, Outcome, PresetAction};
use crate::tray;
use crate::ui::{self, AbRequest, AbView, View, listen, panel, theme};
use crate::update;
use eframe::egui::{self, Pos2, Rect, ViewportCommand, Vec2, pos2, vec2};
use objc2_core_audio::AudioObjectID;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

const DEVICE_POLL: Duration = Duration::from_millis(500);
/// How often loudness compensation reads the volume, so it follows the volume keys.
const VOLUME_POLL: Duration = Duration::from_millis(250);
/// Frame interval while the meter moves. Otherwise the window wakes at the device poll.
const METER_FRAME: Duration = Duration::from_millis(50);
const ACCENT_POLL: Duration = Duration::from_secs(1);
const SAVE_DELAY: Duration = Duration::from_secs(1);
/// How often what smart EQ learns about your music is written out while it plays.
const LIBRARY_SAVE: Duration = Duration::from_secs(60);
/// After a failed save, when to try again.
const SAVE_RETRY: Duration = Duration::from_secs(10);
/// Pauses before retrying an output that would not start: the first, doubling to the last.
const RETRY_FIRST: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(60);
const CLIP_HOLD: Duration = Duration::from_secs(2);
const SILENCE_HINT_AFTER: Duration = Duration::from_secs(8);
const NOTICE_HOLD: Duration = Duration::from_secs(6);
/// The full window's size when it has none saved.
const FULL_SIZE: Vec2 = vec2(1120.0, 640.0);
const FULL_MIN_SIZE: Vec2 = vec2(640.0, 440.0);
/// The panel's height before its content has been measured.
const PANEL_HEIGHT: f32 = 470.0;
/// The panel's own window, used while the full window is open.
const PANEL_TITLE: &str = "EQ Menu";
/// A click on the menu bar icon this soon after the panel closed is the click that closed
/// it, which would otherwise open it again.
const PANEL_REOPEN_AFTER: Duration = Duration::from_millis(400);
/// How long a message about lost or unsaved settings stays.
const WARNING_HOLD: Duration = Duration::from_secs(20);
const DEFAULT_SAMPLE_RATE: f64 = 48_000.0;
/// Meter fall rate in dB per second.
const METER_DECAY: f32 = 40.0;
/// The meter's empty end. Below it there is nothing to animate.
const METER_FLOOR_DB: f32 = -60.0;

/// A message shown in place of the device for a while.
struct Notice {
    text: String,
    shown: Instant,
    hold: Duration,
    /// The history serial at which the message's Undo still undoes its edit.
    undo: Option<u64>,
}

/// The menu bar panel, while it is open.
#[derive(Clone, Copy, Debug)]
struct Panel {
    /// Shown in the main window, which is closed otherwise and takes the panel's shape.
    /// While the full window is open, the panel has a window of its own.
    in_main: bool,
    /// Top left, in points, under the menu bar icon.
    at: Pos2,
    /// It has had the keyboard focus, so losing it means the user clicked elsewhere.
    focused: bool,
    /// The content's height in points, which the window follows.
    height: f32,
}

/// Apps playing through a preset of their own: each one's bundle ID and processes.
type AppTaps = Vec<(String, Vec<AudioObjectID>)>;

struct Running {
    engine: Engine,
    /// The apps the engine taps apart from the rest, in the order of its app chains.
    apps: AppTaps,
    /// The output device's own sample rate when the engine started.
    device_rate: Option<f64>,
    device_name: String,
}

/// An engine start in progress on another thread, and the output it is for. It returns
/// once something plays, or once the system's audio capture prompt is answered.
struct Starting {
    receiver: mpsc::Receiver<Result<Running, String>>,
    device: AudioObjectID,
    rate: Option<f64>,
    apps: AppTaps,
    since: Instant,
}

/// The output that last failed, which is retried less and less often until it works or
/// another output takes over.
struct Failure {
    device: AudioObjectID,
    rate: Option<f64>,
    count: u32,
    retry_at: Instant,
}

pub struct App {
    settings: Settings,
    selected: Option<usize>,
    /// The preset sheet, while one is open.
    dialog: Option<Dialog>,
    running: Option<Running>,
    starting: Option<Starting>,
    failure: Option<Failure>,
    error: Option<String>,
    notice: Option<Notice>,
    /// Why the settings could not be loaded, shown once the window is first seen.
    startup_warning: Option<String>,
    /// A message for an edit made this frame, waiting for the edit to become an undo step.
    undoable: Option<String>,
    /// The Undo next to a message was clicked. It runs with the menu commands, before the
    /// next round of edits, so it is not itself recorded as an edit.
    undo_requested: bool,
    /// Parameters the audio thread has not accepted yet.
    unsent: bool,
    /// When to write the settings, which have changed since they were last saved.
    save_at: Option<Instant>,
    /// The last save failed and the user has been told.
    save_failed: bool,
    last_device_poll: Option<Instant>,
    /// The output's volume, read every [`VOLUME_POLL`] while loudness compensation is on.
    volume_db: Option<f32>,
    last_volume_poll: Option<Instant>,
    output_db: f32,
    clipped_at: Option<Instant>,
    /// When the engine first started, cleared once any audio arrives through the tap.
    waiting_for_audio: Option<Instant>,
    heard_audio: bool,
    last_frame: Instant,
    last_accent_poll: Instant,
    history: History,
    /// Absent only if the menu bar could not be built.
    menu: Option<AppMenu>,
    /// Absent only if the system would not take shortcuts at all.
    hotkeys: Option<Hotkeys>,
    open_at_login: bool,
    /// The window is closed and EQ is running from the menu bar.
    hidden: bool,
    /// Another app has been in front since the window was hidden, so EQ coming to the
    /// foreground again means the user asked for it, from the Dock for instance.
    left_foreground: bool,
    quitting: bool,
    /// The sweep parameter panel is open.
    sweep_open: bool,
    /// The A/B comparison, once A has been set.
    ab: Option<Ab>,
    /// The audio processes, for the apps with a preset of their own.
    processes: devices::Processes,
    /// Whether the Apps & Outputs panel is open, and what it offers to add.
    rules_open: bool,
    rule_choices: ui::rules::Choices,
    /// The live spectrum drawn behind the curve.
    spectrum: Spectrum,
    /// The headphone picker is open, with this in its search field.
    headphone_search: Option<String>,
    /// Smart EQ following the song playing.
    smart: Smart,
    /// When what smart EQ learned was last written out.
    library_saved_at: Instant,
    /// The Smart EQ & Compare window is open, with this comparison. Closed, you hear your
    /// own sound.
    listen: Option<Compare>,
    /// The menu bar panel, while it is open.
    panel: Option<Panel>,
    /// When the panel last closed.
    panel_closed_at: Option<Instant>,
    /// The main window has the panel's shape, kept until the full window is shown again.
    main_is_panel: bool,
    /// The full window's last place and size, to give back after it was the panel.
    full_rect: Option<Rect>,
    /// Left clicks on the menu bar icon.
    tray_clicks: mpsc::Receiver<(f64, f64)>,
}

impl App {
    pub fn new(ctx: &egui::Context, settings: Settings, problem: Option<LoadProblem>) -> Self {
        App {
            hidden: settings.window_hidden,
            // Opening the app by hand puts it in front, which shows the window at once.
            left_foreground: true,
            quitting: false,
            open_at_login: login::enabled(),
            settings,
            selected: None,
            dialog: None,
            running: None,
            starting: None,
            failure: None,
            error: None,
            notice: None,
            startup_warning: problem.map(|p| p.to_string()),
            undoable: None,
            undo_requested: false,
            unsent: false,
            save_at: None,
            save_failed: false,
            last_device_poll: None,
            volume_db: None,
            last_volume_poll: None,
            output_db: -120.0,
            clipped_at: None,
            waiting_for_audio: None,
            heard_audio: false,
            last_frame: Instant::now(),
            last_accent_poll: Instant::now(),
            history: History::default(),
            sweep_open: false,
            ab: None,
            processes: devices::Processes::default(),
            rules_open: false,
            rule_choices: ui::rules::Choices::default(),
            spectrum: Spectrum::default(),
            headphone_search: None,
            smart: Smart::default(),
            library_saved_at: Instant::now(),
            listen: None,
            panel: None,
            panel_closed_at: None,
            main_is_panel: false,
            full_rect: None,
            tray_clicks: tray::clicks(ctx),
            menu: AppMenu::install(ctx)
                .inspect_err(|error| eprintln!("could not build the menu bar: {error}"))
                .ok(),
            hotkeys: Hotkeys::install(ctx)
                .inspect_err(|error| eprintln!("could not set up global shortcuts: {error}"))
                .ok(),
        }
    }

    fn sample_rate(&self) -> f64 {
        self.running
            .as_ref()
            .map_or(DEFAULT_SAMPLE_RATE, |r| r.engine.sample_rate)
    }

    /// Starts the engine, and restarts it when the default output device or its sample
    /// rate changes, or when processing stopped.
    fn follow_output_device(&mut self) {
        self.finish_starting();
        if let Some(running) = &self.running
            && running.engine.meters.failed()
        {
            let (device, rate) = (running.engine.output_device, running.device_rate);
            self.running = None;
            self.fail(device, rate, "Audio processing stopped unexpectedly".into());
        }
        if self.last_device_poll.is_some_and(|t| t.elapsed() < DEVICE_POLL) {
            return;
        }
        self.last_device_poll = Some(Instant::now());

        let Some(device) = devices::default_output_device() else {
            self.running = None;
            self.starting = None;
            self.error = Some("No output device".into());
            return;
        };
        let device_rate = devices::sample_rate(device);
        // The engine restarts when an app with a preset of its own starts or stops playing.
        let apps = if self.settings.rules.apps.is_empty() {
            Vec::new()
        } else {
            rules::taps(&self.settings.rules, &self.processes.list())
        };
        // A start waiting for an output that is no longer the default is dropped. Its thread
        // then cannot hand the engine over, and drops it as soon as the start returns.
        if let Some(starting) = &self.starting {
            if starting.device == device && starting.rate == device_rate && starting.apps == apps {
                return;
            }
            self.starting = None;
        }
        if self.running.as_ref().is_some_and(|r| {
            r.engine.output_device == device && r.device_rate == device_rate && r.apps == apps
        }) {
            return;
        }
        // An output that failed is tried again after a pause, not on every poll.
        if self
            .failure
            .as_ref()
            .is_some_and(|f| f.device == device && f.rate == device_rate && Instant::now() < f.retry_at)
        {
            return;
        }

        let uid = devices::device_uid(device).map(|uid| uid.to_string());
        let switched = uid.as_deref().is_some_and(|uid| self.settings.current_device() != Some(uid));
        let new_output = uid.as_ref().is_some_and(|uid| self.settings.is_new_output(uid));
        if let Some(uid) = &uid
            && self.settings.switch_device(uid)
        {
            // Each device has its own curve, so undo does not reach across the switch, and
            // an A remembered on another device's curve means nothing here.
            self.history.clear();
            self.ab = None;
            self.notice = None;
            self.selected = None;
            self.mark_changed();
        }
        if switched
            && let Some(rule) = uid.as_deref().and_then(|uid| self.settings.rules.output(uid))
            && self.settings.active_preset.as_deref() == Some(&rule.preset)
        {
            let text = format!("Loaded \u{201c}{}\u{201d} for {}", rule.preset, rule.name);
            self.notify(text);
        }
        // Headphones used for the first time get their correction, if they are in the list.
        // A curve someone already set up is never replaced: only a new output, which would
        // otherwise inherit the last one's curve, or a flat one gets it, and never one with
        // a preset chosen for it.
        let has_rule = uid.as_deref().is_some_and(|uid| self.settings.rules.output(uid).is_some());
        if self.settings.first_check_of_output() {
            self.mark_changed();
            if !has_rule
                && (new_output || self.settings.is_flat())
                && let Some(headphone) =
                    devices::device_name(device).and_then(|name| headphones::match_device(&name))
            {
                let before = self.settings.clone();
                self.use_headphone(headphone);
                self.finish_edits(&before, false);
            }
        }

        // The old tap must be gone before a new one mutes the system again.
        self.running = None;
        // An error stays up while its output is retried, but not for another output.
        if !self.failure.as_ref().is_some_and(|f| f.device == device && f.rate == device_rate) {
            self.error = None;
        }
        // Starting can block for as long as the system's audio capture prompt is open, so
        // it runs off the UI thread and the window stays responsive.
        let (sender, receiver) = mpsc::channel();
        let state = self.settings.eq.clone();
        let app_states: Vec<_> = apps.iter().map(|(app, _)| self.settings.app_state(app)).collect();
        let taps = apps.clone();
        let (effects, volume_db) = (self.settings.effects, self.volume_db);
        std::thread::spawn(move || {
            let processes: Vec<_> = taps.iter().map(|(_, processes)| processes.clone()).collect();
            let started = Engine::start(device, &processes, |rate| {
                let with_effects = |state| ChainParams::from_state(state, rate).with_effects(&effects, volume_db, rate);
                (with_effects(&state), app_states.iter().map(with_effects).collect())
            })
                .map(|engine| Running {
                    engine,
                    apps: taps,
                    device_rate,
                    device_name: devices::device_name(device).unwrap_or_else(|| "Output".into()),
                });
            _ = sender.send(started);
        });
        self.starting = Some(Starting {
            receiver,
            device,
            rate: device_rate,
            apps,
            since: Instant::now(),
        });
    }

    fn finish_starting(&mut self) {
        let Some(starting) = &self.starting else {
            return;
        };
        let result = match starting.receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            // The thread ended without an answer, which only a panic does.
            Err(mpsc::TryRecvError::Disconnected) => Err("Could not start audio processing".into()),
        };
        let Some(Starting { device, rate, .. }) = self.starting.take() else {
            return;
        };
        match result {
            Ok(running) => {
                self.running = Some(running);
                self.error = None;
                self.failure = None;
                // The bands may have changed while the engine was starting.
                self.unsent = true;
                if !self.heard_audio {
                    self.waiting_for_audio.get_or_insert_with(Instant::now);
                }
            }
            Err(error) => self.fail(device, rate, error),
        }
    }

    /// Shows why the output could not be used, and sets when to try it again.
    fn fail(&mut self, device: AudioObjectID, rate: Option<f64>, error: String) {
        let count = self
            .failure
            .as_ref()
            .filter(|f| f.device == device && f.rate == rate)
            .map_or(1, |f| f.count + 1);
        let delay = RETRY_FIRST.saturating_mul(1 << (count - 1).min(6)).min(RETRY_MAX);
        self.failure = Some(Failure {
            device,
            rate,
            count,
            retry_at: Instant::now() + delay,
        });
        self.error = Some(error);
    }

    fn read_meters(&mut self, dt: f32) {
        self.output_db = (self.output_db - METER_DECAY * dt).max(-120.0);
        let Some(running) = &self.running else {
            return;
        };
        let (input, output) = running.engine.meters.take();
        if input > 1e-5 {
            self.waiting_for_audio = None;
            self.heard_audio = true;
        }
        if output >= 1.0 {
            self.clipped_at = Some(Instant::now());
        }
        self.output_db = self.output_db.max(20.0 * output.max(1e-6).log10());
    }

    /// Analyses what played since the last frame, while the window shows the spectrum.
    /// Otherwise the audio thread stops queueing it.
    fn read_spectrum(&mut self, dt: f32) {
        let on = !self.hidden && self.settings.show_spectrum;
        let Some(running) = &mut self.running else {
            return;
        };
        running.engine.meters.show_spectrum(on);
        if on {
            let rate = running.engine.sample_rate;
            self.spectrum.update(&mut running.engine.spectrum, rate, dt);
        } else {
            self.spectrum.discard(&mut running.engine.spectrum);
        }
    }

    /// Feeds what the engine measured to smart EQ, and moves its filters along.
    fn follow_music(&mut self, dt: f32) {
        let Some(running) = &mut self.running else {
            return;
        };
        let settings = &mut self.settings.smart;
        let mut heard = false;
        while let Ok(reading) = running.engine.readings.pop() {
            if settings.enabled {
                self.smart.hear(&reading, &mut settings.library);
                heard = true;
            }
        }
        if self.smart.glide(settings, dt.min(1.0)) {
            self.unsent = true;
        }
        // What it learns is saved now and then, not with every reading.
        if heard && self.library_saved_at.elapsed() >= LIBRARY_SAVE {
            self.library_saved_at = Instant::now();
            self.save_at.get_or_insert(Instant::now() + SAVE_DELAY);
        }
    }

    fn status(&self) -> Status {
        if let Some(notice) = &self.notice
            && notice.shown.elapsed() < notice.hold
        {
            // Undo is offered only while nothing else has been done since.
            let undo = notice.undo.is_some_and(|serial| {
                serial == self.history.serial() && !self.history.has_pending()
            });
            return Status {
                text: notice.text.clone(),
                undo,
            };
        }
        let text = match (&self.running, &self.error) {
            (Some(r), _) => format!("{} · {:.1} kHz", r.device_name, r.engine.sample_rate / 1000.0),
            (None, Some(error)) => error.clone(),
            // Waiting for something to play, or for the audio capture prompt to be answered.
            (None, None) => "Waiting for audio…".into(),
        };
        Status { text, undo: false }
    }

    fn notify(&mut self, text: impl Into<String>) {
        self.notify_for(text, NOTICE_HOLD);
    }

    fn notify_for(&mut self, text: impl Into<String>, hold: Duration) {
        self.notice = Some(Notice {
            text: text.into(),
            shown: Instant::now(),
            hold,
            undo: None,
        });
    }

    fn push_changes(&mut self) {
        if self.unsent
            && let Some(running) = &mut self.running
        {
            let rate = running.engine.sample_rate;
            let without_smart = match &self.ab {
                Some(ab) => ab.params(&self.settings.eq, rate),
                None => ChainParams::from_state(&self.settings.eq, rate),
            }
            .with_effects(&self.settings.effects, self.volume_db, rate);
            // Smart EQ stays in the chain while it glides back to flat after being turned off.
            let mut params = without_smart;
            if self.settings.smart.active() || self.smart.gains != [0.0; smart::FILTERS] {
                params = params.with_smart(&self.smart.gains, rate);
            }
            if let Some(compare) = &self.listen {
                params = compare.params(&self.settings.eq, params, without_smart, rate);
            }
            self.unsent = !running.engine.send(params);
            for (index, (app, _)) in running.apps.iter().enumerate() {
                let params = ChainParams::from_state(&self.settings.app_state(app), rate)
                    .with_effects(&self.settings.effects, self.volume_db, rate);
                self.unsent |= !running.engine.send_app(index, params);
            }
        }
        if self.save_at.is_some_and(|t| Instant::now() >= t) {
            self.save();
        }
    }

    /// Follows the output's volume while loudness compensation needs it.
    fn read_volume(&mut self) {
        if !self.settings.effects.loudness {
            self.volume_db = None;
            self.last_volume_poll = None;
            return;
        }
        if self.last_volume_poll.is_some_and(|t| t.elapsed() < VOLUME_POLL) {
            return;
        }
        self.last_volume_poll = Some(Instant::now());
        let volume = devices::default_output_device().and_then(devices::volume_db);
        // Only a change big enough to move the filters is sent.
        let lift = |v: Option<f32>| v.map(crate::dsp::effects::loudness_db);
        if lift(volume) != lift(self.volume_db) {
            self.unsent = true;
        }
        self.volume_db = volume;
    }

    /// Registers the ⌃⌥⌘ shortcuts while they are switched on, and says which another app
    /// already holds.
    fn sync_shortcuts(&mut self) {
        let Some(hotkeys) = &mut self.hotkeys else {
            return;
        };
        let taken = hotkeys.set_enabled(self.settings.global_shortcuts);
        if !taken.is_empty() {
            let names: Vec<&str> = taken.iter().map(|name| name.split("  ").next().unwrap_or(name)).collect();
            self.notify_for(format!("Another app already uses {}", names.join(", ")), WARNING_HOLD);
        }
    }

    fn mark_changed(&mut self) {
        self.unsent = true;
        self.save_at = Some(Instant::now() + SAVE_DELAY);
    }

    fn preset_action(&mut self, action: PresetAction) {
        let own = presets::active_user_preset(&self.settings);
        match action {
            PresetAction::Select(index) => {
                let Some(name) = self.settings.preset(index).map(|p| p.name.clone()) else {
                    return;
                };
                // Applying a preset is an undo step of its own.
                self.history.commit();
                let before = self.settings.eq.curve();
                self.settings.apply_preset(index);
                self.selected = None;
                let text = format!("Applied {name}");
                if self.settings.eq.curve() == before {
                    self.notify(text);
                } else {
                    self.undoable = Some(text);
                }
            }
            PresetAction::Save => match own.and_then(|i| self.settings.preset(i)) {
                Some(preset) => {
                    let name = preset.name.clone();
                    match self.settings.save_preset(&name) {
                        Ok(()) => self.notify(format!("Saved {name}")),
                        Err(error) => self.notify(error.to_string()),
                    }
                }
                None => self.dialog = Some(Dialog::save_as(&self.settings)),
            },
            PresetAction::SaveAs => self.dialog = Some(Dialog::save_as(&self.settings)),
            PresetAction::Rename => self.dialog = own.and_then(|i| Dialog::rename(&self.settings, i)),
            PresetAction::Delete => self.dialog = own.and_then(|i| Dialog::delete(&self.settings, i)),
            PresetAction::RenameAt(index) => self.dialog = Dialog::rename(&self.settings, index),
            PresetAction::DeleteAt(index) => self.dialog = Dialog::delete(&self.settings, index),
            PresetAction::Headphones => {
                // Starts from the output in use, when it is a headphone in the list.
                let guess = self
                    .running
                    .as_ref()
                    .and_then(|r| headphones::match_device(&r.device_name))
                    .map(|h| h.name.to_owned());
                self.headphone_search = Some(guess.unwrap_or_default());
            }
            PresetAction::Import => {
                let file = rfd::FileDialog::new()
                    .set_title("Import an AutoEq or Equalizer APO file")
                    .add_filter("Equalizer APO", &["txt"])
                    .pick_file();
                if let Some(path) = file {
                    self.import(&path);
                }
            }
            PresetAction::Export => self.export(),
        }
    }

    /// Saves the current sound as an Equalizer APO file, for other equalizers.
    fn export(&mut self) {
        let name = self.settings.active_preset.clone().unwrap_or_else(|| "EQ".into());
        let Some(path) = rfd::FileDialog::new()
            .set_title("Export for Equalizer APO, AutoEq, Peace or Wavelet")
            .set_file_name(export::file_name(&name, self.settings.eq.mode))
            .add_filter("Equalizer APO", &["txt"])
            .save_file()
        else {
            return;
        };
        let text = export::equalizer_apo(&self.settings.eq, &name);
        match std::fs::write(&path, text) {
            Ok(()) => {
                let file = path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
                self.notify(format!("Exported “{file}”"));
            }
            Err(error) => self.notify_for(format!("Could not export: {error}"), WARNING_HOLD),
        }
    }

    /// Puts a headphone's correction on the current output, as a preset named after it.
    /// Choosing the same headphone again applies that preset rather than adding another.
    fn use_headphone(&mut self, headphone: &Headphone) {
        let curve = headphone.curve();
        let name: String = headphone.name.chars().take(MAX_PRESET_NAME).collect();
        let name = name.trim().to_owned();
        self.history.commit();
        let existing = self.settings.all_presets().position(|p| {
            p.name == name && p.curve.bands == curve.bands && p.curve.preamp_db == curve.preamp_db
        });
        let result = match existing {
            Some(index) => {
                self.settings.apply_preset(index);
                Ok(name.clone())
            }
            None => self.settings.import_preset(&name, &curve),
        };
        match result {
            Ok(name) => {
                self.selected = None;
                self.undoable = Some(format!("Using the {name} correction"));
            }
            Err(error) => self.notify(format!("Could not use {name}: {error}")),
        }
    }

    /// Loads an Equalizer APO file as a preset named after it.
    fn import(&mut self, path: &Path) {
        let notice = match import::read(path) {
            Ok((name, imported)) => match self.settings.import_preset(&name, &imported.curve) {
                Ok(name) => {
                    self.selected = None;
                    match imported.skipped {
                        0 => format!("Imported “{name}”"),
                        1 => format!("Imported “{name}”, 1 filter skipped"),
                        n => format!("Imported “{name}”, {n} filters skipped"),
                    }
                }
                Err(error) => format!("Could not import “{name}”: {error}"),
            },
            Err(error) => error,
        };
        self.notify(notice);
    }

    /// Follows up on a preset sheet that was confirmed.
    fn dialog_done(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Saved(name) => self.notify(format!("Saved {name}")),
            Outcome::Renamed { old, new } => self.history.rekey(&old, Some(&new)),
            Outcome::Deleted(name) => {
                self.history.rekey(&name, None);
                self.notify(format!("Deleted {name}"));
            }
        }
    }

    fn show_window(&mut self, ctx: &egui::Context) {
        if self.panel.is_some_and(|panel| panel.in_main) {
            self.panel = None;
        }
        if std::mem::take(&mut self.main_is_panel) {
            self.restore_full_shape(ctx);
        }
        self.hidden = false;
        self.settings.window_hidden = false;
        self.mark_changed();
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
        appkit::activate();
    }

    /// Closes the window but keeps equalizing, reachable from the menu bar and the Dock.
    fn hide_window(&mut self, ctx: &egui::Context) {
        if !self.main_is_panel {
            self.full_rect = full_rect(ctx);
        }
        self.hidden = true;
        self.left_foreground = false;
        self.settings.window_hidden = true;
        self.mark_changed();
        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        appkit::hide();
    }

    /// Opens the panel under the menu bar icon, whose left edge and width in pixels are
    /// given, or closes it if it is open.
    fn tray_clicked(&mut self, ctx: &egui::Context, (left, width): (f64, f64)) {
        if self.panel.is_some() {
            self.close_panel(ctx);
            return;
        }
        if self.panel_closed_at.is_some_and(|t| t.elapsed() < PANEL_REOPEN_AFTER) {
            return;
        }
        let screen = appkit::screen_at_pointer();
        let scale = f64::from(screen.map_or(2.0, |s| s.scale));
        let center = ((left + width / 2.0) / scale) as f32;
        let at = panel_position(center, screen.map(|s| s.visible));
        let in_main = self.hidden;
        let height = PANEL_HEIGHT;
        self.panel = Some(Panel { in_main, at, focused: false, height });
        if in_main {
            self.main_is_panel = true;
            ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(Vec2::ZERO));
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(panel::WIDTH, height)));
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(at));
            ctx.send_viewport_cmd(ViewportCommand::Resizable(false));
            ctx.send_viewport_cmd(ViewportCommand::WindowLevel(egui::viewport::WindowLevel::AlwaysOnTop));
            appkit::show_window_buttons("EQ", false);
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
        appkit::activate();
    }

    fn close_panel(&mut self, ctx: &egui::Context) {
        let Some(panel) = self.panel.take() else {
            return;
        };
        self.panel_closed_at = Some(Instant::now());
        if panel.in_main {
            // Back to running from the menu bar, without the window showing again.
            self.left_foreground = false;
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            appkit::hide();
        }
        // A panel with a window of its own closes by not being shown again.
    }

    /// Gives the main window its full place and size back after it was the panel.
    fn restore_full_shape(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(ViewportCommand::WindowLevel(egui::viewport::WindowLevel::Normal));
        ctx.send_viewport_cmd(ViewportCommand::Resizable(true));
        ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(FULL_MIN_SIZE));
        let rect = self.full_rect.unwrap_or_else(|| {
            // Never shown yet: centered on the display in use.
            let [x, y, w, h] = appkit::screen_at_pointer().map_or([0.0, 25.0, 1440.0, 875.0], |s| s.visible);
            Rect::from_center_size(pos2(x + w / 2.0, y + h / 2.0), FULL_SIZE)
        });
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(rect.size()));
        ctx.send_viewport_cmd(ViewportCommand::OuterPosition(rect.min));
        appkit::show_window_buttons("EQ", true);
    }

    /// Lays out the panel's content and acts on what it asks. Returns the height the
    /// content needs, in points.
    fn panel_ui(&mut self, ui: &mut egui::Ui) -> f32 {
        let view = panel::PanelView {
            output: self.running.as_ref().map(|r| r.device_name.as_str()),
            silent: self.silent(),
            gains: self.smart.gains,
        };
        let p = theme::palette(ui);
        let frame = egui::Frame::new().fill(p.window).inner_margin(egui::Margin::same(panel::MARGIN));
        let mut actions = Vec::new();
        let mut height = 0.0;
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            actions = panel::show(ui, &mut self.settings, &view);
            height = ui.min_rect().height() + 2.0 * f32::from(panel::MARGIN);
        });
        let ctx = ui.ctx().clone();
        for action in actions {
            match action {
                panel::Action::AllowAudio => {
                    appkit::open_audio_capture_settings();
                    self.close_panel(&ctx);
                }
                panel::Action::OpenFull => {
                    if self.panel.is_some_and(|panel| panel.in_main) {
                        // The main window turns back into the full window.
                        self.show_window(&ctx);
                    } else {
                        // The full window is already open behind the panel's own window.
                        self.close_panel(&ctx);
                        ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, ViewportCommand::Focus);
                        appkit::activate();
                    }
                }
                panel::Action::Close => self.close_panel(&ctx),
                panel::Action::Quit => {
                    self.quitting = true;
                    self.save();
                    ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, ViewportCommand::Close);
                }
            }
        }
        height.max(1.0)
    }

    /// Closes the panel once it has lost the focus to a click elsewhere.
    fn follow_panel_focus(&mut self, ctx: &egui::Context, focused: Option<bool>) {
        let Some(panel) = &mut self.panel else {
            return;
        };
        match focused {
            Some(true) => panel.focused = true,
            Some(false) if panel.focused => self.close_panel(ctx),
            _ => {}
        }
    }

    /// Either running without a sound, or still waiting to start since EQ opened, which is
    /// also what a refused audio capture prompt looks like.
    fn silent(&self) -> bool {
        (self.running.is_some() && self.waiting_for_audio.is_some_and(|t| t.elapsed() > SILENCE_HINT_AFTER))
            || (!self.heard_audio && self.starting.as_ref().is_some_and(|s| s.since.elapsed() > SILENCE_HINT_AFTER))
    }

    fn toggle_login(&mut self) {
        if let Err(error) = login::set_enabled(!self.open_at_login) {
            self.notify(format!("Could not change Open at Login: {error}"));
        }
        self.open_at_login = login::enabled();
        // macOS may hold a new login item until the user allows it.
        if self.open_at_login && login::needs_approval() {
            self.notify_for("To open EQ at login, allow it under Login Items in System Settings", WARNING_HOLD);
            login::open_settings();
        }
    }

    /// Runs what was chosen from the menus since the last call. A drag in the window can
    /// span this call, and `gesture_active` keeps it from ending the drag's undo step.
    fn run_commands(&mut self, ctx: &egui::Context, gesture_active: bool) {
        let mut commands = self.menu.as_mut().map(AppMenu::take_commands).unwrap_or_default();
        commands.extend(self.hotkeys.as_ref().map(Hotkeys::take_commands).unwrap_or_default());
        // A preset step becomes the preset it lands on.
        let count = self.settings.all_presets().count();
        for command in &mut commands {
            if let Command::StepPreset(step) = *command {
                *command = match hotkeys::step_preset(self.settings.active_index(), count, step) {
                    Some(index) => Command::Preset(PresetAction::Select(index)),
                    None => Command::StepPreset(0),
                };
            }
        }
        if std::mem::take(&mut self.undo_requested) {
            commands.insert(0, Command::Undo);
        }
        if commands.is_empty() {
            // Nothing can have changed, but a gesture that ended still ends its undo step.
            if !gesture_active {
                self.history.commit();
            }
            self.push_changes();
            return;
        }
        // Undo and redo replace the state outright, so they are not themselves recorded.
        for command in &commands {
            match command {
                Command::Undo => self.undo(),
                Command::Redo if self.history.redo(&mut self.settings) => {
                    self.selected = None;
                    self.mark_changed();
                }
                _ => {}
            }
        }

        let before = self.settings.clone();
        for command in commands {
            match command {
                Command::ToggleBypass => self.settings.eq.bypass = !self.settings.eq.bypass,
                Command::AddBand => {
                    if self.settings.eq.mode == Mode::Parametric {
                        self.settings.eq.add_band(&mut self.selected);
                    }
                }
                Command::DeleteBand => {
                    if let Some(index) = self.selected.take()
                        && index < self.settings.eq.bands.len()
                    {
                        let number = crate::ui::bands_by_frequency(&self.settings.eq.bands)
                            .iter()
                            .position(|&i| i == index)
                            .map(|p| p + 1)
                            .unwrap_or(index + 1);
                        self.settings.eq.bands.remove(index);
                        self.undoable = Some(format!("Band {number} deleted"));
                    }
                }
                Command::RemoveAllBands => {
                    if self.settings.eq.mode == Mode::Parametric && !self.settings.eq.bands.is_empty() {
                        self.settings.eq.bands.clear();
                        self.selected = None;
                        self.undoable = Some("All bands removed".into());
                    }
                }
                Command::Reset => {
                    if self.settings.eq.can_reset() {
                        self.settings.eq.reset();
                        self.selected = None;
                        self.undoable = Some(match self.settings.eq.mode {
                            Mode::Parametric => "Bands and preamp reset".into(),
                            Mode::Graphic => "Sliders and preamp reset".into(),
                        });
                    }
                }
                Command::SetMode(mode) => {
                    if self.settings.eq.mode != mode {
                        self.settings.eq.mode = mode;
                        self.selected = None;
                    }
                }
                Command::TogglePerDevice => self.settings.per_device = !self.settings.per_device,
                Command::Preset(action) => {
                    // The sheets and the file panel need the window.
                    if self.hidden && !matches!(action, PresetAction::Select(_)) {
                        self.show_window(ctx);
                    }
                    self.preset_action(action);
                }
                Command::ShowWindow => self.show_window(ctx),
                Command::ToggleLogin => self.toggle_login(),
                Command::Quit => {
                    self.quitting = true;
                    self.save();
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
                Command::SetAbReference => self.ab_request(AbRequest::Set),
                Command::ToggleAb => self.ab_request(AbRequest::Toggle),
                Command::ToggleSmart => self.toggle_smart(),
                Command::ToggleHeavy => self.toggle_heavy(),
                Command::OpenListen => {
                    self.show_window(ctx);
                    self.listen.get_or_insert_with(|| Compare::new(Against::Original));
                }
                Command::SetCrossfeed(level) => self.settings.effects.crossfeed = level,
                Command::ToggleLoudness => {
                    self.settings.effects.loudness = !self.settings.effects.loudness;
                }
                Command::ToggleShortcuts => self.settings.global_shortcuts = !self.settings.global_shortcuts,
                Command::Undo | Command::Redo | Command::StepPreset(_) => {}
            }
        }
        self.finish_edits(&before, gesture_active);
    }

    fn undo(&mut self) {
        if self.history.undo(&mut self.settings) {
            self.selected = None;
            self.mark_changed();
        }
    }

    /// Call with the settings from before a round of edits, to save, send and record them.
    fn finish_edits(&mut self, before: &Settings, gesture_active: bool) {
        if self.settings != *before {
            self.settings.eq.clamp();
            self.mark_changed();
            // You hear what you are changing.
            let eq = (&before.eq, &self.settings.eq);
            if let Some(ab) = &mut self.ab
                && (crate::history::edited(eq.0, eq.1) || eq.0.mode != eq.1.mode)
            {
                ab.edited();
            }
        }
        self.history.observe(before, &self.settings, gesture_active);
        if let Some(text) = self.undoable.take() {
            // A one-off action is a step of its own, which the message's Undo undoes. An
            // action that changed nothing undoable, such as only switching mode, offers none.
            let serial = self.history.serial();
            self.history.commit();
            let undo = (self.history.serial() != serial).then(|| self.history.serial());
            self.notice = Some(Notice {
                text,
                shown: Instant::now(),
                hold: NOTICE_HOLD,
                undo,
            });
        }
        self.push_changes();
    }

    fn sync_menu(&mut self, ctx: &egui::Context) {
        let Some(menu) = &mut self.menu else {
            return;
        };
        // While a sheet is open or a value is being typed, ⌘Z belongs to the text field.
        let no_sheet = self.dialog.is_none() && !ctx.egui_wants_keyboard_input();
        let eq = &self.settings.eq;
        let parametric = eq.mode == Mode::Parametric;
        let own = presets::active_user_preset(&self.settings);
        menu.sync(MenuState {
            can_undo: no_sheet && self.history.can_undo(),
            can_redo: no_sheet && self.history.can_redo(),
            bypass: eq.bypass,
            mode: eq.mode,
            can_add: parametric && eq.bands.len() < MAX_BANDS,
            has_selection: parametric && self.selected.is_some(),
            can_remove_all: parametric && !eq.bands.is_empty(),
            can_reset: eq.can_reset(),
            per_device: self.settings.per_device,
            presets: self.settings.all_presets().map(|p| p.name.clone()).collect(),
            active_preset: self.settings.active_index(),
            can_save_preset: own.is_some() && self.settings.is_modified(),
            can_change_preset: own.is_some(),
            open_at_login: self.open_at_login,
            shortcuts: self.settings.global_shortcuts,
            can_compare: self.ab.is_some(),
            smart: self.settings.smart.enabled,
            heavy: self.settings.smart.heavy,
            crossfeed: self.settings.effects.crossfeed,
            loudness: self.settings.effects.loudness,
        });
    }

    fn toggle_smart(&mut self) {
        let smart = &mut self.settings.smart;
        smart.enabled = !smart.enabled;
        let text = match (smart.enabled, smart.library.seconds < 60.0) {
            (true, true) => "Smart EQ on. It starts balancing after a minute of music",
            (true, false) => "Smart EQ on: each song is balanced towards your usual sound",
            (false, _) => "Smart EQ off",
        };
        self.notify(text);
    }

    fn toggle_heavy(&mut self) {
        let heavy = !self.settings.smart.heavy;
        self.settings.smart.heavy = heavy;
        self.notify(if heavy {
            "Heavy & prog tuning on: more kick, less mud and harshness"
        } else {
            "Heavy & prog tuning off"
        });
    }

    /// Acts on what was asked in the Smart EQ & Compare window.
    fn listen_action(&mut self, action: listen::Action) {
        use listen::Action;
        match action {
            Action::ToggleSmart => self.toggle_smart(),
            Action::ToggleHeavy => self.toggle_heavy(),
            Action::Close => self.listen = None,
            _ => {
                let Some(compare) = &mut self.listen else {
                    return;
                };
                match action {
                    Action::Against(against) => *compare = Compare::new(against),
                    Action::HearOther(other) => compare.hearing_other = other,
                    Action::StartBlind => {
                        let seed = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(1, |d| d.as_nanos() as u64);
                        compare.start_blind(seed);
                    }
                    Action::HearX(x) => {
                        if let Some(blind) = &mut compare.blind {
                            blind.hearing_x = x;
                        }
                    }
                    Action::Pick(x) => {
                        if let Some(blind) = &mut compare.blind {
                            blind.pick(x);
                        }
                    }
                    Action::EndBlind => compare.blind = None,
                    Action::ToggleSmart | Action::ToggleHeavy | Action::Close => {}
                }
            }
        }
        // The engine plays the side now chosen, at its matched level.
        self.unsent = true;
    }

    fn ab_request(&mut self, request: AbRequest) {
        match request {
            AbRequest::Set => {
                self.ab = Some(Ab::new(&self.settings.eq));
                self.notify("A set. Make your change, then compare with \u{2325}\u{2318}B");
            }
            AbRequest::Toggle => {
                if let Some(ab) = &mut self.ab {
                    ab.toggle();
                }
            }
            AbRequest::Clear => self.ab = None,
        }
        // The engine plays the other side, at its matched level.
        self.unsent = true;
    }

    /// Quits so a downloaded update can be swapped in and reopened, once nobody is using the
    /// window: it is closed or behind another app, with no sheet, menu bar panel, drag or
    /// sweep under way.
    fn restart_for_update(&mut self, ctx: &egui::Context, pointer_down: bool) {
        let busy = self.dialog.is_some()
            || self.panel.is_some()
            || pointer_down
            || self.settings.eq.sweep.enabled
            || (!self.hidden && appkit::is_active());
        if update::restart_pending() && !self.quitting && !busy {
            self.quitting = true;
            self.save();
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    /// Writes the settings if they have changed. A failed save is retried later, and
    /// reported once rather than on every attempt.
    fn save(&mut self) {
        if self.save_at.is_none() {
            return;
        }
        match self.settings.save() {
            Ok(()) => {
                self.save_at = None;
                if std::mem::take(&mut self.save_failed) {
                    self.notify("Settings saved");
                }
            }
            Err(error) => {
                eprintln!("could not save settings: {error}");
                self.save_at = Some(Instant::now() + SAVE_RETRY);
                if !std::mem::replace(&mut self.save_failed, true) {
                    self.notify_for(format!("Could not save settings: {error}"), WARNING_HOLD);
                }
            }
        }
    }
}

/// The full window's place and size now, while it is not the panel.
fn full_rect(ctx: &egui::Context) -> Option<Rect> {
    ctx.input(|i| {
        let viewport = i.viewport();
        Some(Rect::from_min_size(viewport.outer_rect?.min, viewport.inner_rect?.size()))
    })
}

/// Where the panel goes: centred under the menu bar icon at `center`, in points, kept on
/// the display's usable area, given as left, top, width and height.
fn panel_position(center: f32, visible: Option<[f32; 4]>) -> Pos2 {
    const GAP: f32 = 6.0;
    let [x, y, w, _] = visible.unwrap_or([0.0, 25.0, 1440.0, 875.0]);
    let most = x + w - panel::WIDTH - GAP;
    let left = (center - panel::WIDTH / 2.0).min(most).max(x + GAP);
    pos2(left, y + GAP)
}

impl eframe::App for App {
    /// Everything that has to keep going while the window is closed.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let dt = self.last_frame.elapsed().as_secs_f32();
        self.last_frame = Instant::now();
        self.follow_output_device();
        self.read_volume();
        self.sync_shortcuts();
        self.read_meters(dt);
        self.read_spectrum(dt);
        self.follow_music(dt);

        if let Some(click) = self.tray_clicks.try_iter().last() {
            self.tray_clicked(ctx, click);
        }
        // While the panel is open in the main window, EQ is in front by the user's choice.
        if self.hidden && !self.panel.is_some_and(|panel| panel.in_main) {
            if !appkit::is_active() {
                self.left_foreground = true;
            } else if self.left_foreground {
                self.show_window(ctx);
            }
        }
        // A sweep plays only through a running engine, and turns itself off once it has
        // played to the end. Checked here, so it happens with the window closed too.
        let sweep = self.settings.eq.sweep;
        if sweep.enabled
            && self.running.as_ref().is_none_or(|r| r.engine.meters.sweep_finished() == sweep.run)
        {
            self.settings.eq.sweep.enabled = false;
            self.mark_changed();
        }
        let pointer_down = !self.hidden && ctx.input(|i| i.pointer.any_down());
        self.run_commands(ctx, pointer_down);
        self.sync_menu(ctx);
        self.restart_for_update(ctx, pointer_down);
        // A moving meter needs a steady frame rate. Otherwise only the device poll and the
        // timed messages need waking for: input and menu choices wake the app themselves.
        let sweep_active = self
            .running
            .as_ref()
            .is_some_and(|running| running.engine.meters.sweep_position().is_some());
        let spectrum_falling = self.spectrum.levels().iter().any(|&db| db > spectrum::FLOOR_DB);
        let meter_moving =
            !self.hidden && (self.output_db > METER_FLOOR_DB || sweep_active || spectrum_falling);
        let idle = if self.settings.effects.loudness { VOLUME_POLL } else { DEVICE_POLL };
        ctx.request_repaint_after(if meter_moving { METER_FRAME } else { idle });
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if self.last_accent_poll.elapsed() >= ACCENT_POLL {
            self.last_accent_poll = Instant::now();
            theme::sync_accent(ui.ctx());
        }
        // The main window is the panel: nothing else is shown.
        if self.panel.is_some_and(|panel| panel.in_main) {
            let ctx = ui.ctx().clone();
            if ui.input(|i| i.viewport().close_requested()) && !self.quitting {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.close_panel(&ctx);
            }
            let before = self.settings.clone();
            let height = self.panel_ui(ui);
            if let Some(panel) = &mut self.panel
                && panel.in_main
                && (panel.height - height).abs() > 1.0
            {
                panel.height = height;
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(panel::WIDTH, height)));
            }
            self.follow_panel_focus(&ctx, ui.input(|i| i.viewport().focused));
            let pointer_down = ui.input(|i| i.pointer.any_down());
            self.finish_edits(&before, pointer_down);
            self.sync_menu(&ctx);
            return;
        }
        // Closing the window leaves EQ running in the menu bar; only Quit stops it.
        if ui.input(|i| i.viewport().close_requested()) && !self.quitting {
            ui.ctx().send_viewport_cmd(ViewportCommand::CancelClose);
            self.hide_window(ui.ctx());
        }
        // Shown once the window is first seen, which at login may be much later.
        if let Some(text) = self.startup_warning.take() {
            self.notify_for(text, WARNING_HOLD);
        }

        let before = self.settings.clone();
        let sweep = self.running.as_ref().and_then(|r| r.engine.meters.sweep_position());
        // A file dropped while a sheet is open would change the presets under it.
        let dropped = ui.input(|i| i.raw.dropped_files.clone());
        if self.dialog.is_none() {
            for file in &dropped {
                self.import(file.path());
            }
        }

        let view = View {
            level: Level {
                output_db: self.output_db,
                clipped: self.clipped_at.is_some_and(|t| t.elapsed() < CLIP_HOLD),
            },
            status: self.status(),
            silent: self.silent(),
            sample_rate: self.sample_rate(),
            // While a sheet is open, the keyboard belongs to it.
            keys: self.dialog.is_none(),
            sweep,
            sweep_open: self.sweep_open,
            sweep_ready: self.running.is_some(),
            volume_db: self.volume_db,
            smart_gains: self.smart.gains,
            ab: self.ab.as_ref().map(|ab| AbView {
                hearing_a: ab.hearing_a,
                trims: ab.trims(&self.settings.eq, self.sample_rate()),
                reference: ab.reference.clone(),
            }),
            spectrum: self.running.is_some().then(|| self.spectrum.levels()),
        };
        let (requests, _) = ui::window(ui, &mut self.settings, &mut self.selected, &view);

        if let Some(action) = requests.preset {
            self.preset_action(action);
        }
        if let Some(text) = requests.notice {
            self.notify(text);
        }
        if let Some(text) = requests.undoable {
            self.undoable = Some(text);
        }
        if requests.undo {
            self.undo_requested = true;
            ui.ctx().request_repaint();
        }
        if let Some(open) = requests.sweep_panel {
            self.sweep_open = open;
        }
        self.rules_open |= requests.rules_panel;
        if self.rules_open {
            let current = self.settings.current_device().map(str::to_owned);
            let (settings, choices) = (&mut self.settings, &mut self.rule_choices);
            ui::rules::show(ui.ctx(), &mut self.rules_open, settings, choices, current.as_deref());
        }
        if let Some(request) = requests.ab {
            self.ab_request(request);
        }
        if let Some(on) = requests.spectrum {
            self.settings.show_spectrum = on;
        }
        if requests.listen {
            self.listen.get_or_insert_with(|| Compare::new(Against::Original));
            self.unsent = true;
        }
        let actions = self.listen.as_ref().map(|compare| {
            let view = listen::ListenView {
                smart: &self.settings.smart,
                gains: self.smart.gains,
                compare,
            };
            listen::show(ui.ctx(), &view)
        });
        for action in actions.unwrap_or_default() {
            self.listen_action(action);
        }
        if let Some(query) = &mut self.headphone_search {
            match ui::headphones::show(ui.ctx(), query) {
                ui::headphones::Picked::Nothing => {}
                ui::headphones::Picked::Closed => self.headphone_search = None,
                ui::headphones::Picked::Use(headphone) => {
                    self.headphone_search = None;
                    self.use_headphone(headphone);
                }
            }
        }
        if let Some(dialog) = &mut self.dialog
            && let Some(outcome) = dialog.show(ui.ctx(), &mut self.settings)
        {
            self.dialog = None;
            if let Some(outcome) = outcome {
                self.dialog_done(outcome);
            }
        }

        if let Some(panel) = self.panel.filter(|panel| !panel.in_main) {
            let ctx = ui.ctx().clone();
            let builder = egui::ViewportBuilder::default()
                .with_title(PANEL_TITLE)
                .with_inner_size(vec2(panel::WIDTH, panel.height))
                .with_position(panel.at)
                .with_resizable(false)
                .with_window_level(egui::viewport::WindowLevel::AlwaysOnTop)
                .with_fullsize_content_view(true)
                .with_titlebar_shown(false)
                .with_titlebar_buttons_shown(false)
                .with_active(true);
            let (height, focused, closed) =
                ctx.show_viewport_immediate(egui::ViewportId::from_hash_of(PANEL_TITLE), builder, |ui, _| {
                    let height = self.panel_ui(ui);
                    let input = ui.input(|i| (i.viewport().focused, i.viewport().close_requested()));
                    (height, input.0, input.1)
                });
            if let Some(panel) = &mut self.panel {
                panel.height = height;
            }
            if closed {
                self.close_panel(&ctx);
            }
            self.follow_panel_focus(&ctx, focused);
        }

        let pointer_down = ui.input(|i| i.pointer.any_down());
        self.finish_edits(&before, pointer_down);
        self.sync_menu(ui.ctx());
    }

    fn on_exit(&mut self) {
        self.save();
        // Stop processing before the window goes away so system audio is restored cleanly.
        self.running = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_panel_opens_under_the_icon_and_stays_on_the_display() {
        let display = Some([0.0, 25.0, 1440.0, 875.0]);
        // Under an icon in the middle of the menu bar.
        assert_eq!(panel_position(1000.0, display), pos2(1000.0 - panel::WIDTH / 2.0, 31.0));
        // Near the right edge, it moves left to stay whole.
        assert_eq!(panel_position(1430.0, display), pos2(1440.0 - panel::WIDTH - 6.0, 31.0));
        // On a second display to the left of the main one.
        let left = Some([-1920.0, 25.0, 1920.0, 1055.0]);
        assert_eq!(panel_position(-1900.0, left), pos2(-1914.0, 31.0));
    }
}
