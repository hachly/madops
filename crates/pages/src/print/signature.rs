// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::z::JsRegex;
use serde_json::{Value, json};

use super::{GREY, Job, MUTED, RenderError, date, day, list, rule, text, trim};
use crate::fonts::{signature_runs, standard_runs};

pub(super) static IMAGE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::with_flags(r"^data:image\/(png|jpe?g);base64,", "i"));

pub(super) fn date_of(at: &Value) -> Option<String> {
    date(at.as_str()?).map(|at| day(&at, false))
}

fn typed_mark(typed: &str, small: bool) -> Value {
    let mut runs = signature_runs(typed);
    let mut ems = 0.0_f64;
    for run in &mut runs {
        let hand = text(&run["font"]).starts_with("Hand");
        ems += text(&run["text"]).chars().count() as f64 * if hand { 0.46 } else { 0.6 };
        if run["font"].is_null() {
            run["font"] = json!("Times");
            run["italics"] = json!(true);
        }
    }
    let room = if small { 90.0 } else { 212.0 };
    let size = (room / ems.max(0.5)).floor().clamp(11.0, if small { 20.0 } else { 28.0 });
    json!({"text":runs,"color":"#1e3a8a","fontSize":size,"lineHeight":1})
}

impl Job<'_> {
    fn signed_name(&self, role: &str) -> (&str, &str) {
        for recipient in list(&self.data["certificate"]["recipients"]) {
            if recipient["as"].as_str() != Some(role) {
                continue;
            }
            if let Some(business) = recipient["business"].as_str() {
                return (trim(text(&recipient["person"])), trim(business));
            }
            let name = trim(text(&recipient["name"]));
            if !name.is_empty() {
                return (name, "");
            }
        }
        ("", "")
    }

    pub(super) fn signature(&self, small: bool, signed: &Value, role: &str, label: &str) -> Result<Value, RenderError> {
        let (width, height) = if small { (96, 36) } else { (220, 48) };
        let typed = trim(text(&signed["text"]));
        let label = trim(label);
        let image = signed["image"].as_str();
        let mark = if let Some(src) = image.filter(|src| IMAGE.test(src)) {
            self.reserve(src.len())?;
            Some(json!({"image":src,"fit":[width,height-4]}))
        } else if !typed.is_empty() {
            Some(typed_mark(typed, small))
        } else {
            None
        };
        let (name, business) = self.signed_name(role);
        let role = if role.is_empty() { "Signer" } else { role };
        let mut under = Vec::new();
        if mark.is_some() {
            let shown = if image.is_none() && !typed.is_empty() { typed } else { name };
            if !small && !shown.is_empty() {
                under.push(json!({"text":standard_runs(shown),"fontSize":8.5,"color":MUTED}));
            }
            let mut what = if label.is_empty() { role.to_owned() } else { format!("{label} · {role}") };
            if let Some(day) = date_of(&signed["at"]) {
                what.push_str(&format!(" · Signed {day}"));
            }
            under.push(json!({"text":what,"fontSize":7.5,"color":GREY}));
            if !small && !business.is_empty() {
                let line = if name.is_empty() { format!("Signed for {business}") } else { format!("Signed for {business} by {name}") };
                under.push(json!({"text":standard_runs(&line),"fontSize":7.5,"color":GREY}));
            }
        } else {
            let what = if !label.is_empty() {
                label
            } else if small {
                "Initials"
            } else {
                "Signature"
            };
            under.push(json!({"text":format!("{what} · {role}"),"fontSize":7.5,"color":GREY}));
        }
        Ok(json!({
            "unbreakable":true,
            "stack":[
                {
                    "table":{"widths":[width],"heights":[height],"body":[[{"stack":[mark.unwrap_or_else(||json!({"text":" "}))],"verticalAlignment":"bottom"}]]},
                    "layout":{"hLineWidth":[0,0.75],"vLineWidth":0,"hLineColor":MUTED,"paddingLeft":0,"paddingRight":0,"paddingTop":0,"paddingBottom":5},
                },
                {"stack":under,"margin":[0,3,0,0],"lineHeight":1.2}
            ],
            "margin":[0,4,0,10]
        }))
    }

    pub(super) fn sign_line(&self, kind: &str, role: &str) -> Result<Value, RenderError> {
        let signed = &self.data["signatures"][role];
        if kind != "signed-date" {
            return self.signature(kind == "initials", signed, role, "");
        }
        let date = date_of(&signed["at"]);
        let label = if role.is_empty() { "Date signed".to_owned() } else { format!("Date signed · {role}") };
        Ok(json!({
            "unbreakable":true,
            "stack":[
                {"text":date.as_deref().unwrap_or(" "),"fontSize":11,"margin":[0,if date.is_none(){18}else{8},0,2]},
                rule(140.0,0.75,MUTED),
                {"text":label,"fontSize":7.5,"color":GREY,"margin":[0,3,0,0]},
            ],
            "margin":[0,4,0,10]
        }))
    }
}
