// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod accounts;
pub mod bulk;
pub mod clients;
mod cloud;
pub mod creating;
mod setup;
pub mod get_started;
pub mod home;
pub mod plan_events;
pub mod plans;
pub mod profile;
pub mod public_profile;
pub mod rebilling;
pub mod reselling;

use madops_base::tool::Tool;
use madops_base::{Module, Platform};
use serde_json::Value;

pub fn text<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

pub fn given(input: &Value, key: &str) -> bool {
    input.get(key).is_some()
}

pub fn texts(input: &Value, key: &str) -> Vec<String> {
    input.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

pub use crate::store::unique;

pub fn parse_int(text: &str) -> Option<i64> {
    let t = madops_base::shared::js::trim(text);
    let (sign, rest) = match t.as_bytes().first() {
        Some(b'-') => (-1, &t[1..]),
        Some(b'+') => (1, &t[1..]),
        _ => (1, t),
    };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return None;
    }
    Some(sign * digits.parse::<i64>().unwrap_or(i64::MAX))
}

pub fn all() -> Vec<Tool> {
    let mut out = clients::tools();
    out.extend(bulk::tools());
    out.extend(home::tools());
    out.extend(get_started::tools());
    out.extend(rebilling::tools());
    out.extend(plans::tools());
    out.extend(plan_events::tools());
    out.extend(reselling::tools());
    out.extend(accounts::tools());
    out.extend(profile::tools());
    out.extend(creating::tools());
    out.extend(cloud::tools());
    out.extend(crate::partner_cloud::tools());
    out.extend(public_profile::tools());
    out
}

pub fn register(module: Module) -> Module {
    let module = bulk::register(module);
    let module = home::register(module);
    let module = get_started::register(module);
    let module = rebilling::register(module);
    let module = plans::register(module);
    let module = plan_events::register(module);
    let module = reselling::register(module);
    let module = accounts::register(module);
    let module = profile::register(module);
    let module = creating::register(module);
    public_profile::register(module)
}

pub fn provide(platform: &Platform) {
    bulk::provide(platform);
    home::provide(platform);
    get_started::provide(platform);
    rebilling::provide(platform);
    plans::provide(platform);
    plan_events::provide(platform);
    reselling::provide(platform);
    accounts::provide(platform);
    profile::provide(platform);
    creating::provide(platform);
    public_profile::provide(platform);
}
