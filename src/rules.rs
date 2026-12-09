//! Presets chosen automatically: a preset of its own for chosen apps, and a preset loaded
//! whenever a chosen output device, such as a pair of headphones, becomes the output.

use crate::state::{EqState, Settings};
use serde::{Deserialize, Serialize};

/// Most apps with a preset of their own. Each one is a tap, and a filter chain, of its own.
pub const MAX_APP_RULES: usize = 8;
/// Most outputs with a preset of their own.
pub const MAX_OUTPUT_RULES: usize = 32;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rules {
    /// Apps whose audio plays through a preset of its own instead of the main equalizer.
    #[serde(default)]
    pub apps: Vec<AppRule>,
    /// Outputs that load a preset when they become the output.
    #[serde(default)]
    pub outputs: Vec<OutputRule>,
}

/// An app whose audio gets its own preset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AppRule {
    pub bundle_id: String,
    /// The app's name as it was when the rule was made, to show.
    pub name: String,
    /// The preset its audio plays through, by name, or None to leave it unequalized.
    #[serde(default)]
    pub preset: Option<String>,
}

/// An output device that loads a preset whenever it becomes the output.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OutputRule {
    pub uid: String,
    /// The device's name as it was when the rule was made, to show.
    pub name: String,
    pub preset: String,
}

/// Whether audio from a process with the bundle ID `process` belongs to the app `app`: the
/// app itself, or one of its helpers, whose IDs extend the app's (com.google.Chrome.helper).
/// Bundle IDs are compared without regard to case, as macOS does.
pub fn belongs_to(process: &str, app: &str) -> bool {
    let (process, app) = (process.to_ascii_lowercase(), app.to_ascii_lowercase());
    !app.is_empty()
        && (process == app
            || process
                .strip_prefix(&app)
                .is_some_and(|rest| rest.starts_with('.')))
}

impl Rules {
    /// The rule that audio from a process with bundle ID `process` follows: the one for the
    /// most specific app it belongs to.
    pub fn app_for(&self, process: &str) -> Option<usize> {
        self.apps
            .iter()
            .enumerate()
            .filter(|(_, rule)| belongs_to(process, &rule.bundle_id))
            .max_by_key(|(_, rule)| rule.bundle_id.len())
            .map(|(index, _)| index)
    }

    /// Gives `bundle_id` its own preset, starting unequalized. False if it already has a rule
    /// or there is no room for another.
    pub fn add_app(&mut self, bundle_id: &str, name: &str) -> bool {
        let bundle_id = bundle_id.trim();
        if bundle_id.is_empty()
            || self.apps.len() >= MAX_APP_RULES
            || self
                .apps
                .iter()
                .any(|r| r.bundle_id.eq_ignore_ascii_case(bundle_id))
        {
            return false;
        }
        self.apps.push(AppRule {
            bundle_id: bundle_id.into(),
            name: name.trim().into(),
            preset: None,
        });
        true
    }

    pub fn output(&self, uid: &str) -> Option<&OutputRule> {
        self.outputs.iter().find(|r| r.uid == uid)
    }

    /// Has `uid` load `preset` when it becomes the output, or, with None, load nothing.
    pub fn set_output(&mut self, uid: &str, name: &str, preset: Option<&str>) {
        let Some(preset) = preset else {
            self.outputs.retain(|r| r.uid != uid);
            return;
        };
        if let Some(rule) = self.outputs.iter_mut().find(|r| r.uid == uid) {
            rule.preset = preset.into();
        } else if self.outputs.len() < MAX_OUTPUT_RULES {
            self.outputs.push(OutputRule {
                uid: uid.into(),
                name: name.into(),
                preset: preset.into(),
            });
        }
    }

