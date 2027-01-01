// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

const MINUTE: i64 = 60_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub start: i64,
    pub end: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Busy {
    pub booking_id: Option<String>,
    pub block_id: Option<String>,
    pub calendar_id: Option<String>,
    pub user_ids: Vec<String>,
    pub resource_ids: Vec<String>,
    pub start: i64,
    pub end: i64,
    pub seats: i64,
    pub buffer_before: i64,
    pub buffer_after: i64,
    pub same_visit: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Team {
    pub id: u32,
    pub user_ids: Vec<String>,
    pub resource_ids: Vec<String>,
    pub hours: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Schedule {
    pub calendar_id: String,
    pub busy: Vec<Busy>,
    pub teams: Vec<Team>,
    pub hours: Vec<Vec<Span>>,
    pub calendar_hours: bool,
    pub by_hand: bool,
    pub days: Vec<Span>,
    pub max_per_day: Option<u32>,
    pub earliest: i64,
    pub latest: i64,
    pub before: i64,
    pub after: i64,
    pub capacity: i64,
    pub requested: i64,
    pub rental: bool,
    pub named_units: bool,
    pub step: i64,
    pub duration: i64,
    pub starts: Option<Vec<i64>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Slot {
    pub start: i64,
    pub team: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seats_left: Option<i64>,
}

pub struct UnitsInUse {
    from: Vec<(i64, i64)>,
    gap: i64,
}

impl UnitsInUse {
    pub fn of(calendar_id: &str, busy: &[Busy], before: i64, after: i64) -> Self {
        let gap = before.max(after);
        let mut changes = BTreeMap::new();
        for b in busy {
            if b.block_id.is_some() || b.calendar_id.as_deref() != Some(calendar_id) {
                continue;
            }
            let (ahead, behind) = if b.same_visit {
                (0, 0)
            } else {
                (after.max(b.buffer_before * MINUTE), before.max(b.buffer_after * MINUTE))
            };
            let (start, end) = (b.start + gap - ahead, b.end + behind);
            if start < end {
                *changes.entry(start).or_insert(0) += b.seats;
                *changes.entry(end).or_insert(0) -= b.seats;
            }
        }
        let mut used = 0;
        let from = changes.into_iter().map(|(at, change)| {
            used += change;
            (at, used)
        });
        Self { from: from.collect(), gap }
    }

    pub fn most(&self, start: i64, end: i64) -> i64 {
        let next = self.from.partition_point(|(at, _)| *at <= start);
        let during = self.from[next.saturating_sub(1)..].iter().take_while(|(at, _)| *at < end + self.gap);
        during.map(|(_, used)| *used).max().unwrap_or(0)
    }
}

fn merged(mut intervals: Vec<Span>) -> Vec<Span> {
    intervals.sort_unstable_by_key(|s| s.start);
    let mut out: Vec<Span> = Vec::new();
    for interval in intervals {
        if let Some(last) = out.last_mut()
            && last.end >= interval.start
        {
            last.end = last.end.max(interval.end);
        } else if interval.start < interval.end {
            out.push(interval);
        }
    }
    out
}

fn covers(intervals: &[Span], start: i64, end: i64) -> bool {
    let i = intervals.partition_point(|span| span.end < end);
    intervals.get(i).is_some_and(|span| span.start <= start)
}

impl Schedule {
    fn same_calendar(&self, b: &Busy) -> bool {
        b.calendar_id.as_ref() == Some(&self.calendar_id)
    }

    fn group_session(&self, b: &Busy) -> bool {
        self.capacity > 1
            && !self.rental
            && self.same_calendar(b)
            && b.block_id.is_none()
            && b.end - b.start == self.duration
    }

    fn full_days<'a>(
        &self,
        team: &Team,
        closed: &mut Vec<Span>,
        busy: impl Iterator<Item = &'a Busy>,
    ) {
        let Some(limit) = self.max_per_day else {
            return;
        };
        let mut bookings = vec![HashSet::new(); self.days.len()];
        for b in busy {
            let Some(id) = &b.booking_id else { continue };
            if b.block_id.is_some() || !self.same_calendar(b) {
                continue;
            }
            let i = self.days.partition_point(|d| d.end <= b.start);
            if !self.days.get(i).is_some_and(|d| d.start <= b.start) {
                continue;
            }
            if team.user_ids.is_empty() {
                bookings[i].insert((None, id, b.start));
            } else {
                for user in &team.user_ids {
                    if b.user_ids.contains(user) {
                        bookings[i].insert((Some(user), id, b.start));
                    }
                }
            }
        }
        for (&day, bookings) in self.days.iter().zip(bookings) {
            let mut counts = HashMap::new();
            for (user, _, _) in bookings {
                *counts.entry(user).or_insert(0_u32) += 1;
            }
            if limit == 0 || counts.values().any(|n| *n >= limit) {
                closed.push(day);
            }
        }
    }

    fn unavailable_starts<'a>(
        &self,
        team: &Team,
        busy: impl Iterator<Item = &'a Busy> + Clone,
    ) -> Vec<Span> {
        let members: HashSet<_> = team.user_ids.iter().chain(&team.resource_ids).collect();
        let mut closed = Vec::new();
        for b in busy.clone() {
            let block = b.block_id.is_some();
            let relevant = if self.rental && !block && self.same_calendar(b) {
                self.named_units && b.resource_ids.iter().any(|id| team.resource_ids.contains(id))
            } else if (block && b.calendar_id.is_some()) || (!block && members.is_empty()) {
                self.same_calendar(b)
            } else {
                b.user_ids
                    .iter()
                    .chain(&b.resource_ids)
                    .any(|id| members.contains(id))
            };
            if !relevant {
                continue;
            }
            let before = if b.same_visit {
                0
            } else if block {
                self.before
            } else {
                self.before.max(b.buffer_after * MINUTE)
            };
            let after = if b.same_visit {
                0
            } else if block {
                self.after
            } else {
                self.after.max(b.buffer_before * MINUTE)
            };
            let start = b.start - self.duration - after + 1;
            let end = b.end + before;
            if self.group_session(b) {
                closed.push(Span {
                    start,
                    end: b.start,
                });
                closed.push(Span {
                    start: b.start + 1,
                    end,
                });
            } else {
                closed.push(Span { start, end });
            }
        }
        self.full_days(team, &mut closed, busy);
        merged(closed)
    }

    fn find(&self) -> Result<Vec<Slot>, String> {
        if self.step < 1
            || self.duration < 1
            || self
                .teams
                .iter()
                .flat_map(|team| &team.hours)
                .any(|&id| id as usize >= self.hours.len())
        {
            return Err("Invalid calendar grid".to_owned());
        }
        let indexed = self.teams.len() > 4
            && !self.busy.is_empty()
            && self
                .teams
                .iter()
                .all(|t| t.user_ids.len() == 1 && t.resource_ids.len() <= 1);
        let mut by_member = HashMap::<&String, Vec<&Busy>>::new();
        let mut shared = Vec::new();
        let mut taken = HashMap::new();
        for b in &self.busy {
            if indexed {
                if (b.block_id.is_some() && b.calendar_id.is_some())
                    || b.user_ids.len() + b.resource_ids.len() > 8
                {
                    shared.push(b);
                } else {
                    for id in b.user_ids.iter().chain(&b.resource_ids) {
                        by_member.entry(id).or_default().push(b);
                    }
                }
            }
            if self.group_session(b) {
                *taken.entry(b.start).or_insert(0_i64) += b.seats;
            }
        }
        let units = self.rental.then(|| UnitsInUse::of(&self.calendar_id, &self.busy, self.before, self.after));
        let open: Vec<_> = self.hours.iter().cloned().map(merged).collect();
        let mut found = BTreeMap::new();
        for team in &self.teams {
            let closed = if !by_member.is_empty() {
                let relevant = team
                    .user_ids
                    .iter()
                    .chain(&team.resource_ids)
                    .filter_map(|id| by_member.get(id))
                    .flatten()
                    .chain(&shared)
                    .copied();
                self.unavailable_starts(team, relevant)
            } else {
                self.unavailable_starts(team, self.busy.iter())
            };
            let mut consider = |start| {
                if start < self.earliest || start > self.latest || found.contains_key(&start) {
                    return;
                }
                if !self.by_hand
                    && !team
                        .hours
                        .iter()
                        .all(|&id| covers(&open[id as usize], start, start + self.duration))
                {
                    return;
                }
                if covers(&closed, start, start + 1) {
                    return;
                }
                let used = match &units {
                    Some(units) => units.most(start, start + self.duration),
                    None => taken.get(&start).copied().unwrap_or(0),
                };
                let left = self.capacity.max(1) - used;
                if left > 0 && left >= self.requested {
                    found.insert(
                        start,
                        Slot {
                            start,
                            team: team.id,
                            seats_left: (self.capacity > 1).then_some(left),
                        },
                    );
                }
            };
            if let Some(starts) = &self.starts {
                for &start in starts {
                    consider(start);
                }
            } else {
                let anchors = if self.calendar_hours {
                    1
                } else {
                    team.hours.len()
                };
                for &id in team.hours.iter().take(anchors) {
                    for span in &self.hours[id as usize] {
                        let mut start = span.start;
                        while start < span.end && start <= self.latest {
                            consider(start);
                            start += self.step;
                        }
                    }
                }
            }
        }
        Ok(found.into_values().collect())
    }
}

pub fn calendar_slots(schedule: &Schedule) -> Result<Vec<Slot>, String> {
    schedule.find()
}
