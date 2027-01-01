// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex, PoisonError};

use regex::Regex;
use serde::Deserialize;
use serde_json::json;

use crate::log::{Severity, log};
use crate::{Answer, Incoming, Reply};

pub const PATH: &str = "/page-crashes";
pub const MAX_BYTES: usize = 8 * 1024;
const PER_ADDRESS: u32 = 5;
const PER_MINUTE: u32 = 30;

#[derive(Deserialize)]
struct Crash {
    name: String,
    message: String,
    stack: Vec<String>,
    page: String,
    version: String,
    panel: bool,
}

static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z][A-Za-z]{0,40}Error$").expect("error names"));
static FRAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\w.-]{1,80}\.js:\d{1,7}:\d{1,7}$").expect("stack frames"));
static PAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/[\w/:.-]{0,120}$").expect("page shapes"));
static VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\w.-]{1,64}$").expect("versions"));
static REACT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^Minified React error #\d{1,4}\b").expect("React's numbered errors"));

static QUOTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?s)(^|[\s(\[{:,=])["'`].*["'`]"#).expect("quoted values"));

static WORDS: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    "a aborted access after an and are argument array as assign assignment at attempting be because been before between bigint but call can can't cannot \
     character child circular class code column components constant construct constructor conversions convert converted converting count currency data date \
     defined delete destructure did digits during element empty end evaluating exceeded execute expected explicit extensible failed fetch fewer find for \
     found function got has here hook hooks incorrect information initial initialization input insecure inserted integer invalid invoked is it iterable \
     json keys language length line load locale many match maximum missing mix more much must networkerror new no node non-whitespace not null number \
     object objects of on only operation option options or other out pattern position previous primitive properties property provided provider quota range \
     re-renders react read reading recursion reduce removed render rendered required resource set setting size specified stack string structure tag than \
     the this time to token too type types undefined unexpected url use used valid value variable was when which with within without zone"
        .split_whitespace()
        .collect()
});

fn message_of(message: &str) -> String {
    if let Some(react) = REACT.find(message) {
        return react.as_str().to_owned();
    }
    let bare = QUOTED.replace_all(message, "$1…");
    let mut out: Vec<&str> = Vec::new();
    for word in bare.split_whitespace().take(40) {
        let word = word.trim_matches(|c: char| !c.is_ascii_alphabetic());
        let kept = if WORDS.contains(word.to_ascii_lowercase().as_str()) { word } else { "…" };
        if kept != "…" || out.last() != Some(&"…") {
            out.push(kept);
        }
    }
    out.join(" ")
}

#[derive(Default)]
pub struct Crashes(Mutex<(i64, HashMap<String, u32>)>);

impl Crashes {
    fn has_room(&self, now: i64, address: &str) -> bool {
        let mut seen = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if seen.0 != now / 60_000 {
            *seen = (now / 60_000, HashMap::new());
        }
        if seen.1.values().sum::<u32>() >= PER_MINUTE {
            return false;
        }
        let told = seen.1.entry(address.to_owned()).or_default();
        if *told >= PER_ADDRESS {
            return false;
        }
        *told += 1;
        true
    }

    pub fn answer(&self, request: &Incoming, now: i64, address: &str) -> Answer {
        let Some(crash) = request.body.as_ref().and_then(|b| serde_json::from_slice::<Crash>(b).ok()) else { return Reply::default().empty(400) };
        if !self.has_room(now, address) {
            return Reply::default().empty(429);
        }
        let name = if NAME.is_match(&crash.name) { &crash.name } else { "Error" };
        let page = if PAGE.is_match(&crash.page) { &crash.page } else { "?" };
        let version = if VERSION.is_match(&crash.version) { &crash.version } else { "?" };
        let stack: Vec<&String> = crash.stack.iter().filter(|f| FRAME.is_match(f)).take(8).collect();
        log(
            Severity::Error,
            &format!("{} crashed on {page}: {name}", if crash.panel { "A panel" } else { "The page" }),
            json!({ "error": message_of(&crash.message), "stack": stack, "page": page, "web": version, "panel": crash.panel }),
        );
        Reply::default().empty(204)
    }
}
