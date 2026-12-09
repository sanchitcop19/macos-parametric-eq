//! Headphone corrections that ship with the app: AutoEq's parametric EQ for about 6,000
//! headphones and earphones, so choosing your model is enough. They are bundled rather than
//! downloaded, so the app still makes no network connections. `scripts/autoeq-headphones.py`
//! regenerates the list.
//!
//! Each correction brings a model's measured response to the Harman target, the tonal
//! balance most listeners prefer in Harman's blind tests. Your own pair, fit and ears differ
//! from the one measured, so treat it as a strong starting point rather than an exact fix.

use crate::state::{Band, Curve, FilterKind, MAX_BANDS, MAX_GAIN_DB, MAX_PRESET_NAME, Mode};
use std::sync::OnceLock;

const DATA: &str = include_str!("../data/headphones.tsv");
/// A few models AutoEq has not measured yet, estimated from reviews.
const EXTRA: &str = include_str!("../data/headphones-extra.tsv");

/// One headphone in the list.
#[derive(Debug)]
pub struct Headphone {
    pub name: &'static str,
    /// Who measured it, as AutoEq credits them.
    pub source: &'static str,
    preamp: &'static str,
    filters: &'static str,
    /// The name in lower case with only letters and digits, for searching.
    key: String,
}

/// Every headphone, in AutoEq's order: alphabetical by name.
pub fn all() -> &'static [Headphone] {
    static LIST: OnceLock<Vec<Headphone>> = OnceLock::new();
    LIST.get_or_init(|| {
        let mut list = parse(DATA);
        list.extend(parse(EXTRA));
        list
    })
}

fn parse(data: &'static str) -> Vec<Headphone> {
    data.lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let (name, source, preamp, filters) =
                (fields.next()?, fields.next()?, fields.next()?, fields.next()?);
            Some(Headphone { name, source, preamp, filters, key: normalize(name) })
        })
        .collect()
}

/// "Sony WH-1000XM4" becomes "sonywh1000xm4", so "wh1000" and "WH 1000" both find it.
fn normalize(text: &str) -> String {
    text.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

impl Headphone {
    /// The correction as an equalizer curve: AutoEq's filters and the preamp that keeps
    /// them from clipping.
    pub fn curve(&self) -> Curve {
        let bands = self
            .filters
            .split_whitespace()
            .filter_map(|filter| {
                let mut parts = filter.split(':');
                let kind = match parts.next()? {
                    "P" => FilterKind::Peak,
                    "L" => FilterKind::LowShelf,
                    "H" => FilterKind::HighShelf,
                    _ => return None,
                };
                let mut number = || parts.next()?.parse::<f32>().ok().filter(|v| v.is_finite());
                let (freq, gain, q) = (number()?, number()?, number()?);
                let mut band = Band::new(kind, freq);
                band.gain_db = gain;
                band.q = q;
                band.clamp();
                Some(band)
            })
            .take(MAX_BANDS)
            .collect();
        let preamp = self.preamp.parse::<f32>().unwrap_or(0.0);
        Curve {
            mode: Mode::Parametric,
            bands,
            preamp_db: preamp.clamp(-MAX_GAIN_DB, 0.0),
            ..Curve::default()
        }
    }
}

impl Headphone {
    /// The correction at a share of its full strength, from 0 (none) to 1 (AutoEq's
    /// correction as measured): each band's gain and the preamp scale together.
    pub fn curve_at(&self, strength: f32) -> Curve {
        let strength = strength.clamp(0.0, 1.0);
        let mut curve = self.curve();
        for band in &mut curve.bands {
            band.gain_db *= strength;
        }
        curve.preamp_db *= strength;
        curve
    }
}

/// The headphone a preset was made from, by the preset's name: the model's name, cut to
/// the longest preset name, and maybe with a number added when that name was taken.
pub fn named(preset: &str) -> Option<&'static Headphone> {
    let base = match preset.rsplit_once(' ') {
        Some((base, number)) if !number.is_empty() && number.chars().all(|c| c.is_ascii_digit()) => base,
        _ => preset,
    };
    let cut = |name: &str| name.chars().take(MAX_PRESET_NAME).collect::<String>().trim().to_owned();
    [preset, base].into_iter().find_map(|name| all().iter().find(|h| h.name.starts_with(name) && cut(h.name) == name))
}

/// Headphones whose name holds every word of `query`, best match first: names that start
/// with the query, then shorter names, which are the base models rather than their
/// variants. At most `limit`.
pub fn search(query: &str, limit: usize) -> Vec<&'static Headphone> {
    let words: Vec<String> = query.split_whitespace().map(normalize).filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let whole = words.concat();
    let mut found: Vec<(bool, usize, usize, &Headphone)> = all()
        .iter()
        .enumerate()
        .filter(|(_, h)| words.iter().all(|w| h.key.contains(w.as_str())))
        .map(|(i, h)| (!h.key.starts_with(&whole), h.key.len(), i, h))
        .collect();
    found.sort_unstable_by_key(|&(starts, len, i, _)| (starts, len, i));
    found.into_iter().take(limit).map(|(.., h)| h).collect()
}

/// Words in a headphone's name that say nothing about which model it is, so an output
/// called "MOMENTUM 4" still matches "Sennheiser Momentum 4 Wireless".
const GENERIC: [&str; 8] = ["wireless", "headphones", "headphone", "earbuds", "earphones", "bluetooth", "anc", "estimate"];

