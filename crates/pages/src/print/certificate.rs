// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::shared::js::{self, is_space, len16};
use regex::Regex;
use serde_json::{Value, json};

use super::billing::row_rules;
use super::{GREY, LINE, date, day, list, rule, text, trim};
use crate::fonts::standard_runs;

const DARK: &str = "#111827";
const LIGHT: &str = "#f9fafb";

fn stamp(at: &str) -> (String, String) {
    match date(at) {
        Some(utc) => (day(&utc, true), format!("{:02}:{:02}:{:02} UTC", utc.hour, utc.minute, utc.second)),
        None => (at.to_owned(), String::new()),
    }
}

fn time(at: &Value) -> String {
    let (day, time) = stamp(text(at));
    format!("{day}, {time}")
}

fn action(name: &str) -> &str {
    match name {
        "created" => "Created",
        "sent" => "Sent",
        "viewed" => "Viewed",
        "signed" => "Signed",
        "approved" => "Approved",
        "declined" => "Declined",
        "withdrawn" => "Withdrawn",
        "paid" => "Paid",
        "payment-declined" => "Card declined",
        "completed" => "Completed",
        "countersigned" => "Countersigned",
        "reminded" => "Reminded",
        "link" => "Links shared",
        other => other,
    }
}

fn browser_of(agent: &str) -> Option<String> {
    static BROWSERS: LazyLock<[(&str, Regex); 6]> = LazyLock::new(|| {
        [
            ("Edge", r"Edg(?:e|A|iOS)?/([0-9]+)"),
            ("Opera", r"OPR/([0-9]+)"),
            ("Samsung Internet", r"SamsungBrowser/([0-9]+)"),
            ("Firefox", r"(?:Firefox|FxiOS)/([0-9]+)"),
            ("Chrome", r"(?:CriOS|Chrome)/([0-9]+)"),
            ("Safari", r"Version/([0-9]+)[0-9.]* (?:Mobile/\S+ )?Safari/"),
        ]
        .map(|(name, re)| (name, Regex::new(&re.replace(r"\S", js::NOT_SPACE_CLASS)).unwrap()))
    });
    static IOS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"OS ([0-9]+(?:_[0-9]+)?)").unwrap());
    static ANDROID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Android ([0-9]+(?:\.[0-9]+)?)").unwrap());
    let browser = BROWSERS.iter().find_map(|(name, re)| re.captures(agent).map(|v| format!("{name} {}", &v[1])));
    let version = |name: &str, re: &Regex| re.captures(agent).map_or_else(|| name.to_owned(), |v| format!("{name} {}", v[1].replace('_', ".")));
    let system = if agent.contains("iPhone") || agent.contains("iPad") || agent.contains("iPod") {
        version("iOS", &IOS)
    } else if agent.contains("Android") {
        version("Android", &ANDROID)
    } else if agent.contains("CrOS") {
        "ChromeOS".to_owned()
    } else if agent.contains("Mac OS X") || agent.contains("Macintosh") {
        "macOS".to_owned()
    } else if agent.contains("Windows") {
        "Windows".to_owned()
    } else if agent.contains("Linux") {
        "Linux".to_owned()
    } else {
        return browser;
    };
    Some(format!("{} on {system}", browser.as_deref().unwrap_or("A browser")))
}

fn device_words(device: &str) -> String {
    static HASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"(?:^|;{}*)(?i-u:address ([0-9a-f]{{6,64}}))$", js::SPACE_CLASS)).unwrap());
    let mut rest = trim(device);
    let hash = HASH.captures(rest);
    if let Some(found) = hash.as_ref().and_then(|m| m.get(0)) {
        rest = trim(&rest[..found.start()]);
    }
    let mut place = "";
    if let Some((first, last)) = rest.rsplit_once("; ")
        && !first.is_empty()
        && !last.contains(['(', ')', '/'])
    {
        place = trim(last);
        rest = trim(first);
    }
    let mut parts = Vec::new();
    if !rest.is_empty() {
        parts.push(browser_of(rest).unwrap_or_else(|| if len16(rest) > 80 { format!("{}…", js::slice(rest, 0, Some(79))) } else { rest.to_owned() }));
    }
    if !place.is_empty() {
        parts.push(place.to_owned());
    }
    if let Some(m) = hash {
        parts.push(format!("address hash {}", &m[1]));
    }
    parts.join(" · ")
}

