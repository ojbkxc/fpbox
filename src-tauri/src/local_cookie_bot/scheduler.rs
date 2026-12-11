//! The local scheduler: when an enrolment's next fire is due, claim it, start
//! the run, and move the enrolment on.
//!
//! The official service keeps every routine's next fire in its database and
//! desktops only claim what is due. A local install has no database, so this
//! module owns both halves: the pure calendar arithmetic (tested against DST
//! transitions without a browser) and the 30-second tick that turns a due
//! enrolment into a run.
//!
//! Reliability rules:
//! - one run per profile, enforced by the store's `active_runs` lease;
//! - a fire that is less than an hour late is dispatched late, not dropped;
//! - a fire later than that is recorded as `skipped`/`missed` and the
//!   enrolment moves on;
//! - every lease left on disk at startup belongs to a process that is gone
//!   (the app is single-instance), so it is marked `interrupted` and released.

use crate::cookie_bot::{CookieBotSchedule, CookieBotSlot};
use chrono::{DateTime, Datelike, Duration as ChronoDuration, LocalResult, TimeZone, Utc};
use chrono_tz::Tz;
use rand::RngExt;
use std::time::Duration;

/// How often a due enrolment is looked for. A minute's worth of lateness is
/// invisible against the 5-15 minute jitter a night already carries.
const TICK: Duration = Duration::from_secs(30);

/// A fire later than this is not dispatched: the night it belonged to is over.
const MAX_LATENESS_SECS: i64 = 3600;

/// The zone a schedule names, or UTC when it names one chrono-tz does not know.
/// A schedule is validated on save, so this is the belt to that braces.
pub fn timezone(name: &str) -> Tz {
  name.trim().parse().unwrap_or(chrono_tz::UTC)
}

/// One wall-clock time in a zone.
///
/// Spring-forward makes some local times nonexistent; stepping forward by a
/// minute lands on the first one that exists (02:30 becomes 03:00, the same
/// instant a person's clock shows). Fall-back makes some times ambiguous; the
/// earlier occurrence is chosen so a fire never waits for the second pass.
pub fn resolve_local(tz: Tz, naive: chrono::NaiveDateTime) -> Option<DateTime<Tz>> {
  match tz.from_local_datetime(&naive) {
    LocalResult::Single(at) => Some(at),
    LocalResult::Ambiguous(earlier, later) => Some(earlier.min(later)),
    LocalResult::None => {
      for minutes in 1..=180 {
        let shifted = naive + ChronoDuration::minutes(minutes);
        match tz.from_local_datetime(&shifted) {
          LocalResult::Single(at) => return Some(at),
          LocalResult::Ambiguous(earlier, later) => return Some(earlier.min(later)),
          LocalResult::None => {}
        }
      }
      None
    }
  }
}

/// The first fire strictly after `after`, searching the next eight days.
///
/// An empty `slots` list falls back to the mirrored first-slot pair, which is
/// what an older single-slot write carries.
pub fn next_fire(
  slots: &[CookieBotSlot],
  fallback_mask: u8,
  fallback_minute: u16,
  tz: Tz,
  after: DateTime<Tz>,
) -> Option<DateTime<Tz>> {
  let effective: Vec<CookieBotSlot> = if slots.is_empty() {
    vec![CookieBotSlot {
      days_mask: fallback_mask,
      run_at_minute: fallback_minute,
    }]
  } else {
    slots.to_vec()
  };

  let mut best: Option<DateTime<Tz>> = None;
  for day_offset in 0..=8i64 {
    let date = (after + ChronoDuration::days(day_offset)).date_naive();
    let bit = 1u8 << date.weekday().num_days_from_monday();
    for slot in &effective {
      if slot.days_mask & bit == 0 {
        continue;
      }
      let minute = u32::from(slot.run_at_minute.min(1439));
      let Some(naive) = date.and_hms_opt(minute / 60, minute % 60, 0) else {
        continue;
      };
      let Some(at) = resolve_local(tz, naive) else {
        continue;
      };
      if at <= after {
        continue;
      }
      if best.is_none_or(|best| at < best) {
        best = Some(at);
      }
    }
  }
  best
}

/// The next fire with the enrolment's jitter applied. Jitter only ever moves a
/// fire later, and is part of the stored `next_run_at` so two ticks cannot
/// disagree about when this night starts.
pub fn jittered(fire: DateTime<Tz>, jitter_secs: u32) -> DateTime<Tz> {
  if jitter_secs == 0 {
    return fire;
  }
  let seconds = i64::from(rand::rng().random_range(0..=jitter_secs));
  fire + ChronoDuration::seconds(seconds)
}

