// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::error::Error;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub xmin: u64,
    pub xmax: u64,
    pub xip: Vec<u64>,
}

fn not_a_snapshot(text: &str) -> Error {
    Error::other(format!("not a pg_snapshot: {}", serde_json::to_string(text).unwrap_or_default()))
}

fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

pub fn parse_snapshot(text: &str) -> Result<Snapshot, Error> {
    let parts: Vec<&str> = text.splitn(3, ':').collect();
    let [xmin, xmax, xip] = parts.as_slice() else { return Err(not_a_snapshot(text)) };
    if !digits(xmin) || !digits(xmax) || xip.contains(':') {
        return Err(not_a_snapshot(text));
    }
    let listed: Vec<&str> = if xip.is_empty() { Vec::new() } else { xip.split(',').collect() };
    if listed.iter().any(|x| !digits(x)) {
        return Err(not_a_snapshot(text));
    }
    let number = |t: &str| t.parse::<u64>().map_err(|_| not_a_snapshot(text));
    let (xmin, xmax) = (number(xmin)?, number(xmax)?);
    let xip = listed.into_iter().map(number).collect::<Result<Vec<u64>, Error>>()?;
    if xmin > xmax || xip.iter().any(|x| *x < xmin || *x >= xmax) {
        return Err(not_a_snapshot(text));
    }
    Ok(Snapshot { xmin, xmax, xip })
}

pub fn xip_literal(snapshot: &Snapshot) -> String {
    format!("{{{}}}", snapshot.xip.iter().map(u64::to_string).collect::<Vec<_>>().join(","))
}

pub const MAX_SEQ: u64 = 9_223_372_036_854_775_807;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowPosition {
    pub txid: u64,
    pub seq: u64,
}

pub fn range_start(base: &Snapshot, after: RowPosition) -> RowPosition {
    if after.txid >= base.xmax { after } else { RowPosition { txid: base.xmax - 1, seq: MAX_SEQ } }
}