fn cell(value: &str, room: f64, size: f64) -> Vec<Value> {
    let mut parts = standard_runs(value);
    if value.split(is_space).any(|w| w.chars().count() as f64 * size * 0.5 > room) {
        for part in &mut parts {
            part["wordBreak"] = json!("break-all");
        }
    }
    parts
}

fn fitted(value: &str, room: f64) -> String {
    let per_line = ((room / 4.5).floor() as usize).max(8);
    let length = len16(value);
    if length <= per_line {
        return value.to_owned();
    }
    let group = if length.is_multiple_of(2) && length / 2 <= per_line { length / 2 } else { 16.min(per_line) };
    let parts: Vec<_> = value.split(['\n', '\r', '\u{2028}', '\u{2029}']).flat_map(|part| js::units(part).chunks(group).map(js::from_units).collect::<Vec<_>>()).collect();
    if parts.is_empty() { value.to_owned() } else { parts.join(" ") }
}

fn or_dash(value: &Value) -> &str {
    match text(value) {
        "" => "-",
        v => v,
    }
}

fn summary(cert: &Value, room: f64) -> Value {
    let row = |key: &str, value: Value| json!([{"text":key,"color":GREY},value]);
    let body = [
        row("Document", json!({"text":cell(or_dash(&cert["title"]),room,9.0),"bold":true})),
        row("Document ID", json!({"text":fitted(text(&cert["documentId"]),room),"font":"Courier","fontSize":7.5})),
        row("Completed", json!({"text":time(&cert["completedAt"])})),
        row("Recipients", json!({"text":list(&cert["recipients"]).len().to_string()})),
        row("SHA-256 of the document shown and signed", json!({"text":fitted(text(&cert["shownSha256"]),room),"font":"Courier","fontSize":7.5,"margin":[0,1,0,0]})),
    ];
    json!({
        "table":{"widths":[120,room],"body":body},
        "layout":{
            "fillColor":LIGHT,"hLineWidth":[0.5,0,0,0,0,0.5],"vLineWidth":[0.5,0,0.5],"hLineColor":LINE,
            "vLineColor":LINE,"paddingLeft":10,"paddingRight":10,"paddingTop":[8,3,3,3,3],"paddingBottom":[3,3,3,3,8]
        },
        "fontSize":9,"margin":[0,0,0,16]
    })
}

fn recipients(cert: &Value, room: f64) -> Value {
    let events = list(&cert["events"]);
    let mut used = vec![false; events.len()];
    let head = |title: &str| json!({"text":title,"bold":true,"fontSize":7.5,"color":GREY,"fillColor":LIGHT});
    let mut body = vec![json!([head("Recipient"), head("Signs as"), head("Part"), head("Done")])];
    for recipient in list(&cert["recipients"]) {
        let role = text(&recipient["role"]);
        let (label, actions): (&str, &[&str]) = match role {
            "viewer" => ("Viewer", &["viewed"]),
            "approver" => ("Approver", &["approved", "declined"]),
            _ => (if role == "signer" { "Signer" } else { role }, &["signed", "countersigned", "declined"]),
        };
        let event = events.iter().enumerate().find(|(i, e)| !used[*i] && e["who"] == recipient["name"] && actions.contains(&text(&e["action"])));
        let done = if let Some((index, event)) = event {
            used[index] = true;
            json!({"stack":[
                {"text":action(text(&event["action"])),"color":DARK},
                {"text":time(&event["at"]),"color":GREY,"fontSize":7.5,"margin":[0,1.5,0,0]},
            ]})
        } else {
            json!({"text":"-","color":GREY})
        };
        let mut email = or_dash(&recipient["email"]).to_owned();
        if len16(&email) > 44
            && let Some(at) = email.find('@').filter(|i| *i > 0)
        {
            email.insert(at, ' ');
        }
        body.push(json!([
            {"stack":[
                {"text":cell(or_dash(&recipient["name"]),room,8.5),"color":DARK},
                {"text":cell(&email,room,7.5),"color":GREY,"fontSize":7.5,"margin":[0,1.5,0,0]}
            ]},
            {"text":cell(recipient["as"].as_str().unwrap_or("-"),50.0,8.5)},
            {"text":label},
            done
        ]));
    }
    let mut result = json!({
        "table":{"headerRows":1,"dontBreakRows":true,"widths":["*",60,48,112]},
        "layout":{"hLineWidth":row_rules(body.len()),"vLineWidth":0,"hLineColor":LINE,"paddingLeft":5,"paddingRight":5,"paddingTop":4,"paddingBottom":4},
        "fontSize":8.5,"margin":[0,0,0,16],
    });
    result["table"]["body"] = Value::Array(body);
    result
}

