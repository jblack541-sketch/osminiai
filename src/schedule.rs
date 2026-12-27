//! Numeric five-field UTC cron. Jump by day for dates that cannot match.
use crate::{OsMiniError as E, Result};
use chrono::{DateTime, Datelike, Duration, Timelike, Utc};
use serde_json::Value;

fn invalid() -> E {
    E::Invalid("expected interval_ms >= 1000 or five-field UTC cron".into())
}
fn field(spec: &str, min: u32, max: u32) -> Result<u64> {
    let number = |s: &str| s.parse::<u32>().map_err(|_| invalid());
    let mut bits = 0;
    for item in spec.split(',') {
        let (range, step) = match item.split_once('/') {
            Some((r, s)) => (r, number(s)?),
            None => (item, 1),
        };
        let (a, b) = match range.split_once('-') {
            Some((a, b)) => (number(a)?, number(b)?),
            None if range == "*" => (min, max),
            None => (number(range)?, number(range)?),
        };
        if a < min || b > max || a > b || step == 0 {
            return Err(invalid());
        }
        for i in (a..=b).step_by(step as usize) {
            bits |= 1 << i
        }
    }
    Ok(bits)
}

pub fn next(schedule: &Value, ms: u64) -> Result<u64> {
    if let Some(interval) = schedule.get("interval_ms") {
        if schedule.get("cron").is_some() {
            return Err(invalid());
        }
        return ms
            .checked_add(
                interval
                    .as_u64()
                    .filter(|n| *n >= 1000)
                    .ok_or_else(invalid)?,
            )
            .ok_or_else(invalid);
    }
    let parts: Vec<_> = schedule["cron"]
        .as_str()
        .ok_or_else(invalid)?
        .split_whitespace()
        .collect();
    let [m, h, d, mo, w] = parts[..] else {
        return Err(invalid());
    };
    let (minutes, hours, days, months, week) = (
        field(m, 0, 59)?,
        field(h, 0, 23)?,
        field(d, 1, 31)?,
        field(mo, 1, 12)?,
        field(w, 0, 7)?,
    );
    let mut t =
        DateTime::<Utc>::from_timestamp(((ms / 60000 + 1) * 60) as i64, 0).ok_or_else(invalid)?;
    let has = |mask: u64, n: u32| mask & (1 << n) != 0;
    for _ in 0..366 * 9 {
        let wd = t.weekday().num_days_from_sunday();
        let dow = has(week, wd) || wd == 0 && has(week, 7);
        let dom = has(days, t.day());
        let date = if d == "*" || w == "*" {
            dom && dow
        } else {
            dom || dow
        };
        if date && has(months, t.month()) {
            for hour in t.hour()..24 {
                if !has(hours, hour) {
                    continue;
                }
                for minute in 0..60 {
                    if has(minutes, minute) && (hour > t.hour() || minute >= t.minute()) {
                        return Ok(t
                            .with_hour(hour)
                            .unwrap()
                            .with_minute(minute)
                            .unwrap()
                            .timestamp_millis() as u64);
                    }
                }
            }
        }
        t = (t + Duration::days(1))
            .with_hour(0)
            .unwrap()
            .with_minute(0)
            .unwrap();
    }
    Err(invalid())
}

#[test]
fn cron() {
    use serde_json::json;
    assert_eq!(next(&json!({"cron":"*/5 * * * *"}), 0).unwrap(), 300000);
    assert_eq!(next(&json!({"cron":"0 0 * * 7"}), 0).unwrap(), 3 * 86400000);
    for bad in ["* *", "*/0 * * * *", "60 * * * *", "* * 30 2 *"] {
        assert!(next(&json!({"cron":bad}), 0).is_err());
    }
}
