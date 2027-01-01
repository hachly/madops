// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde::Deserialize;
use serde_json::Value;

use crate::wall_clock::{add_days, date_of, is_time_zone, try_instant_at, weekday_of};

const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct OpenWindow {
    pub opens: String,
    pub closes: String,
}

impl OpenWindow {
    fn span(&self, date: &str, zone: &str) -> Option<(i64, i64)> {
        let midnight = self.closes == "24:00";
        let until = if midnight || self.closes <= self.opens { add_days(date, 1).into_string() } else { date.to_owned() };
        let closes = if midnight { "00:00" } else { &self.closes };
        Some((try_instant_at(date, &self.opens, zone).ok()?, try_instant_at(&until, closes, zone).ok()?))
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct OpenDay {
    #[serde(alias = "date")]
    pub day: String,
    pub windows: Vec<OpenWindow>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WeeklyHours {
    pub time_zone: String,
    pub weekly: Vec<OpenDay>,
    pub exceptions: Vec<OpenDay>,
}

impl WeeklyHours {
    pub fn from_value(value: &Value) -> Self {
        let mut hours: Self = serde_json::from_value(value.clone()).unwrap_or_default();
        if !is_time_zone(&hours.time_zone) {
            hours.time_zone = "UTC".to_owned();
        }
        hours
    }

    pub fn spans_on(&self, date: &str) -> Vec<(i64, i64)> {
        let day = weekday_of(date).and_then(|w| DAYS.get(w as usize).copied());
        let found = self.exceptions.iter().find(|e| e.day == date).or_else(|| self.weekly.iter().find(|w| Some(w.day.as_str()) == day));
        let mut spans: Vec<(i64, i64)> = found.into_iter().flat_map(|d| &d.windows).filter_map(|w| w.span(date, &self.time_zone)).collect();
        spans.sort_unstable();
        spans
    }

    pub fn next_open(&self, at: i64) -> Option<i64> {
        let today = date_of(at, &self.time_zone);
        (0..=14).flat_map(|day| self.spans_on(&add_days(&today, day))).map(|(opens, _)| opens).filter(|opens| *opens > at).min()
    }

    pub fn is_open(&self, at: i64) -> bool {
        let today = date_of(at, &self.time_zone);
        [add_days(&today, -1), today].iter().any(|date| self.spans_on(date).iter().any(|(opens, closes)| at >= *opens && at < *closes))
    }
}