    /// Follows a preset renamed from `old` to `new`, or, with None, deleted. An app whose
    /// preset is deleted plays unequalized; an output whose preset is deleted loads nothing.
    pub(crate) fn rename_preset(&mut self, old: &str, new: Option<&str>) {
        for rule in &mut self.apps {
            if rule.preset.as_deref() == Some(old) {
                rule.preset = new.map(Into::into);
            }
        }
        match new {
            Some(new) => self
                .outputs
                .iter_mut()
                .filter(|r| r.preset == old)
                .for_each(|r| r.preset = new.into()),
            None => self.outputs.retain(|r| r.preset != old),
        }
    }

    /// Keeps rules read from a file usable: no blanks, no duplicates, not too many.
    pub(crate) fn sanitize(&mut self) {
        let mut apps: Vec<AppRule> = Vec::new();
        for rule in std::mem::take(&mut self.apps) {
            let bundle_id = rule.bundle_id.trim();
            if !bundle_id.is_empty()
                && apps.len() < MAX_APP_RULES
                && !apps
                    .iter()
                    .any(|r| r.bundle_id.eq_ignore_ascii_case(bundle_id))
            {
                apps.push(AppRule {
                    bundle_id: bundle_id.into(),
                    ..rule
                });
            }
        }
        self.apps = apps;
        let mut outputs: Vec<OutputRule> = Vec::new();
        for rule in std::mem::take(&mut self.outputs) {
            if !rule.uid.is_empty()
                && outputs.len() < MAX_OUTPUT_RULES
                && !outputs.iter().any(|r| r.uid == rule.uid)
            {
                outputs.push(rule);
            }
        }
        self.outputs = outputs;
    }
}

/// Sorts processes, given by object ID and bundle ID, into the app rules they follow: one
/// list for each rule, in rule order, each sorted. Processes that follow no rule are left out.
pub fn group<I: Copy + Ord>(rules: &Rules, processes: &[(I, String)]) -> Vec<Vec<I>> {
    let mut groups = vec![Vec::new(); rules.apps.len()];
    for (id, bundle) in processes {
        if let Some(index) = rules.app_for(bundle) {
            groups[index].push(*id);
        }
    }
    groups.iter_mut().for_each(|g| g.sort_unstable());
    groups
}

/// The apps playing through a preset of their own right now: the bundle ID of each rule
/// that has processes, and those processes, in rule order.
pub fn taps<I: Copy + Ord>(rules: &Rules, processes: &[(I, String)]) -> Vec<(String, Vec<I>)> {
    rules
        .apps
        .iter()
        .zip(group(rules, processes))
        .filter(|(_, group)| !group.is_empty())
        .map(|(rule, group)| (rule.bundle_id.clone(), group))
        .collect()
}

impl Settings {
    /// How audio from the app with rule `bundle_id` is processed: the main equalizer's
    /// switches with its preset's curve, or, without a preset, not at all.
    pub fn app_state(&self, bundle_id: &str) -> EqState {
        let mut state = self.eq.clone();
        state.sweep.enabled = false;
        let preset = self
            .rules
            .apps
            .iter()
            .find(|r| r.bundle_id == bundle_id)
            .and_then(|r| r.preset.as_deref())
            .and_then(|name| self.all_presets().find(|p| p.name == name));
        match preset {
            Some(preset) => state.set_curve(&preset.curve),
            None => state.bypass = true,
        }
        state
    }

    /// Loads the preset chosen for the output `uid`, if it has one that still exists, and
    /// returns its name.
    /// Starts loading a preset for an output: the one playing now, or else the first.
    pub fn add_output(&mut self, uid: &str, name: &str) {
        let preset = self.active_preset.clone().or_else(|| self.all_presets().next().map(|p| p.name.clone()));
        if let Some(preset) = preset {
            self.rules.set_output(uid, name, Some(&preset));
        }
    }

