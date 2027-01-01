// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, LazyLock};

use madops_base_core::error::Error;
use regex::Regex;
use sha2::{Digest, Sha256};

pub const APP_ROLE: &str = "mados_app";
pub const MIGRATOR_ROLE: &str = "mados_migrator";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Api,
    Worker,
    All,
    Migrate,
}

impl Role {
    pub const ALL: [Role; 4] = [Role::Api, Role::Worker, Role::All, Role::Migrate];

    pub fn as_str(self) -> &'static str {
        match self {
            Role::Api => "api",
            Role::Worker => "worker",
            Role::All => "all",
            Role::Migrate => "migrate",
        }
    }

    pub fn of(text: &str) -> Option<Role> {
        Self::ALL.into_iter().find(|role| role.as_str() == text)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DatabaseUrls {
    pub app: String,
    pub migrator: String,
    pub admin: Option<String>,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vertex {
    pub project: String,
    pub regions: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayKey {
    pub id: String,
    pub secret: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Relay {
    pub url: String,
    pub key: RelayKey,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Zitadel {
    pub url: String,
    pub system_key: Option<String>,
    pub audience: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turnstile {
    pub site_key: String,
    pub secret_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Umami {
    pub origin: String,
    pub website_id: String,
}

pub struct InstalledConfig(pub Arc<Config>);

pub fn installed_config(seams: &madops_base_core::seams::Seams) -> Option<Arc<Config>> {
    seams.find::<InstalledConfig>().map(|held| held.0.clone())
}

#[derive(Clone)]
pub struct Config {
    pub role: Role,
    pub workflow_code_concurrency: i64,
    pub port: f64,
    pub environment: String,
    pub database: DatabaseUrls,
    seed: Arc<Vec<u8>>,
    pub file_origin: String,
    pub app_hosts: Vec<String>,
    pub app_moved_from: Vec<String>,
    pub mcp_host: Option<String>,
    pub mcp_moved_from: Vec<String>,
    pub well_known: BTreeMap<String, String>,
    pub hook_base: String,
    pub preview_origin: Option<String>,
    pub pay_origin: Option<String>,
    pub link_origin: String,
    pub web_root: Option<String>,
    pub vertex: Option<Vertex>,
    pub relay: Option<Relay>,
    pub relay_connect_url: Option<String>,
    pub zitadel: Option<Zitadel>,
    pub edge: bool,
    pub trusted_proxies: Vec<String>,
    pub neutral_domain: Option<String>,
    pub signup_hosts: Vec<String>,
    pub parked_modules: Vec<String>,
    pub turnstile: Option<Turnstile>,
    pub umami: Option<Umami>,
    pub setup_token_sha256: Option<String>,
    pub billing_off: bool,
    pub self_hosted: bool,
    pub env: Arc<BTreeMap<String, String>>,
}

impl Config {
    pub fn key(&self, purpose: &str) -> [u8; 32] {
        crate::start::key(&self.seed, purpose)
    }

    pub fn env(&self, name: &str) -> Option<&str> {
        self.env.get(name).map(String::as_str)
    }
}

static HOST_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)+$").expect("host name pattern"));
static WELL_KNOWN_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_~-][A-Za-z0-9._~-]*(/[A-Za-z0-9_~-][A-Za-z0-9._~-]*)*/?$").expect("well-known name pattern"));
static UMAMI_HOST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([a-z0-9]([a-z0-9-]*[a-z0-9])?\.)+[a-z]{2,}$").expect("umami host pattern"));
static WEBSITE_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").expect("website id pattern"));
static BITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]{1,3}$").expect("bits pattern"));
static CLIENT_HOST_WORDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"mados|madops|localhost").expect("client host words"));

const CLIENT_HOSTS: [&str; 5] = ["MADOS_SITES_DOMAIN", "MADOS_PREVIEW_ORIGIN", "MADOS_WEB_SITES_DOMAIN", "MADOS_WEB_PREVIEW_DOMAIN", "MADOS_EDITOR_DOMAIN"];

fn trim(value: Option<&String>) -> String {
    value.map(|v| crate::log::js_trim(v).to_owned()).unwrap_or_default()
}

pub fn list(value: Option<&str>) -> Vec<String> {
    value.unwrap_or_default().split(',').map(crate::log::js_trim).filter(|s| !s.is_empty()).map(str::to_owned).collect()
}

fn host_name_like(value: &str) -> bool {
    (1..=253).contains(&value.chars().count()) && HOST_NAME.is_match(value)
}

fn mcp_host(env: &BTreeMap<String, String>) -> Result<Option<String>, Error> {
    let value = trim(env.get("MADOS_MCP_HOST")).to_lowercase();
    if value.is_empty() {
        return Ok(None);
    }
    if !host_name_like(&value) {
        return Err(Error::other(format!("MADOS_MCP_HOST: {value} is not a host name")));
    }
    Ok(Some(value))
}

fn well_known(env: &BTreeMap<String, String>) -> Result<BTreeMap<String, String>, Error> {
    let given = trim(env.get("MADOS_MCP_WELL_KNOWN"));
    let mut files: BTreeMap<String, String> = if given.is_empty() {
        BTreeMap::new()
    } else {
        serde_json::from_str(&given).map_err(|_| Error::other("MADOS_MCP_WELL_KNOWN is a JSON object: each name under /.well-known/ to the text it answers"))?
    };
    if let Some(name) = files.iter().find(|(name, text)| !WELL_KNOWN_NAME.is_match(name) || name.starts_with("oauth-") || text.is_empty()).map(|(name, _)| name) {
        return Err(Error::other(format!("MADOS_MCP_WELL_KNOWN: \"{name}\" needs a plain name that does not start with oauth-, and a text")));
    }
    let openai = trim(env.get("MADOS_OPENAI_APPS_CHALLENGE"));
    if !openai.is_empty() {
        files.insert("openai-apps-challenge".into(), openai);
    }
    Ok(files)
}

fn neutral_domain(env: &BTreeMap<String, String>, production: bool) -> Result<Option<String>, Error> {
    let value = trim(env.get("MADOS_NEUTRAL_DOMAIN")).to_lowercase();
    if value.is_empty() {
        if production {
            return Err(Error::other("MADOS_NEUTRAL_DOMAIN is not set: neutral Brand hosts, their links and fallback mail need a domain this deployment holds"));
        }
        return Ok(None);
    }
    if !host_name_like(&value) {
        return Err(Error::other(format!("MADOS_NEUTRAL_DOMAIN: {value} is not a domain name")));
    }
    Ok(Some(value))
}

fn check_client_hosts(env: &BTreeMap<String, String>, production: bool) -> Result<(), Error> {
    if !production {
        return Ok(());
    }
    for name in CLIENT_HOSTS {
        let value = trim(env.get(name)).to_lowercase();
        if value.is_empty() {
            return Err(Error::other(format!("{name} is not set: in production every host an Agency's clients see must be one this deployment names")));
        }
        let host = value.strip_prefix("https://").unwrap_or(&value);
        let hosting = matches!(name, "MADOS_WEB_SITES_DOMAIN" | "MADOS_WEB_PREVIEW_DOMAIN" | "MADOS_SITES_DOMAIN" | "MADOS_PREVIEW_ORIGIN")
            && (host == "madops.uk" || host.ends_with(".madops.uk"));
        if !hosting && CLIENT_HOST_WORDS.is_match(&value) {
            return Err(Error::other(format!("{name}: {value} names madOps, madOS or localhost, which an Agency's clients must never see")));
        }
    }
    Ok(())
}

pub fn ip_family(address: &str) -> u8 {
    if address.parse::<Ipv4Addr>().is_ok() {
        return 4;
    }
    let bare = address.split_once('%').map_or(address, |(head, zone)| if zone.is_empty() { address } else { head });
    if bare.parse::<Ipv6Addr>().is_ok() { 6 } else { 0 }
}

pub fn trusted_proxies(env: &BTreeMap<String, String>) -> Result<Vec<String>, Error> {
    let mut named = Vec::new();
    if env.get("K_SERVICE").is_some_and(|v| !v.is_empty()) {
        named.push("169.254.0.0/16".to_owned());
    }
    named.extend(list(env.get("MADOS_TRUSTED_PROXIES").map(String::as_str)));
    for entry in &named {
        let mut parts = entry.split('/');
        let address = parts.next().unwrap_or_default();
        let bits = parts.next();
        let family = ip_family(address);
        let max = if family == 4 { 32 } else { 128 };
        if family == 0 || bits.is_some_and(|bits| !(BITS.is_match(bits) && bits.parse::<u32>().is_ok_and(|b| b <= max))) {
            return Err(Error::other(format!("MADOS_TRUSTED_PROXIES: {entry} is not an address or a CIDR range")));
        }
    }
    Ok(named)
}

fn required<'a>(env: &'a BTreeMap<String, String>, name: &str) -> Result<&'a str, Error> {
    env.get(name).map(String::as_str).filter(|v| !v.is_empty()).ok_or_else(|| Error::other(format!("{name} is not set")))
}