/// The next fire (with jitter) for a schedule, as the RFC 3339 string stored in
/// `next_run_at`. Public so saving a schedule computes it the same way the
/// scheduler advances it.
pub fn next_run_at(schedule: &CookieBotSchedule, after: DateTime<Utc>) -> Option<String> {
  let tz = timezone(&schedule.timezone);
  let after = after.with_timezone(&tz);
  next_fire(
    &schedule.slots,
    schedule.days_mask,
    schedule.run_at_minute,
    tz,
    after,
  )
  .map(|fire| jittered(fire, schedule.jitter_seconds))
  .map(|fire| fire.to_rfc3339())
}

/// Start the scheduler loop: recover crash leftovers once, then tick.
pub fn start(app: tauri::AppHandle) {
  tauri::async_runtime::spawn(async move {
    recover_stale();
    loop {
      tick(&app).await;
      tokio::time::sleep(TICK).await;
    }
  });
}

/// Mark every lease left by a previous process as interrupted, so a crash at
/// 02:00 does not silently skip the next three nights.
fn recover_stale() {
  let stale = match super::store::take_stale_active() {
    Ok(stale) => stale,
    Err(e) => {
      log::warn!("Local cookie-bot lease recovery failed err=\"{e}\"");
      return;
    }
  };
  for (profile_id, run_id) in stale {
    let Ok(Some(mut run)) = super::store::get_run(&run_id) else {
      continue;
    };
    if run.status == "pending" || run.status == "running" {
      run.status = "failed".to_string();
      run.outcome_code = Some("interrupted".to_string());
      run.ended_at = Some(chrono::Utc::now().to_rfc3339());
      if let Err(e) = super::store::update_run(&run) {
        log::warn!("Local cookie-bot interrupted run not saved profile={profile_id} err=\"{e}\"");
      }
      let _ = crate::events::emit(super::EVENT_RUN_CHANGED, &run);
    }
  }
}

