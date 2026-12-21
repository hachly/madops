// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::error::ToolError;
use madops_base::record::invalid;
use madops_base::shared::js;
use madops_base::shared::phone::{DEFAULT_PHONE_COUNTRY, example_phone, normalise_phone};
use regex::Regex;
use serde_json::{Map, Value, json};

static SCHEME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9+.-]*://").expect("scheme"));
static USER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[^@/]*@").expect("user"));
static PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[/?#]").expect("path"));
static PORT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r":[0-9]+$").expect("port"));
static DOMAIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)+$").expect("domain"));
static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    let s = js::SPACE_CLASS.trim_start_matches('[').trim_end_matches(']');
    Regex::new(&format!(r"^[^@{s}]+@[^@{s}.]+(\.[^@{s}.]+)+$")).expect("email")
});
static COUNTRY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z]{2}$").expect("country"));

pub fn normalise_domain(raw: &str) -> Option<String> {
    let mut text = js::to_lower(js::trim(raw));
    if text.is_empty() {
        return None;
    }
    text = SCHEME.replace(&text, "").into_owned();
    text = USER.replace(&text, "").into_owned();
    text = PATH.split(&text).next().unwrap_or("").to_owned();
    text = PORT.replace(&text, "").into_owned();
    if let Some(stripped) = text.strip_suffix('.') {
        text = stripped.to_owned();
    }
    if let Some(stripped) = text.strip_prefix("www.") {
        text = stripped.to_owned();
    }
    (DOMAIN.is_match(&text) && js::len16(&text) <= 253).then_some(text)
}

const WEBMAIL_PROVIDERS: &[(&str, &[&str])] = &[
    ("yahoo", &["com", "co.uk", "co.in", "co.jp", "co.id", "co.nz", "co.za", "com.au", "com.br", "com.ar", "com.mx", "com.sg", "com.ph", "com.tw", "com.hk", "com.vn", "ca", "fr", "de", "es", "it", "ie", "in", "gr", "se", "no", "dk", "fi", "nl", "be", "at", "ch", "pl", "ro", "cz"]),
    ("hotmail", &["com", "co.uk", "co.jp", "co.th", "co.za", "com.au", "com.br", "com.ar", "com.mx", "com.tr", "ca", "fr", "de", "es", "it", "nl", "be", "se", "no", "dk", "fi", "gr", "ch", "at", "cl", "ie", "my", "sg", "ph"]),
    ("outlook", &["com", "co.uk", "co.id", "co.th", "com.au", "com.br", "com.ar", "com.tr", "com.vn", "fr", "de", "es", "it", "nl", "be", "jp", "kr", "ie", "in", "sa", "sg", "ph", "my", "pt", "cl", "cz", "dk", "at", "hu", "lv", "sk"]),
    ("live", &["com", "co.uk", "co.za", "com.au", "com.ar", "com.mx", "com.pt", "ca", "fr", "de", "it", "nl", "be", "se", "no", "dk", "fi", "ie", "in", "jp", "cl", "at", "ch", "ru"]),
    ("msn", &["com"]),
    ("windowslive", &["com"]),
    ("gmx", &["com", "net", "de", "at", "ch", "fr", "co.uk", "es", "us"]),
    ("yandex", &["com", "ru", "ua", "by", "kz", "com.tr"]),
    ("aol", &["com", "co.uk", "fr", "de", "it", "nl"]),
    ("rocketmail", &["com"]),
    ("ymail", &["com"]),
];

const WEBMAIL_OTHERS: &[&str] = &[
    "gmail.com", "googlemail.com", "icloud.com", "me.com", "mac.com", "proton.me", "protonmail.com", "protonmail.ch", "pm.me", "tutanota.com", "tutanota.de", "tuta.io",
    "fastmail.com", "fastmail.fm", "hey.com", "zoho.com", "zohomail.com", "mail.com", "email.com", "usa.com", "inbox.com", "hushmail.com", "aim.com", "verizon.net", "att.net",
    "sbcglobal.net", "comcast.net", "bellsouth.net", "cox.net", "charter.net", "earthlink.net", "juno.com", "web.de", "t-online.de", "freenet.de", "arcor.de", "posteo.de",
    "mailbox.org", "orange.fr", "wanadoo.fr", "free.fr", "laposte.net", "sfr.fr", "neuf.fr", "libero.it", "virgilio.it", "tiscali.it", "alice.it", "tim.it", "btinternet.com",
    "virginmedia.com", "sky.com", "talktalk.net", "ntlworld.com", "blueyonder.co.uk", "mail.ru", "inbox.ru", "list.ru", "bk.ru", "rambler.ru", "ya.ru", "ukr.net", "qq.com",
    "163.com", "126.com", "yeah.net", "sina.com", "sohu.com", "aliyun.com", "naver.com", "daum.net", "hanmail.net", "nate.com", "rediffmail.com", "seznam.cz", "centrum.cz",
    "wp.pl", "o2.pl", "onet.pl", "interia.pl", "bol.com.br", "uol.com.br", "terra.com.br", "shaw.ca", "rogers.com", "sympatico.ca", "bigpond.com", "optusnet.com.au",
    "xtra.co.nz", "gmx.ch", "bluewin.ch", "telenet.be", "skynet.be", "ziggo.nl", "kpnmail.nl", "planet.nl", "home.nl",
];

