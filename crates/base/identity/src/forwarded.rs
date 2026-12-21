// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, LazyLock};

use madops_base_shared::js;
use regex::Regex;

use crate::request::{Request, js_host};

pub type PeerAddress = Arc<dyn Fn(&Request) -> Option<String> + Send + Sync>;

#[derive(Clone, Default)]
pub struct ProxyTrust {
    pub trusted_proxies: TrustedProxies,
    pub peer_address: Option<PeerAddress>,
    pub forwarded_host: Option<bool>,
}

impl ProxyTrust {
    pub fn socket_peer(trusted_proxies: TrustedProxies, forwarded_host: Option<bool>) -> Self {
        Self { trusted_proxies, peer_address: Some(Arc::new(|request: &Request| request.peer.clone())), forwarded_host }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestOrigin {
    pub host: String,
    pub client_address: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EdgePlace {
    pub country: Option<String>,
    pub region: Option<String>,
    pub city: Option<String>,
}

static HOST: LazyLock<Regex> = LazyLock::new(|| {
    let label = "[a-z0-9](?:[a-z0-9-]*[a-z0-9])?";
    Regex::new(&format!("^{label}(?:\\.{label})*(?::[0-9]{{1,5}})?$")).expect("host pattern")
});
static HOST_PARTS: LazyLock<Regex> = LazyLock::new(|| Regex::new("^([^:]*)(:[^:]*)?$").expect("host parts pattern"));
static MAPPED: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i-u)^::ffff:([0-9]+\\.[0-9]+\\.[0-9]+\\.[0-9]+)$").expect("mapped pattern"));
static ZONE: LazyLock<Regex> = LazyLock::new(|| Regex::new("^([^%]*)%[0-9a-zA-Z.:-]+$").expect("zone pattern"));
static COUNTRY: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Z]{2}$").expect("country pattern"));

pub fn normalize_host(value: &str) -> Option<String> {
    let lower = js::to_lower(js::trim(value));
    let caps = HOST_PARTS.captures(&lower)?;
    let first = caps.get(1).map_or("", |m| m.as_str());
    let name = first.strip_suffix('.').unwrap_or(first);
    let host = format!("{name}{}", caps.get(2).map_or("", |m| m.as_str()));
    HOST.is_match(&host).then_some(host)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rule {
    Address(IpAddr),
    Subnet(IpAddr, u8),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrustedProxies {
    rules: Vec<Rule>,
}

pub fn parse_ip(text: &str) -> Option<IpAddr> {
    if let Ok(v4) = text.parse::<Ipv4Addr>() {
        return Some(IpAddr::V4(v4));
    }
    let bare = ZONE.captures(text).and_then(|c| c.get(1)).map_or(text, |m| m.as_str());
    if bare.contains('%') {
        return None;
    }
    bare.parse::<Ipv6Addr>().ok().map(IpAddr::V6)
}

fn js_integer(text: &str) -> Option<f64> {
    let value = js::number(text);
    (value.is_finite() && value.fract() == 0.0).then_some(value)
}

impl TrustedProxies {
    pub fn parse<S: AsRef<str>>(list: &[S]) -> Result<Self, String> {
        let mut rules = Vec::new();
        for entry in list {
            let entry = entry.as_ref();
            let mut parts = entry.split('/');
            let address = parts.next().unwrap_or("");
            let prefix = parts.next();
            let Some(ip) = parse_ip(address) else {
                return Err(format!("trusted proxy {entry} is not an IP address or CIDR range"));
            };
            match prefix {
                None => rules.push(Rule::Address(ip)),
                Some(bits) => {
                    let max = if ip.is_ipv4() { 32.0 } else { 128.0 };
                    let Some(n) = js_integer(bits) else {
                        return Err(format!("The value of \"prefix\" is out of range. It must be an integer. Received {}", js::number_string(js::number(bits))));
                    };
                    if !(0.0..=max).contains(&n) {
                        return Err(format!("The value of \"prefix\" is out of range. It must be >= 0 && <= {max}. Received {}", js::number_string(n)));
                    }
                    rules.push(Rule::Subnet(ip, n as u8));
                }
            }
        }
        Ok(Self { rules })
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    fn check(&self, address: IpAddr) -> bool {
        self.rules.iter().any(|rule| rule_matches(*rule, address))
    }
}

fn mapped(v6: Ipv6Addr) -> Option<Ipv4Addr> {
    let s = v6.segments();
    (s[0..5] == [0, 0, 0, 0, 0] && s[5] == 0xffff).then(|| Ipv4Addr::new((s[6] >> 8) as u8, s[6] as u8, (s[7] >> 8) as u8, s[7] as u8))
}

fn to_v6(address: IpAddr) -> Ipv6Addr {
    match address {
        IpAddr::V4(v4) => v4.to_ipv6_mapped(),
        IpAddr::V6(v6) => v6,
    }
}

fn prefix_matches(network: u128, address: u128, prefix: u32) -> bool {
    if prefix == 0 {
        return true;
    }
    let mask = u128::MAX << (128 - prefix);
    network & mask == address & mask
}

fn rule_matches(rule: Rule, address: IpAddr) -> bool {
    match rule {
        Rule::Address(IpAddr::V4(net)) => match address {
            IpAddr::V4(a) => a == net,
            IpAddr::V6(a) => mapped(a) == Some(net),
        },
        Rule::Address(IpAddr::V6(net)) => to_v6(address) == net,
        Rule::Subnet(IpAddr::V4(net), prefix) => {
            let a = match address {
                IpAddr::V4(a) => a,
                IpAddr::V6(a) => match mapped(a) {
                    Some(a) => a,
                    None => return false,
                },
            };
            prefix_matches(u128::from(u32::from(net)) << 96, u128::from(u32::from(a)) << 96, u32::from(prefix))
        }
        Rule::Subnet(IpAddr::V6(net), prefix) => prefix_matches(u128::from(net), u128::from(to_v6(address)), u32::from(prefix)),
    }
}

struct Plain {
    address: String,
    ip: IpAddr,
}

fn plain_address(value: &str) -> Option<Plain> {
    let trimmed = js::trim(value);
    let address = MAPPED.captures(trimmed).and_then(|c| c.get(1)).map_or(trimmed, |m| m.as_str());
    parse_ip(address).map(|ip| Plain { address: address.to_owned(), ip })
}

fn is_trusted(blocks: &TrustedProxies, value: &str) -> bool {
    plain_address(value).is_some_and(|plain| blocks.check(plain.ip))
}

pub fn trusted_peer(address: Option<&str>, trusted_proxies: &TrustedProxies) -> bool {
    address.is_some_and(|a| !trusted_proxies.is_empty() && is_trusted(trusted_proxies, a))
}

fn last_value(header: Option<String>) -> Option<String> {
    let header = header?;
    header.split(',').map(js::trim).filter(|v| !v.is_empty()).last().map(str::to_owned)
}

fn forwarded_client(header: Option<String>, blocks: &TrustedProxies) -> Option<String> {
    let header = header?;
    let hops: Vec<&str> = header.split(',').map(js::trim).collect();
    for hop in hops.iter().rev() {
        let plain = plain_address(hop)?;
        if !blocks.check(plain.ip) {
            return Some(plain.address);
        }
    }
    None
}

fn peer_of(request: &Request, trust: &ProxyTrust) -> Option<String> {
    trust.peer_address.as_ref().and_then(|peer| peer(request))
}

pub fn request_origin(request: &Request, trust: &ProxyTrust) -> Option<RequestOrigin> {
    let peer = peer_of(request, trust);
    let url_host = js_host(&request.url);
    let blocks = &trust.trusted_proxies;
    if let Some(peer) = peer.as_deref().filter(|p| is_trusted(blocks, p)) {
        let forwarded = if trust.forwarded_host == Some(false) { None } else { last_value(request.header("x-forwarded-host")) };
        let host = normalize_host(forwarded.as_deref().unwrap_or(&url_host))?;
        let client = forwarded_client(request.header("x-forwarded-for"), blocks);
        let client_address = client.or_else(|| plain_address(peer).map(|p| p.address)).unwrap_or_else(|| peer.to_owned());
        return Some(RequestOrigin { host, client_address: Some(client_address) });
    }
    normalize_host(&url_host).map(|host| RequestOrigin { host, client_address: peer })
}

pub fn edge_place(request: &Request, trust: &ProxyTrust) -> EdgePlace {
    let Some(peer) = peer_of(request, trust) else { return EdgePlace::default() };
    if !is_trusted(&trust.trusted_proxies, &peer) {
        return EdgePlace::default();
    }
    let text = |name: &str| -> Option<String> {
        let value = request.header(name).map(|v| js::trim(&v).to_owned()).unwrap_or_default();
        (!value.is_empty() && js::len16(&value) <= 100).then_some(value)
    };
    let country = text("cf-ipcountry").map(|c| c.to_uppercase());
    let country = country.filter(|c| COUNTRY.is_match(c) && c != "XX" && c != "T1");
    EdgePlace { country, region: text("cf-region"), city: text("cf-ipcity") }
}
