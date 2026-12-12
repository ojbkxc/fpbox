//! Intensity presets for the local Cookie Bot.
//!
//! The official service owns its presets and expands them server-side; a
//! local run has no server, so the numbers a night may spend live here. They
//! are fixed by tests: changing a range is a deliberate product decision, not
//! something that should drift silently.
//!
//! Built-in browsing TEMPLATES are deliberately absent. `cookie_bot.rs`
//! documents that a built-in template's site pool is server-owned and its URLs
//! are never sent to a client; a local build has no such pool, so the local
//! preset list advertises no templates and the enrolment UI only offers the
//! user's own site lists.

use crate::cookie_bot::{CookieBotLimits, CookieBotPreset, CookieBotPresetList};

/// One local intensity: a whole-night budget plus the behaviour a visit uses.
pub struct PresetSpec {
  pub id: &'static str,
  /// The night's whole budget in minutes.
  pub minutes: u32,
  /// How long one site is looked at, in seconds (inclusive range).
  pub dwell_secs: (u64, u64),
  /// How many scroll steps one visit may take (inclusive range).
  pub scrolls: (u32, u32),
  /// Rest between two visits, in seconds (inclusive range).
  pub rest_secs: (u64, u64),
  /// How late a scheduled fire may be dispatched, in seconds (inclusive).
  pub jitter_secs: (u32, u32),
}

pub static PRESETS: [PresetSpec; 3] = [
  PresetSpec {
    id: "gentle",
    minutes: 20,
    dwell_secs: (45, 90),
    scrolls: (2, 4),
    rest_secs: (20, 40),
    jitter_secs: (300, 600),
  },
  PresetSpec {
    id: "balanced",
    minutes: 45,
    dwell_secs: (90, 180),
    scrolls: (4, 8),
    rest_secs: (30, 60),
    jitter_secs: (300, 900),
  },
  PresetSpec {
    id: "thorough",
    minutes: 60,
    dwell_secs: (150, 240),
    scrolls: (8, 12),
    rest_secs: (45, 90),
    jitter_secs: (300, 900),
  },
];

/// The preset the form suggests when the user has expressed no preference.
pub const DEFAULT_PRESET: &str = "balanced";

/// One preset by id; an unknown id falls back to the default rather than
/// producing a zero-minute run.
pub fn get(id: &str) -> &'static PresetSpec {
  PRESETS
    .iter()
    .find(|preset| preset.id == id)
    .unwrap_or(&PRESETS[1])
}

pub fn is_known(id: &str) -> bool {
  PRESETS.iter().any(|preset| preset.id == id)
}

/// The catalogue the enrolment dialog reads, in the same wire shape the
/// official service uses. `templates` is empty on purpose (see module docs).
pub fn list() -> CookieBotPresetList {
  CookieBotPresetList {
    presets: PRESETS
      .iter()
      .map(|preset| CookieBotPreset {
        id: preset.id.to_string(),
        typical_minutes: Some(preset.minutes),
        recommended: preset.id == DEFAULT_PRESET,
        name: Some(match preset.id {
          "gentle" => "Gentle".to_string(),
          "thorough" => "Thorough".to_string(),
          _ => "Balanced".to_string(),
        }),
        description: Some(format!(
          "About {} minutes across the selected sites.",
          preset.minutes
        )),
      })
      .collect(),
    default_preset: Some(DEFAULT_PRESET.to_string()),
    templates: Vec::new(),
    limits: Some(CookieBotLimits {
      // The backend's own bounds, not a second copy: a catalogue that says
      // five minutes while `build_schedule` clamps to one lets the form
      // refuse values the host would have accepted (and vice versa).
      min_minutes: Some(super::MIN_MINUTES),
      max_minutes: Some(super::MAX_MINUTES),
      min_sites: Some(1),
      max_sites: Some(super::MAX_SITES as u32),
      max_slots: Some(super::MAX_SLOTS as u32),
      max_template_name_length: Some(super::MAX_TEMPLATE_NAME_CHARS as u32),
    }),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn every_preset_is_a_bounded_positive_night() {
    assert_eq!(PRESETS.len(), 3);
    for preset in &PRESETS {
      assert!(!preset.id.is_empty());
      assert!(preset.minutes >= 20 && preset.minutes <= 60);
      let (dwell_min, dwell_max) = preset.dwell_secs;
      assert!(dwell_min > 0 && dwell_min <= dwell_max);
      let (scroll_min, scroll_max) = preset.scrolls;
      assert!(scroll_min > 0 && scroll_min <= scroll_max);
      let (rest_min, rest_max) = preset.rest_secs;
      assert!(rest_min > 0 && rest_min <= rest_max);
      let (jitter_min, jitter_max) = preset.jitter_secs;
      assert!(jitter_min > 0 && jitter_min <= jitter_max);
    }
  }

  #[test]
  fn the_approved_numbers_do_not_drift() {
    let gentle = get("gentle");
    assert_eq!(gentle.minutes, 20);
    assert_eq!(gentle.dwell_secs, (45, 90));
    assert_eq!(gentle.scrolls, (2, 4));
    assert_eq!(gentle.rest_secs, (20, 40));
    assert_eq!(gentle.jitter_secs, (300, 600));

    let balanced = get("balanced");
    assert_eq!(balanced.minutes, 45);
    assert_eq!(balanced.dwell_secs, (90, 180));
    assert_eq!(balanced.scrolls, (4, 8));
    assert_eq!(balanced.rest_secs, (30, 60));
    assert_eq!(balanced.jitter_secs, (300, 900));

    let thorough = get("thorough");
    assert_eq!(thorough.minutes, 60);
    assert_eq!(thorough.dwell_secs, (150, 240));
    assert_eq!(thorough.scrolls, (8, 12));
    assert_eq!(thorough.rest_secs, (45, 90));
    assert_eq!(thorough.jitter_secs, (300, 900));
  }

  #[test]
  fn an_unknown_preset_falls_back_to_balanced_and_the_catalogue_is_template_free() {
    assert_eq!(get("nope").id, "balanced");
    assert!(is_known(DEFAULT_PRESET));
    let catalogue = list();
    assert_eq!(catalogue.default_preset.as_deref(), Some("balanced"));
    assert!(catalogue.templates.is_empty());
    assert_eq!(
      catalogue
        .presets
        .iter()
        .filter(|preset| preset.recommended)
        .map(|preset| preset.id.as_str())
        .collect::<Vec<_>>(),
      vec!["balanced"]
    );
    assert!(catalogue.limits.is_some());
  }

  #[test]
  fn the_catalogue_advertises_the_bounds_the_host_enforces() {
    // The form validates against this catalogue; the host validates against
    // its constants. Two copies drifted once already (a five-minute minimum
    // advertised while `build_schedule` accepted one), so they are one value.
    let limits = list().limits.expect("local catalogue carries limits");
    assert_eq!(limits.min_minutes, Some(super::super::MIN_MINUTES));
    assert_eq!(limits.max_minutes, Some(super::super::MAX_MINUTES));
    assert_eq!(limits.max_sites, Some(super::super::MAX_SITES as u32));
    assert_eq!(limits.max_slots, Some(super::super::MAX_SLOTS as u32));
    assert_eq!(
      limits.max_template_name_length,
      Some(super::super::MAX_TEMPLATE_NAME_CHARS as u32)
    );
  }
}
