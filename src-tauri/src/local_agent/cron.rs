//! The cron subset a local routine's schedule may use.
//!
//! The routine form only offers a handful of shapes (`M H * * *`,
//! `M H * * 1-5`, `M H * * D`, `M * * * *`, `*/N * * * *`), but the field
//! accepts what a person types, so this parser takes the standard five-field
//! syntax minus the parts a local install cannot promise: names (`MON`),
//! `?`, `L`, `W` and `#` are refused with `LOCAL_CRON_UNSUPPORTED` rather
//! than silently firing at the wrong time.
//!
//! Wall-clock times are resolved in the schedule's zone by the same rule the
//! local Cookie Bot uses (`local_cookie_bot::scheduler::resolve_local`):
//! spring-forward gaps step to the first existing minute, fall-back overlaps
//! use the earlier occurrence.

use chrono::{DateTime, Datelike, Utc};
use chrono_tz::Tz;
use std::collections::BTreeSet;

/// How far ahead a fire is looked for. A cron that matches nothing in a year
/// (Feb 30) never fires.
const SEARCH_DAYS: i64 = 366;

fn unsupported(detail: impl std::fmt::Display) -> String {
  crate::backend_error_with_detail("LOCAL_CRON_UNSUPPORTED", detail)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cron {
  /// Sorted, so the earliest fire of a day is found first.
  minutes: Vec<u32>,
  hours: Vec<u32>,
  days: Vec<u32>,
  months: Vec<u32>,
  /// 0 = Sunday, as `TM_WDAY`.
  weekdays: Vec<u32>,
  day_restricted: bool,
  weekday_restricted: bool,
}

/// One field (`*`, `n`, `a,b`, `a-b`, `*/n`, `a-b/n`) as sorted values, and
/// whether it was restricted at all (`*` is not).
fn numbers(part: &str, min: u32, max: u32) -> Result<(Vec<u32>, bool), String> {
  let part = part.trim();
  if part.is_empty() {
    return Err(unsupported("an empty field"));
  }
  let restricted = part != "*";
  let mut values = BTreeSet::new();
  for piece in part.split(',') {
    let piece = piece.trim();
    if piece.is_empty() {
      return Err(unsupported(format!("an empty item in '{part}'")));
    }
    let (range, step) = match piece.split_once('/') {
      Some((range, step)) => {
        let step: u32 = step
          .parse()
          .map_err(|_| unsupported(format!("the step in '{piece}'")))?;
        if step == 0 {
          return Err(unsupported(format!("a zero step in '{piece}'")));
        }
        (range.trim(), step)
      }
      None => (piece, 1),
    };
    let (low, high) = if range == "*" {
      (min, max)
    } else if let Some((from, to)) = range.split_once('-') {
      let from: u32 = from
        .parse()
        .map_err(|_| unsupported(format!("'{range}'")))?;
      let to: u32 = to.parse().map_err(|_| unsupported(format!("'{range}'")))?;
      if from > to || from < min || to > max {
        return Err(unsupported(format!("'{range}'")));
      }
      (from, to)
    } else {
      // A bare value with a step (`5/10`) means nothing; refuse it rather
      // than guess.
      if piece.contains('/') {
        return Err(unsupported(format!("'{piece}'")));
      }
      let value: u32 = range
        .parse()
        .map_err(|_| unsupported(format!("'{range}'")))?;
      if value < min || value > max {
        return Err(unsupported(format!("'{range}'")));
      }
      (value, value)
    };
    let mut value = low;
    while value <= high {
      values.insert(value);
      value += step;
    }
  }
  if values.is_empty() {
    return Err(unsupported(format!("'{part}'")));
  }
  Ok((values.into_iter().collect(), restricted))
}

/// Parse the five fields. Every refusal is `LOCAL_CRON_UNSUPPORTED`, with the
/// offending field in the detail.
pub fn parse(text: &str) -> Result<Cron, String> {
  let fields: Vec<&str> = text.split_whitespace().collect();
  if fields.len() != 5 {
    return Err(unsupported(format!("'{text}' does not have five fields")));
  }
  let (minutes, _) = numbers(fields[0], 0, 59)?;
  let (hours, _) = numbers(fields[1], 0, 23)?;
  let (days, day_restricted) = numbers(fields[2], 1, 31)?;
  let (months, _) = numbers(fields[3], 1, 12)?;
  let (weekdays, weekday_restricted) = numbers(fields[4], 0, 7)?;
  // 7 is Sunday too; fold it onto 0.
  let weekdays: Vec<u32> = weekdays
    .into_iter()
    .map(|day| day % 7)
    .collect::<BTreeSet<_>>()
    .into_iter()
    .collect();
  Ok(Cron {
    minutes,
    hours,
    days,
    months,
    weekdays,
    day_restricted,
    weekday_restricted,
  })
}

impl Cron {
  /// Classic cron day matching: with both day fields restricted a date
  /// matches if either does.
  fn matches_day(&self, date: &chrono::NaiveDate) -> bool {
    let day = self.days.contains(&date.day());
    let weekday = self
      .weekdays
      .contains(&date.weekday().num_days_from_sunday());
    match (self.day_restricted, self.weekday_restricted) {
      (true, true) => day || weekday,
      (true, false) => day,
      (false, true) => weekday,
      (false, false) => true,
    }
  }

  /// The first fire strictly after `after`, in `tz`.
  pub fn next_after(&self, tz: Tz, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let after_local = after.with_timezone(&tz);
    let start = after_local.date_naive();
    for offset in 0..=SEARCH_DAYS {
      let date = start.checked_add_signed(chrono::Duration::days(offset))?;
      if !self.months.contains(&date.month()) || !self.matches_day(&date) {
        continue;
      }
      for hour in &self.hours {
        for minute in &self.minutes {
          let Some(naive) = date.and_hms_opt(*hour, *minute, 0) else {
            continue;
          };
          let Some(at) = crate::local_cookie_bot::scheduler::resolve_local(tz, naive) else {
            continue;
          };
          if at > after_local {
            return Some(at.with_timezone(&Utc));
          }
        }
      }
    }
    None
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use chrono::{TimeZone, Timelike};

  fn at(tz: Tz, y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Utc> {
    tz.with_ymd_and_hms(y, m, d, h, min, 0)
      .unwrap()
      .with_timezone(&Utc)
  }

  fn local(tz: Tz, fire: DateTime<Utc>) -> String {
    fire.with_timezone(&tz).format("%Y-%m-%d %H:%M").to_string()
  }

  #[test]
  fn the_shapes_the_form_offers_parse() {
    for text in [
      "0 9 * * *",
      "30 18 * * 1-5",
      "15 7 * * 0",
      "15 7 * * 7",
      "*/15 * * * *",
      "0 */2 * * *",
      "5,35 8,20 * * *",
      "0 9 1-7 * *",
    ] {
      assert!(parse(text).is_ok(), "{text}");
    }
  }

  #[test]
  fn what_a_local_install_cannot_promise_is_refused_by_name() {
    for text in [
      "",
      "0 9 * *",
      "0 9 * * * *",
      "0 9 * JAN *",
      "0 9 * * MON",
      "0 9 ? * *",
      "0 9 L * *",
      "0 9 * * 5#2",
      "0 9 * * 5L",
      "0 9 15W * *",
      "60 9 * * *",
      "0 24 * * *",
      "0 9 0 * *",
      "0 9 * 13 *",
      "0 9 * * 8",
      "*/0 * * * *",
      "5/10 * * * *",
      "0 9 * * 5-1",
    ] {
      let error = parse(text).unwrap_err();
      assert!(error.contains("LOCAL_CRON_UNSUPPORTED"), "{text}: {error}");
    }
  }

  #[test]
  fn weekday_seven_is_sunday() {
    let tz = chrono_tz::UTC;
    let sunday = at(tz, 2026, 12, 20, 0, 0); // a Sunday
    for text in ["0 9 * * 0", "0 9 * * 7"] {
      let fire = parse(text).unwrap().next_after(tz, sunday).unwrap();
      assert_eq!(local(tz, fire), "2026-12-20 09:00", "{text}");
    }
  }

  #[test]
  fn the_next_fire_is_strictly_after_and_respects_ranges() {
    let tz = chrono_tz::UTC;
    // Monday 07 Dec 2026, 09:00 already passed for a weekday 09:30 fire.
    let monday = at(tz, 2026, 12, 7, 9, 0);
    let fire = parse("30 9 * * 1-5")
      .unwrap()
      .next_after(tz, monday)
      .unwrap();
    assert_eq!(local(tz, fire), "2026-12-07 09:30");
    let saturday = at(tz, 2026, 12, 12, 0, 0);
    let fire = parse("30 9 * * 1-5")
      .unwrap()
      .next_after(tz, saturday)
      .unwrap();
    assert_eq!(local(tz, fire), "2026-12-14 09:30");
    assert_eq!(fire.minute(), 30);
  }

  #[test]
  fn every_n_minutes_and_day_of_month_match() {
    let tz = chrono_tz::UTC;
    let after = at(tz, 2026, 12, 14, 10, 7);
    let fire = parse("*/15 * * * *")
      .unwrap()
      .next_after(tz, after)
      .unwrap();
    assert_eq!(local(tz, fire), "2026-12-14 10:15");
    let after = at(tz, 2026, 12, 14, 23, 50);
    let fire = parse("*/15 * * * *")
      .unwrap()
      .next_after(tz, after)
      .unwrap();
    assert_eq!(local(tz, fire), "2026-12-15 00:00");
    let after = at(tz, 2026, 12, 14, 0, 0);
    let fire = parse("0 6 1 * *").unwrap().next_after(tz, after).unwrap();
    assert_eq!(local(tz, fire), "2027-01-01 06:00");
  }

  #[test]
  fn spring_forward_gap_steps_onto_the_first_existing_minute() {
    let tz = crate::local_cookie_bot::scheduler::timezone("America/New_York");
    let after = at(tz, 2026, 3, 8, 0, 0);
    let fire = parse("30 2 * * *").unwrap().next_after(tz, after).unwrap();
    assert_eq!(local(tz, fire), "2026-03-08 03:00");
  }

  #[test]
  fn fall_back_overlap_uses_the_earlier_occurrence() {
    let tz = crate::local_cookie_bot::scheduler::timezone("America/New_York");
    let after = at(tz, 2026, 11, 1, 0, 0);
    let fire = parse("30 1 * * *").unwrap().next_after(tz, after).unwrap();
    assert_eq!(local(tz, fire), "2026-11-01 01:30");
    let offset = {
      use chrono::Offset;
      fire.with_timezone(&tz).offset().fix().local_minus_utc()
    };
    assert_eq!(offset, -4 * 3600, "EDT, the earlier pass");
  }

  #[test]
  fn a_date_that_never_comes_has_no_fire() {
    let tz = chrono_tz::UTC;
    let after = at(tz, 2026, 12, 14, 0, 0);
    assert!(parse("0 9 30 2 *").unwrap().next_after(tz, after).is_none());
  }
}