async fn tick(app: &tauri::AppHandle) {
  let schedules = match super::store::load_schedules() {
    Ok(schedules) => schedules,
    Err(e) => {
      log::warn!("Local cookie-bot schedules unreadable err=\"{e}\"");
      return;
    }
  };
  let now = Utc::now();
  for mut schedule in schedules.into_iter().filter(|schedule| schedule.enabled) {
    let tz = timezone(&schedule.timezone);
    let local_now = now.with_timezone(&tz);
    let due = schedule
      .next_run_at
      .as_deref()
      .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
      .map(|at| at.with_timezone(&tz));
    let Some(due) = due else {
      schedule.next_run_at = next_run_at(&schedule, now);
      if let Err(e) = super::store::save_schedule(&schedule) {
        log::warn!("Local cookie-bot next fire not saved err=\"{e}\"");
      }
      continue;
    };
    if local_now < due {
      continue;
    }

    let run_id = uuid::Uuid::new_v4().to_string();
    let claimed = match super::store::claim_active(&schedule.profile_id, &run_id) {
      Ok(claimed) => claimed,
      Err(e) => {
        log::warn!("Local cookie-bot run slot not claimable err=\"{e}\"");
        continue;
      }
    };
    if !claimed {
      // Another run owns the profile; tonight's fire is not ours to run.
      continue;
    }

    let late = (local_now - due).num_seconds();
    if late > MAX_LATENESS_SECS {
      let run = super::new_run(
        &schedule,
        "schedule",
        "skipped",
        due.to_rfc3339(),
        schedule.max_minutes,
      );
      let mut run = run;
      run.outcome_code = Some("missed".to_string());
      run.ended_at = Some(now.to_rfc3339());
      if let Err(e) = super::store::insert_run(&run) {
        log::warn!("Local cookie-bot missed run not saved err=\"{e}\"");
      }
      let _ = super::store::release_active(&schedule.profile_id, &run_id);
      let _ = crate::events::emit(super::EVENT_RUN_CHANGED, &run);
    } else {
      let run = super::new_run(
        &schedule,
        "schedule",
        "pending",
        due.to_rfc3339(),
        schedule.max_minutes,
      );
      if let Err(e) = super::store::insert_run(&run) {
        log::warn!("Local cookie-bot run not saved err=\"{e}\"");
        let _ = super::store::release_active(&schedule.profile_id, &run_id);
        continue;
      }
      super::runner::spawn(app.clone(), run.id.clone(), schedule.profile_id.clone());
    }

    schedule.next_run_at = next_run_at(&schedule, now);
    if let Err(e) = super::store::save_schedule(&schedule) {
      log::warn!("Local cookie-bot next fire not advanced err=\"{e}\"");
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use chrono::{Offset, TimeZone};

  fn slot(mask: u8, minute: u16) -> CookieBotSlot {
    CookieBotSlot {
      days_mask: mask,
      run_at_minute: minute,
    }
  }

  const SUNDAY: u8 = 1 << 6;

  #[test]
  fn a_timezone_falls_back_to_utc_instead_of_failing_a_night() {
    assert_eq!(timezone("Europe/Berlin").name(), "Europe/Berlin");
    assert_eq!(timezone("not/a-zone").name(), "UTC");
    assert_eq!(timezone("").name(), "UTC");
  }

  #[test]
  fn spring_forward_gap_lands_on_the_first_existing_minute() {
    let tz = timezone("America/New_York");
    let after = tz.with_ymd_and_hms(2026, 3, 8, 0, 0, 0).unwrap();
    // 02:30 does not exist on 2026-03-08; clocks jump 02:00 -> 03:00.
    let fire = next_fire(&[slot(SUNDAY, 150)], SUNDAY, 150, tz, after).unwrap();
    assert_eq!(
      fire.format("%Y-%m-%d %H:%M").to_string(),
      "2026-03-08 03:00"
    );
  }

  #[test]
  fn fall_back_ambiguity_uses_the_earlier_occurrence() {
    let tz = timezone("America/New_York");
    let after = tz.with_ymd_and_hms(2026, 11, 1, 0, 0, 0).unwrap();
    // 01:30 occurs twice on 2026-11-01; the earlier (EDT) one is chosen.
    let fire = next_fire(&[slot(SUNDAY, 90)], SUNDAY, 90, tz, after).unwrap();
    assert_eq!(
      fire.format("%Y-%m-%d %H:%M").to_string(),
      "2026-11-01 01:30"
    );
    assert_eq!(fire.offset().fix().local_minus_utc(), -4 * 3600);
  }

  #[test]
  fn berlin_gap_matches_the_new_york_rule() {
    let tz = timezone("Europe/Berlin");
    let after = tz.with_ymd_and_hms(2026, 3, 29, 0, 0, 0).unwrap();
    let fire = next_fire(&[slot(SUNDAY, 150)], SUNDAY, 150, tz, after).unwrap();
    assert_eq!(
      fire.format("%Y-%m-%d %H:%M").to_string(),
      "2026-03-29 03:00"
    );
  }

  #[test]
  fn a_midnight_slot_crosses_the_day_boundary() {
    let tz = timezone("UTC");
    let after = tz.with_ymd_and_hms(2026, 12, 13, 23, 59, 0).unwrap(); // Sunday
    let monday = 1u8; // bit 0 is Monday
    let fire = next_fire(&[slot(monday, 0)], monday, 0, tz, after).unwrap();
    assert_eq!(
      fire.format("%Y-%m-%d %H:%M").to_string(),
      "2026-12-14 00:00"
    );
  }

  #[test]
  fn a_seven_day_mask_picks_the_next_minute_or_day_correctly() {
    let tz = timezone("UTC");
    let after = tz.with_ymd_and_hms(2026, 12, 14, 10, 0, 0).unwrap();
    // Daily at 09:00: today's slot has passed, so tomorrow at 09:00.
    let fire = next_fire(&[slot(0b111_1111, 540)], 0b111_1111, 540, tz, after).unwrap();
    assert_eq!(
      fire.format("%Y-%m-%d %H:%M").to_string(),
      "2026-12-15 09:00"
    );
    // Daily at 11:00: today's is still ahead.
    let fire = next_fire(&[slot(0b111_1111, 660)], 0b111_1111, 660, tz, after).unwrap();
    assert_eq!(
      fire.format("%Y-%m-%d %H:%M").to_string(),
      "2026-12-14 11:00"
    );
  }

  #[test]
  fn mirroring_pair_is_used_when_slots_are_empty() {
    let tz = timezone("UTC");
    let after = tz.with_ymd_and_hms(2026, 12, 14, 0, 0, 0).unwrap(); // Monday
    let fire = next_fire(&[], 1, 120, tz, after).unwrap();
    assert_eq!(
      fire.format("%Y-%m-%d %H:%M").to_string(),
      "2026-12-14 02:00"
    );
  }

  #[test]
  fn multiple_slots_pick_the_earliest_today() {
    let tz = timezone("UTC");
    let after = tz.with_ymd_and_hms(2026, 12, 14, 3, 0, 0).unwrap();
    let fire = next_fire(
      &[slot(1, 240), slot(1, 120), slot(1, 60)],
      1,
      240,
      tz,
      after,
    )
    .unwrap();
    assert_eq!(fire.format("%H:%M").to_string(), "04:00");
  }

  #[test]
  fn jitter_moves_a_fire_later_but_never_earlier() {
    let tz = timezone("UTC");
    let fire = tz.with_ymd_and_hms(2026, 12, 14, 2, 0, 0).unwrap();
    let shifted = jittered(fire, 600);
    assert!(shifted >= fire);
    assert!(shifted <= fire + ChronoDuration::seconds(600));
    assert_eq!(jittered(fire, 0), fire);
  }
}
