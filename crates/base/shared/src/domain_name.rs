// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use regex::Regex;

use crate::js;

pub const DOMAIN_NAME_SOURCE: &str = r"^([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+([a-z]{2,63}|xn--[a-z0-9-]{1,59})$";
pub static DOMAIN_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(DOMAIN_NAME_SOURCE).expect("domain pattern"));
pub const DOMAIN_NAME_MAX: usize = 253;

pub fn is_domain_name(host: &str) -> bool {
    js::len16(host) <= DOMAIN_NAME_MAX && DOMAIN_NAME.is_match(host)
}

pub const UNSET_NEUTRAL_DOMAIN: &str = "brand-host.invalid";

pub fn routable(host: &str) -> bool {
    let lowered = js::trim(host).to_lowercase();
    let name = lowered.strip_suffix('.').unwrap_or(&lowered);
    !name.is_empty() && name != "invalid" && !name.ends_with(".invalid")
}