    pub fn apply_output_rule(&mut self, uid: &str) -> Option<String> {
        let name = &self.rules.output(uid)?.preset;
        let index = self.all_presets().position(|p| &p.name == name)?;
        self.apply_preset(index);
        self.active_preset.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::builtins;

    #[test]
    fn helpers_belong_to_their_app() {
        assert!(belongs_to("com.spotify.client", "com.spotify.client"));
        assert!(belongs_to("com.google.Chrome.helper", "com.google.Chrome"));
        assert!(belongs_to(
            "COM.Google.chrome.helper.renderer",
            "com.google.chrome"
        ));
        assert!(!belongs_to("com.google.Chromecast", "com.google.Chrome"));
        assert!(!belongs_to("us.zoom.xos", "com.spotify.client"));
        assert!(!belongs_to("us.zoom.xos", ""));
    }

    #[test]
    fn the_most_specific_rule_wins() {
        let mut rules = Rules::default();
        assert!(rules.add_app("com.google.Chrome", "Chrome"));
        assert!(rules.add_app("com.google.Chrome.helper", "Chrome Helper"));
        assert_eq!(rules.app_for("com.google.Chrome"), Some(0));
        assert_eq!(rules.app_for("com.google.Chrome.helper.GPU"), Some(1));
        assert_eq!(rules.app_for("com.apple.Music"), None);
    }

    #[test]
    fn an_app_gets_one_rule_and_there_is_a_limit() {
        let mut rules = Rules::default();
        assert!(rules.add_app("us.zoom.xos", "zoom.us"));
        assert!(
            !rules.add_app("US.ZOOM.XOS", "zoom.us"),
            "the same app again"
        );
        assert!(!rules.add_app("  ", "Nothing"));
        for n in 1..MAX_APP_RULES {
            assert!(rules.add_app(&format!("app.{n}"), "App"));
        }
        assert!(!rules.add_app("one.too.many", "App"));
        assert_eq!(rules.apps.len(), MAX_APP_RULES);
        assert_eq!(rules.apps[0].preset, None, "a new app starts unequalized");
    }

    #[test]
    fn processes_are_grouped_by_app() {
        let mut rules = Rules::default();
        rules.add_app("com.spotify.client", "Spotify");
        rules.add_app("us.zoom.xos", "zoom.us");
        rules.add_app("com.apple.Music", "Music");
        let processes = [
            (40, "us.zoom.xos".to_owned()),
            (12, "com.spotify.client.helper".to_owned()),
            (7, "com.spotify.client".to_owned()),
            (3, "com.apple.Safari".to_owned()),
        ];
        assert_eq!(
            group(&rules, &processes),
            vec![vec![7, 12], vec![40], vec![]]
        );
        assert!(group(&Rules::default(), &processes).is_empty());
        assert_eq!(
            taps(&rules, &processes),
            vec![
                ("com.spotify.client".to_owned(), vec![7, 12]),
                ("us.zoom.xos".to_owned(), vec![40])
            ],
            "only apps that are playing get a tap"
        );
    }

    #[test]
    fn an_app_plays_its_own_preset_with_the_main_switches() {
        let mut settings = Settings::default();
        settings.eq.clip_protection = false;
        settings.eq.sweep.enabled = true;
        settings.rules.add_app("com.spotify.client", "Spotify");
        let unequalized = settings.app_state("com.spotify.client");
        assert!(unequalized.bypass);
        assert!(
            !unequalized.sweep.enabled,
            "the sweep plays only through the main EQ"
        );

        let preset = &builtins()[1];
        settings.rules.apps[0].preset = Some(preset.name.clone());
        let state = settings.app_state("com.spotify.client");
        assert!(!state.bypass);
        assert!(!state.clip_protection);
        assert!(state.curve().same_as(&preset.curve));
        assert!(settings.app_state("unknown.app").bypass);

        // The Equalizer switch turns everything off.
        settings.eq.bypass = true;
        assert!(settings.app_state("com.spotify.client").bypass);
    }

    #[test]
    fn an_output_loads_its_preset_when_it_becomes_the_output() {
        let mut settings = Settings::default();
        settings.switch_device("speakers");
        settings.eq.preamp_db = -2.0;
        settings.save_preset("AirPods").unwrap();
        settings.eq.preamp_db = 0.0;
        settings.active_preset = None;
        settings
            .rules
            .set_output("airpods", "AirPods Pro", Some("AirPods"));

        assert!(settings.switch_device("airpods"));
        assert_eq!(settings.active_preset.as_deref(), Some("AirPods"));
        assert_eq!(settings.eq.preamp_db, -2.0);

        // Edits on the headphones are kept for them, but their preset loads again next time.
        settings.eq.preamp_db = -5.0;
        settings.switch_device("speakers");
        assert_eq!(settings.eq.preamp_db, 0.0);
        settings.switch_device("airpods");
        assert_eq!(settings.eq.preamp_db, -2.0);

        // Without per-device curves, too.
        settings.per_device = false;
        settings.switch_device("speakers");
        settings.eq.preamp_db = 1.0;
        assert!(settings.switch_device("airpods"));
        assert_eq!(settings.eq.preamp_db, -2.0);
    }

    #[test]
    fn rules_follow_presets_that_are_renamed_or_deleted() {
        let mut settings = Settings::default();
        settings.save_preset("Calls").unwrap();
        settings.rules.add_app("us.zoom.xos", "zoom.us");
        settings.rules.apps[0].preset = Some("Calls".into());
        settings.rules.set_output("hp", "Headphones", Some("Calls"));
        let index = settings.active_index().unwrap();

        settings.rename_preset(index, "Voice").unwrap();
        assert_eq!(settings.rules.apps[0].preset.as_deref(), Some("Voice"));
        assert_eq!(settings.rules.output("hp").unwrap().preset, "Voice");

        settings.delete_preset(index).unwrap();
        assert_eq!(settings.rules.apps[0].preset, None);
        assert!(settings.rules.output("hp").is_none());
    }

    #[test]
    fn a_new_output_starts_with_the_preset_playing_now() {
        let mut settings = Settings::default();
        settings.active_preset = None;
        settings.add_output("airpods", "AirPods");
        assert_eq!(settings.rules.output("airpods").unwrap().preset, builtins()[0].name);

        settings.apply_preset(1);
        settings.add_output("dac", "Audeze via DAC");
        assert_eq!(settings.rules.output("dac").unwrap().preset, builtins()[1].name);
        assert_eq!(settings.rules.output("dac").unwrap().name, "Audeze via DAC");
    }

    #[test]
    fn choosing_no_preset_removes_an_output_rule() {
        let mut rules = Rules::default();
        rules.set_output("hp", "Headphones", Some("Flat"));
        rules.set_output("hp", "Headphones", Some("Bass Boost"));
        assert_eq!(rules.outputs.len(), 1);
        assert_eq!(rules.output("hp").unwrap().preset, "Bass Boost");
        rules.set_output("hp", "Headphones", None);
        assert!(rules.outputs.is_empty());
    }

    #[test]
    fn rules_survive_a_round_trip_and_bad_files_are_cleaned() {
        let mut settings = Settings::default();
        settings.rules.add_app("com.spotify.client", "Spotify");
        settings.rules.set_output("hp", "Headphones", Some("Flat"));
        let bytes = serde_json::to_vec(&settings).unwrap();
        assert_eq!(Settings::parse(&bytes).unwrap().rules, settings.rules);

        let messy = br#"{"bands":[],"preamp_db":0.0,"bypass":false,"rules":{
            "apps":[{"bundle_id":" a.b ","name":"A"},{"bundle_id":"A.B","name":"A again"},
                    {"bundle_id":"","name":"Blank"}],
            "outputs":[{"uid":"x","name":"X","preset":"Flat"},{"uid":"x","name":"X","preset":"Flat"}]}}"#;
        let rules = Settings::parse(messy).unwrap().rules;
        assert_eq!(rules.apps.len(), 1);
        assert_eq!(rules.apps[0].bundle_id, "a.b");
        assert_eq!(rules.outputs.len(), 1);
        // A file from before rules existed has none.
        let old = br#"{"bands":[],"preamp_db":0.0,"bypass":false}"#;
        assert_eq!(Settings::parse(old).unwrap().rules, Rules::default());
    }
}
