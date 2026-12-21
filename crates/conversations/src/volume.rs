// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::parse_instant_ms;
use serde_json::Value;

use crate::util::{get, ms, one_of, text};

#[derive(Clone, Debug, PartialEq)]
pub struct TextRamp {
    pub new_for_days: i64,
    pub per_day: Vec<i64>,
}

pub fn default_text_ramp() -> TextRamp {
    TextRamp {
        new_for_days: 30,
        per_day: vec![100, 250, 500, 750, 1500, 2250, 3000, 5000],
    }
}

const DAY_MS: i64 = 86_400_000;
const LOOK_AHEAD_DAYS: i64 = 31;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placed {
    pub wait_until: Option<i64>,
    pub cap: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct TextVolume {
    pub per_day: i64,
    pub due_today: i64,
    pub next_day_at: i64,
    today: i64,
    first: i64,
    new_until: i64,
    caps: Vec<i64>,
    counts: Vec<i64>,
}

impl TextVolume {
    fn cap_on(&self, day_start: i64) -> Option<i64> {
        if day_start >= self.new_until {
            return None;
        }
        let level = ((day_start - self.first) as f64 / DAY_MS as f64)
            .round()
            .max(0.0) as usize;
        self.caps
            .get(level.min(self.caps.len().saturating_sub(1)))
            .copied()
    }

    pub fn place(&self, wanted: i64) -> Placed {
        let from = (((wanted - self.today) as f64) / DAY_MS as f64)
            .floor()
            .max(0.0) as usize;
        if from >= self.counts.len() {
            return Placed {
                wait_until: None,
                cap: None,
            };
        }
        for i in from..self.counts.len() {
            let day_start = self.today + i as i64 * DAY_MS;
            let cap = self.cap_on(day_start);
            if cap.is_none_or(|c| self.counts[i] < c) {
                return Placed {
                    wait_until: if i == from { None } else { Some(day_start) },
                    cap,
                };
            }
        }
        Placed {
            wait_until: Some(self.today + self.counts.len() as i64 * DAY_MS),
            cap: None,
        }
    }
}

pub fn place_within(volume: &TextVolume, wanted: i64, opening: &dyn Fn(i64) -> i64) -> Placed {
    let mut at = wanted;
    for _ in 0..LOOK_AHEAD_DAYS {
        let placed = volume.place(at);
        let Some(wait) = placed.wait_until else {
            return Placed {
                wait_until: if at == wanted { None } else { Some(at) },
                cap: placed.cap,
            };
        };
        at = opening(wait);
    }
    Placed {
        wait_until: Some(at),
        cap: None,
    }
}

fn ints(value: &Value) -> Vec<i64> {
    match value {
        Value::Array(items) => items
            .iter()
            .map(|v| v.as_f64().map_or(0, |f| f as i64))
            .collect(),
        _ => Vec::new(),
    }
}

pub async fn text_volume(db: &Db, ramp: &TextRamp) -> Result<Option<TextVolume>, Error> {
    if ramp.per_day.is_empty() {
        return Ok(None);
    }
    let row = one_of(
        db,
        "SELECT account_made, to_char(first_day, 'YYYY-MM-DD') AS first_day, to_char(today, 'YYYY-MM-DD') AS today, counts, per_day FROM public.conversations_text_volume($1, $2)",
        &[Param::from(ramp.new_for_days.to_string()), Param::from(LOOK_AHEAD_DAYS.to_string())],
    )
    .await?;
    let Some(row) = row else { return Ok(None) };
    let caps = if get(&row, "per_day").is_null() {
        ramp.per_day.clone()
    } else {
        ints(get(&row, "per_day"))
    };
    let midnight = |date: &str| parse_instant_ms(&format!("{date}T00:00:00Z")).unwrap_or(0);
    let today = midnight(&text(&row, "today").unwrap_or_default());
    let first = text(&row, "first_day").map_or(today, |d| midnight(&d));
    let new_until = ms(&row, "account_made").unwrap_or(0) + ramp.new_for_days * DAY_MS;
    let counts = ints(get(&row, "counts"));
    let mut volume = TextVolume {
        per_day: 0,
        due_today: counts.first().copied().unwrap_or(0),
        next_day_at: today + DAY_MS,
        today,
        first,
        new_until,
        caps,
        counts,
    };
    volume.per_day = volume.cap_on(today).unwrap_or(0);
    Ok(Some(volume))
}