fn history(cert: &Value, room: f64) -> Value {
    let events = list(&cert["events"]);
    if events.is_empty() {
        return json!({"text":"No signing events recorded.","fontSize":8.5,"color":GREY});
    }
    let mut rows = Vec::new();
    for (index, event) in events.iter().enumerate() {
        let (day, time) = stamp(text(&event["at"]));
        let mut detail = Vec::new();
        let device = device_words(text(&event["device"]));
        if !device.is_empty() {
            detail.push(device);
        }
        let address = text(&event["address"]);
        if !address.is_empty() {
            detail.push(format!("IP address {address}"));
        }
        let mut words = vec![json!({"text":action(text(&event["action"])),"bold":true,"color":DARK}), json!({"text":"   "})];
        for mut run in cell(or_dash(&event["who"]), room, 8.5) {
            run["color"] = json!(DARK);
            words.push(run);
        }
        let mut lines = vec![json!({"text":words})];
        if !detail.is_empty() {
            lines.push(json!({"text":cell(&detail.join(" · "),room,7.5),"color":GREY,"fontSize":7.5,"margin":[0,2,0,0]}));
        }
        rows.push(json!([
            {"stack":[{"text":day,"color":DARK},{"text":time,"color":GREY,"fontSize":7.5,"margin":[0,1.5,0,0]}]},
            {"canvas":[{"type":"ellipse","x":3,"y":5,"r1":2.5,"r2":2.5,"color":if index+1==events.len(){"#16a34a"}else{"#9ca3af"}}]},
            {"stack":lines},
        ]));
    }
    let mut rules = row_rules(rows.len());
    rules[rows.len()] = 0.0;
    let mut part = json!({
        "table":{"dontBreakRows":true,"widths":[76,12,"*"]},
        "layout":{"hLineWidth":rules,"vLineWidth":0,"hLineColor":"#f3f4f6","paddingLeft":0,"paddingRight":0,"paddingTop":4,"paddingBottom":4},
        "fontSize":8.5,
    });
    part["table"]["body"] = Value::Array(rows);
    part
}

pub(super) fn page(cert: &Value, width: f64) -> Vec<Value> {
    let mut divider = rule(width, 0.5, LINE);
    divider["margin"] = json!([0, 14, 0, 6]);
    vec![
        json!({"text":"","pageBreak":"before"}),
        json!({"text":"Signing certificate","fontSize":18,"bold":true,"color":DARK,"margin":[0,0,0,3]}),
        json!({"text":"Who was asked to sign this document, what each of them did, when, and from where. Times are in UTC.","fontSize":9,"color":GREY,"margin":[0,0,0,12]}),
        summary(cert, width - 120.0 - 41.0),
        json!({"text":"Recipients","fontSize":12,"bold":true,"color":DARK,"margin":[0,0,0,6]}),
        recipients(cert, width - 220.0 - 40.0),
        json!({"text":"History","fontSize":12,"bold":true,"color":DARK,"margin":[0,0,0,6]}),
        history(cert, width - 88.0),
        divider,
        json!({"text":"Each signer agreed to sign electronically. The SHA-256 above is of the document as every recipient was shown it; the signed file, this page included, is kept with its own SHA-256 by the business that sent it.","fontSize":7.5,"color":GREY,"lineHeight":1.25}),
    ]
}
