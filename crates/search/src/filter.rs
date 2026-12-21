// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::seams::search::{IndexName, MeiliError};
use serde::de::DeserializeOwned;

#[derive(Default)]
pub struct Filter {
    pub subs: Vec<String>,
    free: Vec<String>,
    assigned: Vec<String>,
    viewer: Option<String>,
    channel: Option<String>,
    from: Option<i64>,
    to: Option<i64>,
}

struct Input<'a>(&'a str);

impl Input<'_> {
    fn eat(&mut self, prefix: &str) -> bool {
        let Some(rest) = self.0.strip_prefix(prefix) else { return false };
        self.0 = rest;
        true
    }

    fn take<T: DeserializeOwned>(&mut self) -> Option<T> {
        let mut items = serde_json::Deserializer::from_str(self.0).into_iter();
        let value = items.next()?.ok()?;
        self.0 = &self.0[items.byte_offset()..];
        Some(value)
    }
}

impl Filter {
    pub fn parse(index: IndexName, text: &str) -> Result<Self, MeiliError> {
        let mut input = Input(text);
        match index {
            IndexName::Records => Self::records(&mut input),
            IndexName::Messages => Self::messages(&mut input),
            IndexName::State => None,
        }
        .filter(|_| input.0.is_empty())
        .ok_or_else(|| MeiliError::new(400, "invalid_search_filter", "Invalid search filter"))
    }

    fn records(input: &mut Input<'_>) -> Option<Self> {
        input.eat("sub IN ").then_some(())?;
        let mut filter = Self {
            subs: input.take()?,
            ..Self::default()
        };
        input.eat(" AND (").then_some(())?;
        if input.eat("kind IN ") {
            filter.free = input.take()?;
            if input.eat(")") {
                return Some(filter);
            }
            input.eat(" OR ").then_some(())?;
        }
        input.eat("(kind IN ").then_some(())?;
        filter.assigned = input.take()?;
        input.eat(" AND seers = ").then_some(())?;
        filter.viewer = Some(input.take()?);
        input.eat("))").then_some(filter)
    }

    fn messages(input: &mut Input<'_>) -> Option<Self> {
        input.eat("sub = ").then_some(())?;
        let mut filter = Self {
            subs: vec![input.take()?],
            ..Self::default()
        };
        if input.eat(" AND channel = ") {
            filter.channel = Some(input.take()?);
        }
        if input.eat(" AND at >= ") {
            filter.from = Some(input.take()?);
        }
        if input.eat(" AND at <= ") {
            filter.to = Some(input.take()?);
        }
        Some(filter)
    }

    pub fn allows_record(&self, kind: &str, seers: &[String]) -> bool {
        self.free.iter().any(|k| k == kind)
            || self
                .viewer
                .as_ref()
                .is_some_and(|v| seers.contains(v) && self.assigned.iter().any(|k| k == kind))
    }

    pub fn allows_message(&self, channel: &str, at: i64) -> bool {
        self.channel.as_ref().is_none_or(|c| c == channel)
            && self.from.is_none_or(|start| at >= start)
            && self.to.is_none_or(|end| at <= end)
    }
}
