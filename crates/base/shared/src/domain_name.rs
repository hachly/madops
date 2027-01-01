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

const TWO_PART_ENDINGS: [&str; 73] = [
    "co.uk", "org.uk", "me.uk", "ltd.uk", "plc.uk", "ac.uk", "com.au", "net.au", "org.au", "co.nz", "org.nz", "net.nz", "co.za", "org.za", "com.br", "net.br", "com.mx", "co.in", "net.in", "org.in",
    "co.jp", "com.sg", "com.hk", "co.il", "org.il", "com.tr", "com.ar", "co.kr", "com.ng", "com.gh", "co.ke", "co.tz", "co.ug", "co.zw", "co.bw", "co.ma", "com.eg", "com.sa", "com.kw", "com.qa",
    "com.bh", "com.lb", "com.cy", "com.mt", "com.ua", "com.pl", "com.my", "com.ph", "com.pk", "com.bd", "com.np", "com.lk", "com.vn", "com.tw", "com.cn", "net.cn", "co.th", "co.id", "com.co", "com.pe",
    "com.ec", "com.uy", "com.py", "com.bo", "com.ve", "co.ve", "com.gt", "com.sv", "com.hn", "com.ni", "co.cr", "com.do", "com.pr",
];

pub const ZONE: &str = "The domain as registered, where its DNS records are kept.";
pub const ENTER_HOST: &str = "The Host to type for this record at the DNS host: its name inside the zone, or @ for the zone itself.";

pub fn zone_of(host: &str) -> String {
    let labels: Vec<&str> = host.split('.').collect();
    let two = labels.len().saturating_sub(2);
    let start = if two > 0 && TWO_PART_ENDINGS.contains(&labels[two..].join(".").as_str()) { two - 1 } else { two };
    labels[start..].join(".")
}

pub fn enter_host(name: &str, zone: &str) -> String {
    if name == zone { "@".to_owned() } else { name.strip_suffix(zone).and_then(|part| part.strip_suffix('.')).unwrap_or(name).to_owned() }
}

pub const UNSET_NEUTRAL_DOMAIN: &str = "brand-host.invalid";

pub fn routable(host: &str) -> bool {
    let lowered = js::trim(host).to_lowercase();
    let name = lowered.strip_suffix('.').unwrap_or(&lowered);
    !name.is_empty() && name != "invalid" && !name.ends_with(".invalid")
}
