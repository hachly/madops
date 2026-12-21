// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use napi::bindgen_prelude::AsyncTask;
use napi::{Env, Task};
use napi_derive::napi;
use std::collections::{BTreeMap, HashMap, HashSet};

const MINUTE: i64 = 60_000;

#[derive(Clone, Copy)]
#[napi(object)]
pub struct Span {
    pub start: i64,
    pub end: i64,
}

#[napi(object, use_nullable = true)]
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
}

#[napi(object)]
pub struct Team {
    pub id: u32,
    pub user_ids: Vec<String>,
    pub resource_ids: Vec<String>,
    pub hours: Vec<u32>,
}

#[napi(object, use_nullable = true)]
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
    pub step: i64,
    pub duration: i64,
    pub starts: Option<Vec<i64>>,
}

#[napi(object)]
pub struct Slot {
    pub start: i64,
    pub team: u32,
    pub seats_left: Option<i64>,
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
            let relevant = if (block && b.calendar_id.is_some()) || (!block && members.is_empty()) {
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
            let before = if block {
                self.before
            } else {
                self.before.max(b.buffer_after * MINUTE)
            };
            let after = if block {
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

    fn find(&self) -> napi::Result<Vec<Slot>> {
        if self.step < 1
            || self.duration < 1
            || self
                .teams
                .iter()
                .flat_map(|team| &team.hours)
                .any(|&id| id as usize >= self.hours.len())
        {
            return Err(napi::Error::from_reason("Invalid calendar grid"));
        }
        // Teams without hosts count bookings across the entire calendar.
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
                // Keep a bounded number of references per booking, even for group meetings.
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
        let open: Vec<_> = self.hours.iter().cloned().map(merged).collect();
        let mut found = BTreeMap::new();
        for team in &self.teams {
            let closed = if !by_member.is_empty() {
                // A host and room can match the same booking. Both checks deduplicate.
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
                let left = self.capacity.max(1) - taken.get(&start).copied().unwrap_or(0);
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

pub struct FindSlots(Schedule);

impl Task for FindSlots {
    type Output = Vec<Slot>;
    type JsValue = Vec<Slot>;

    fn compute(&mut self) -> napi::Result<Self::Output> {
        self.0.find()
    }

    fn resolve(&mut self, _env: Env, result: Self::Output) -> napi::Result<Self::JsValue> {
        Ok(result)
    }
}

#[napi]
pub fn calendar_slots(schedule: Schedule) -> AsyncTask<FindSlots> {
    AsyncTask::new(FindSlots(schedule))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hours(start: i64, end: i64) -> Span {
        Span {
            start: start * MINUTE,
            end: end * MINUTE,
        }
    }

    fn schedule() -> Schedule {
        Schedule {
            calendar_id: "office".into(),
            busy: Vec::new(),
            teams: vec![Team {
                id: 0,
                user_ids: vec!["host".into()],
                resource_ids: vec!["room".into()],
                hours: vec![0, 1],
            }],
            hours: vec![vec![hours(0, 120)], vec![hours(10, 60), hours(60, 120)]],
            calendar_hours: true,
            by_hand: false,
            days: vec![hours(0, 120)],
            max_per_day: None,
            earliest: 0,
            latest: 119 * MINUTE,
            before: 0,
            after: 0,
            capacity: 1,
            requested: 1,
            duration: 30 * MINUTE,
            step: 15 * MINUTE,
            starts: None,
        }
    }

    fn booking() -> Busy {
        Busy {
            booking_id: Some("booking".into()),
            block_id: None,
            calendar_id: Some("office".into()),
            user_ids: vec!["host".into()],
            resource_ids: vec![],
            start: 45 * MINUTE,
            end: 75 * MINUTE,
            seats: 1,
            buffer_before: 0,
            buffer_after: 0,
        }
    }

    fn times(plan: &Schedule) -> Vec<i64> {
        plan.find()
            .unwrap()
            .iter()
            .map(|s| s.start / MINUTE)
            .collect()
    }

    #[test]
    fn hours_intersect_while_the_calendar_sets_the_grid() {
        let mut plan = schedule();
        assert_eq!(times(&plan), [15, 30, 45, 60, 75, 90]);
        plan.starts = Some(vec![10 * MINUTE, 9 * MINUTE, 91 * MINUTE]);
        assert_eq!(times(&plan), [10]);
        plan.by_hand = true;
        assert_eq!(times(&plan), [9, 10, 91]);
    }

    #[test]
    fn adjacent_slots_and_buffers() {
        let mut plan = schedule();
        plan.busy.push(booking());
        assert_eq!(times(&plan), [15, 75, 90]);
        plan.busy[0].buffer_before = 5;
        plan.before = 15 * MINUTE;
        plan.busy[0].buffer_after = 10;
        assert_eq!(times(&plan), [90]);
    }

    #[test]
    fn a_group_shares_only_the_exact_session() {
        let mut plan = schedule();
        plan.capacity = 3;
        plan.requested = 2;
        plan.busy.push(booking());
        assert_eq!(times(&plan), [15, 45, 75, 90]);
        assert_eq!(plan.find().unwrap()[1].seats_left, Some(2));
        plan.busy.push(booking());
        assert_eq!(times(&plan), [15, 75, 90]);
    }

    #[test]
    fn days_are_counted_per_user_and_duplicate_bookings_count_once() {
        let mut plan = schedule();
        plan.busy = vec![booking(), booking()];
        plan.max_per_day = Some(2);
        assert_eq!(times(&plan), [15, 75, 90]);
        plan.max_per_day = Some(1);
        assert!(times(&plan).is_empty());
        plan.teams.push(Team {
            id: 1,
            user_ids: vec!["other".into()],
            resource_ids: vec![],
            hours: vec![0],
        });
        assert!(plan.find().unwrap().iter().all(|s| s.team == 1));
        assert_eq!(times(&plan), [0, 15, 30, 45, 60, 75, 90]);
        plan.busy[0].block_id = Some("block".into());
        assert_eq!(times(&plan), [0, 15, 75, 90]);
    }
}