fn setup_token_sha256(env: &BTreeMap<String, String>) -> Result<Option<String>, Error> {
    let token = trim(env.get("MADOS_SETUP_TOKEN"));
    if token.is_empty() {
        return Ok(None);
    }
    if token.encode_utf16().count() < 32 {
        return Err(Error::other("MADOS_SETUP_TOKEN must be at least 32 characters (make one with openssl rand -hex 32)"));
    }
    Ok(Some(Sha256::digest(token.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()))
}

fn umami_from(env: &BTreeMap<String, String>) -> Result<Option<Umami>, Error> {
    let host = trim(env.get("MADOS_UMAMI_HOST")).to_lowercase();
    let website_id = trim(env.get("MADOS_UMAMI_WEBSITE_ID")).to_lowercase();
    if host.is_empty() && website_id.is_empty() {
        return Ok(None);
    }
    if !UMAMI_HOST.is_match(&host) {
        return Err(Error::other("MADOS_UMAMI_HOST is a host name, such as stats.example.com, set with MADOS_UMAMI_WEBSITE_ID"));
    }
    if !WEBSITE_ID.is_match(&website_id) {
        return Err(Error::other("MADOS_UMAMI_WEBSITE_ID is the website's id as Umami shows it, set with MADOS_UMAMI_HOST"));
    }
    Ok(Some(Umami { origin: format!("https://{host}"), website_id }))
}

fn relay_from(env: &BTreeMap<String, String>) -> Result<Option<Relay>, Error> {
    let url = env.get("MADOS_RELAY_URL").filter(|v| !v.is_empty());
    let key = env.get("MADOS_RELAY_KEY").filter(|v| !v.is_empty());
    if url.is_none() && key.is_none() {
        return Ok(None);
    }
    let refused = || Error::other("MADOS_RELAY_URL and MADOS_RELAY_KEY (\"<key id>.<secret>\") are set together or not at all");
    let (Some(url), Some(key)) = (url, key) else { return Err(refused()) };
    let units: Vec<u16> = key.encode_utf16().collect();
    let dot = units.iter().position(|u| *u == u16::from(b'.'));
    match dot {
        Some(dot) if dot >= 1 && dot != units.len() - 1 => Ok(Some(Relay {
            url: url.clone(),
            key: RelayKey { id: String::from_utf16_lossy(&units[..dot]), secret: String::from_utf16_lossy(&units[dot + 1..]) },
        })),
        _ => Err(refused()),
    }
}

fn encode(text: &str) -> String {
    form_urlencoded::byte_serialize(text.as_bytes()).collect::<String>().replace('+', "%20").replace("%21", "!").replace("%27", "'").replace("%28", "(").replace("%29", ")").replace("%2A", "*").replace("%7E", "~")
}

pub fn role_url(env: &BTreeMap<String, String>, role: &str, password: &str, name: &str) -> String {
    let auth = format!("{}:{}", encode(role), encode(password));
    if let Some(socket) = env.get("MADOS_DB_SOCKET").filter(|s| !s.is_empty()) {
        return format!("postgres://{auth}@localhost:5432/{}?host={}", encode(name), encode(socket));
    }
    let host = env.get("MADOS_DB_HOST").map_or("127.0.0.1", String::as_str);
    let port = env.get("MADOS_DB_PORT").map_or("5432", String::as_str);
    format!("postgres://{auth}@{host}:{port}/{}", encode(name))
}

fn js_number(text: &str) -> f64 {
    let trimmed = crate::log::js_trim(text);
    if trimmed.is_empty() {
        return 0.0;
    }
    let lower = trimmed.to_ascii_lowercase();
    let radix = |prefix: &str, radix: u32| lower.strip_prefix(prefix).map(|digits| if digits.is_empty() { f64::NAN } else { u64::from_str_radix(digits, radix).map_or(f64::NAN, |n| n as f64) });
    if let Some(n) = radix("0x", 16).or_else(|| radix("0o", 8)).or_else(|| radix("0b", 2)) {
        return n;
    }
    match trimmed {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    if trimmed.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-')) && !lower.contains("inf") {
        trimmed.parse::<f64>().unwrap_or(f64::NAN)
    } else {
        f64::NAN
    }
}

pub fn read_config(env: Arc<BTreeMap<String, String>>, role: Role) -> Result<Config, Error> {
    let site_key = env.get("MADOS_TURNSTILE_SITE_KEY").map(|v| crate::log::js_trim(v).to_owned());
    let secret_key = env.get("MADOS_TURNSTILE_SECRET_KEY").map(|v| crate::log::js_trim(v).to_owned());
    let set = |v: &Option<String>| v.as_deref().is_some_and(|v| !v.is_empty());
    if set(&site_key) != set(&secret_key) {
        return Err(Error::other("Set MADOS_TURNSTILE_SITE_KEY and MADOS_TURNSTILE_SECRET_KEY together."));
    }
    let production = env.get("NODE_ENV").is_some_and(|v| v == "production");
    let name = env.get("MADOS_DB_NAME").cloned().unwrap_or_else(|| "mados".into());
    let app = match env.get("DATABASE_APP_URL") {
        Some(url) => url.clone(),
        None => role_url(&env, APP_ROLE, required(&env, "MADOS_DB_APP_PASSWORD")?, &name),
    };
    let migrator = match env.get("DATABASE_MIGRATOR_URL") {
        Some(url) => url.clone(),
        None => role_url(&env, MIGRATOR_ROLE, required(&env, "MADOS_DB_MIGRATOR_PASSWORD")?, &name),
    };
    let admin = match env.get("DATABASE_URL") {
        Some(url) => Some(url.clone()),
        None => env
            .get("MADOS_DB_ADMIN_PASSWORD")
            .filter(|p| !p.is_empty())
            .map(|password| role_url(&env, env.get("MADOS_DB_ADMIN_USER").map_or("mados_admin", String::as_str), password, "postgres")),
    };

    let seed_text = env.get("MADOS_KEY_SEED").filter(|s| !s.is_empty());
    if production && seed_text.is_none() {
        return Err(Error::other("MADOS_KEY_SEED is not set: every signed link would change with each restart"));
    }
    let seed = match seed_text {
        Some(text) => madops_base_identity::crypto::node_base64(text),
        None => b"mados development key seed: never for production".to_vec(),
    };
    if seed_text.is_some() && seed.len() < 32 {
        return Err(Error::other("MADOS_KEY_SEED must be at least 32 bytes, base64"));
    }

    let concurrency = env.get("MADOS_WORKFLOW_CODE_CONCURRENCY").map_or(4.0, |v| js_number(v));
    if !(concurrency.fract() == 0.0 && concurrency.abs() <= 9_007_199_254_740_991.0) || concurrency < 1.0 {
        return Err(Error::other("MADOS_WORKFLOW_CODE_CONCURRENCY must be a positive integer"));
    }

    check_client_hosts(&env, production)?;
    let file_origin = env.get("MADOS_FILE_ORIGIN").cloned().unwrap_or_else(|| "http://localhost:8080".into());
    let vertex = env.get("VERTEX_PROJECT").filter(|p| !p.is_empty()).map(|project| Vertex {
        project: project.clone(),
        regions: list(Some(env.get("VERTEX_REGIONS").filter(|r| !r.is_empty()).map_or("global", String::as_str))),
    });
    let zitadel = env.get("ZITADEL_URL").filter(|u| !u.is_empty()).map(|url| Zitadel {
        url: url.clone(),
        system_key: env.get("ZITADEL_SYSTEM_API_KEY").filter(|v| !v.is_empty()).cloned(),
        audience: env.get("ZITADEL_AUDIENCE").filter(|v| !v.is_empty()).cloned(),
    });
    let nonempty_trimmed = |name: &str| env.get(name).map(|v| crate::log::js_trim(v).to_owned()).filter(|v| !v.is_empty());
    Ok(Config {
        role,
        workflow_code_concurrency: concurrency as i64,
        port: env.get("PORT").map_or(8080.0, |p| js_number(p)),
        environment: env.get("MADOS_ENVIRONMENT").cloned().unwrap_or_else(|| "local".into()),
        database: DatabaseUrls { app, migrator, admin, name },
        seed: Arc::new(seed),
        app_hosts: list(env.get("MADOS_APP_HOSTS").map(String::as_str)),
        app_moved_from: list(env.get("MADOS_APP_MOVED_FROM").map(String::as_str)).into_iter().map(|h| h.to_lowercase()).collect(),
        mcp_host: mcp_host(&env)?,
        mcp_moved_from: list(env.get("MADOS_MCP_MOVED_FROM").map(String::as_str)).into_iter().map(|h| h.to_lowercase()).collect(),
        well_known: well_known(&env)?,
        hook_base: env.get("MADOS_HOOK_BASE").cloned().unwrap_or_else(|| file_origin.clone()),
        preview_origin: env.get("MADOS_PREVIEW_ORIGIN").cloned(),
        pay_origin: env.get("MADOS_PAY_ORIGIN").cloned(),
        link_origin: env.get("MADOS_LINK_ORIGIN").cloned().unwrap_or_else(|| file_origin.clone()),
        web_root: env.get("MADOS_WEB_ROOT").cloned(),
        vertex,
        relay: relay_from(&env)?,
        relay_connect_url: nonempty_trimmed("MADOS_RELAY_CONNECT_URL"),
        zitadel,
        edge: env.get("MADOS_EDGE").is_some_and(|v| v == "on"),
        trusted_proxies: trusted_proxies(&env)?,
        neutral_domain: neutral_domain(&env, production)?,
        turnstile: match (site_key, secret_key) {
            (Some(site_key), Some(secret_key)) if !site_key.is_empty() && !secret_key.is_empty() => Some(Turnstile { site_key, secret_key }),
            _ => None,
        },
        signup_hosts: list(env.get("MADOS_SIGNUP_HOSTS").map(String::as_str)).into_iter().map(|h| h.to_lowercase()).collect(),
        parked_modules: list(env.get("MADOS_PARKED_MODULES").map(String::as_str)).into_iter().map(|m| m.to_lowercase()).collect(),
        umami: umami_from(&env)?,
        setup_token_sha256: setup_token_sha256(&env)?,
        billing_off: env.get("MADOS_BILLING").map_or("off", String::as_str) == "off",
        self_hosted: env.get("MADOS_ENVIRONMENT").is_some_and(|v| v == "selfhost"),
        file_origin,
        env,
    })
}