pub static WEBMAIL: LazyLock<Vec<String>> = LazyLock::new(|| {
    let mut out: Vec<String> = WEBMAIL_PROVIDERS.iter().flat_map(|(name, tlds)| tlds.iter().map(move |tld| format!("{name}.{tld}"))).collect();
    out.extend(WEBMAIL_OTHERS.iter().map(|d| (*d).to_owned()));
    out
});

pub fn is_webmail(domain: &str) -> bool {
    WEBMAIL.iter().any(|d| d == domain)
}

pub fn business_domain(email: Option<&str>) -> Option<String> {
    let email = email?;
    let at = email.rfind('@')?;
    if at < 1 {
        return None;
    }
    let domain = normalise_domain(&email[at + 1..])?;
    (!is_webmail(&domain)).then_some(domain)
}

pub fn checked_domain(raw: &str, path: &str) -> Result<String, ToolError> {
    normalise_domain(raw).ok_or_else(|| invalid(path, format!("\"{raw}\" is not a website or domain, such as northwind.example.")))
}

pub fn checked_phone(raw: &str, path: &str, country: Option<&str>) -> Result<String, ToolError> {
    let country = country.unwrap_or(DEFAULT_PHONE_COUNTRY);
    normalise_phone(raw, Some(country)).ok_or_else(|| invalid(path, format!("\"{raw}\" is not a phone number; give it with its country code, such as {}.", example_phone(Some(country)))))
}

pub fn checked_email(raw: &str, path: &str) -> Result<String, ToolError> {
    let value = js::to_lower(js::trim(raw));
    if js::len16(&value) > 320 || !EMAIL.is_match(&value) {
        return Err(invalid(path, format!("\"{raw}\" is not an email address.")));
    }
    Ok(value)
}

pub fn text(value: Option<&str>) -> Option<String> {
    let t = js::trim(value?);
    (!t.is_empty()).then(|| t.to_owned())
}

pub fn text_of(value: Option<&Value>) -> Option<String> {
    text(value.and_then(Value::as_str))
}

fn given_text(given: &Map<String, Value>, key: &str) -> Option<Option<String>> {
    match given.get(key) {
        None => None,
        Some(value) => Some(text_of(Some(value))),
    }
}

fn shown(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) => "null".to_owned(),
        Some(other) => other.to_string(),
    }
}

pub fn checked_address(given: &Map<String, Value>, stored: Option<&Value>, path: &str) -> Result<Value, ToolError> {
    let stored_text = |key: &str| stored.and_then(|s| s.get(key)).and_then(Value::as_str).map(str::to_owned);
    let country = match given.get("country") {
        None => stored_text("country"),
        Some(value) => text_of(Some(value)).map(|c| c.to_uppercase()),
    };
    if let Some(country) = &country
        && !COUNTRY.is_match(country)
    {
        return Err(invalid(format!("{path}.country"), format!("\"{}\" is not a two-letter country code, such as FR.", shown(given.get("country")))));
    }
    let lines: Vec<Value> = match given.get("lines") {
        None => stored.and_then(|s| s.get("lines")).and_then(Value::as_array).cloned().unwrap_or_default(),
        Some(lines) => lines.as_array().map_or_else(Vec::new, |l| {
            l.iter().filter_map(Value::as_str).map(js::trim).filter(|l| !l.is_empty()).map(|l| Value::String(l.to_owned())).collect()
        }),
    };
    let region = given_text(given, "region").unwrap_or_else(|| stored_text("region"));
    let postal_code = given_text(given, "postalCode").unwrap_or_else(|| stored_text("postalCode"));
    if lines.len() > 5 {
        return Err(invalid(format!("{path}.lines"), "An address has at most 5 lines."));
    }
    if lines.is_empty() && region.is_none() && postal_code.is_none() && country.is_none() {
        return Ok(Value::Null);
    }
    Ok(json!({ "lines": lines, "region": region, "postalCode": postal_code, "country": country }))
}