fn tokens(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

/// The headphone an output device is, judged by its name: every word of a model's name,
/// besides the brand and words like "Wireless", is in the device's name. The most specific
/// match wins. None when nothing matches, as for "MacBook Pro Speakers".
pub fn match_device(device_name: &str) -> Option<&'static Headphone> {
    let device = tokens(device_name);
    let device_key = normalize(device_name);
    all()
        .iter()
        .filter_map(|h| {
            // Variants in parentheses, such as "(ANC Off)", are not part of a device's name.
            let base = h.name.split('(').next().unwrap_or(h.name);
            let words: Vec<String> = tokens(base)
                .into_iter()
                .skip(1)
                .filter(|w| !GENERIC.contains(&w.as_str()))
                .collect();
            // A lone word such as "Pro" or "4" would match far too much.
            let specific = words.iter().map(String::len).sum::<usize>() >= 4;
            let hit = specific
                && (words.iter().all(|w| device.contains(w))
                    // Run together, as in "MOMENTUM4", only for model numbers: two plain
                    // words run together, like "Black Hole", are too often something else.
                    || (words.len() > 1
                        && words.iter().any(|w| w.chars().any(|c| c.is_ascii_digit()))
                        && device_key.contains(&words.concat())));
            hit.then_some((words.len(), std::cmp::Reverse(h.name.len()), h))
        })
        .max_by_key(|&(n, len, _)| (n, len))
        .map(|(.., h)| h)
}

/// The headphone with exactly this name.
#[cfg(test)]
pub fn find(name: &str) -> Option<&'static Headphone> {
    all().iter().find(|h| h.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_bundled_and_every_entry_reads() {
        let list = all();
        assert!(list.len() > 5_000, "{}", list.len());
        for headphone in list {
            let curve = headphone.curve();
            assert!(!curve.bands.is_empty(), "{}", headphone.name);
            assert!(curve.preamp_db <= 0.0, "{}", headphone.name);
            assert!(!headphone.source.is_empty());
        }
    }

    #[test]
    fn a_correction_matches_autoeq() {
        let max = find("Apple AirPods Max").expect("AirPods Max is in the list");
        assert_eq!(max.source, "oratory1990");
        let curve = max.curve();
        assert_eq!(curve.preamp_db, -4.7);
        assert_eq!(curve.bands.len(), 10);
        let first = &curve.bands[0];
        assert_eq!(first.kind, FilterKind::LowShelf);
        assert_eq!((first.freq, first.gain_db, first.q), (105.0, -3.0, 0.7));
    }

    #[test]
    fn the_owners_headphones_are_all_there() {
        for name in [
            "Sennheiser Momentum 4 Wireless",
            "Audeze LCD-2 Classic",
            "Sennheiser Momentum True Wireless 5 (estimate)",
        ] {
            let headphone = find(name).unwrap_or_else(|| panic!("{name} is missing"));
            assert!(headphone.curve().bands.len() >= 4, "{name}");
        }
    }

    #[test]
    fn output_devices_are_matched_by_name() {
        let name = |device| match_device(device).map(|h| h.name);
        assert_eq!(name("MOMENTUM 4"), Some("Sennheiser Momentum 4 Wireless"));
        assert_eq!(name("Sanchit’s MOMENTUM 4"), Some("Sennheiser Momentum 4 Wireless"));
        assert_eq!(name("AirPods Max"), Some("Apple AirPods Max"));
        assert_eq!(name("MacBook Pro Speakers"), None);
        assert_eq!(name("External Headphones"), None);
        assert_eq!(name("BlackHole 2ch"), None);
        assert_eq!(name("MOMENTUM4"), Some("Sennheiser Momentum 4 Wireless"));
    }

    #[test]
    fn search_ignores_case_spaces_and_hyphens() {
        let names = |query| search(query, 5).iter().map(|h| h.name).collect::<Vec<_>>();
        assert!(names("sony wh1000xm4").iter().any(|n| n.contains("WH-1000XM4")));
        assert!(names("WH 1000 XM4").iter().any(|n| n.contains("WH-1000XM4")));
        // The base model comes before its variants.
        assert_eq!(names("airpods max")[0], "Apple AirPods Max");
        assert!(names("").is_empty());
        assert!(names("no such headphone zzz").is_empty());
        assert_eq!(search("sennheiser", 3).len(), 3);
    }

    #[test]
    fn a_weaker_correction_scales_every_band_and_the_preamp() {
        let headphone = find("Sennheiser HD 600").unwrap();
        let (full, half) = (headphone.curve(), headphone.curve_at(0.5));
        assert_eq!(full.bands.len(), half.bands.len());
        for (a, b) in full.bands.iter().zip(&half.bands) {
            assert_eq!((a.freq, a.q), (b.freq, b.q));
            assert!((a.gain_db * 0.5 - b.gain_db).abs() < 1e-6);
        }
        assert!((full.preamp_db * 0.5 - half.preamp_db).abs() < 1e-6);
        assert!(headphone.curve_at(0.0).bands.iter().all(|b| b.gain_db == 0.0));
    }

    #[test]
    fn a_preset_finds_the_headphone_it_was_made_from() {
        assert_eq!(named("Sennheiser HD 600").unwrap().name, "Sennheiser HD 600");
        assert_eq!(named("Sennheiser HD 600 2").unwrap().name, "Sennheiser HD 600");
        assert!(named("Bass boost").is_none());
    }
}
