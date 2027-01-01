// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::sync::LazyLock;

use madops_base::js::js_keys;
use madops_base::json::JsonObject;
use madops_base::seams::copying::{BindingKind::*, BindingNeed, Made, Placement, SetupCaller, SetupError, SetupKind};
use regex::Regex;
use serde_json::{Value, json};

use crate::Kind;
use crate::shape::{Fields, binding, fields, goes_live, made};

fn need(key: &str, ads: bool) -> Option<BindingNeed> {
    Some(match key {
        "channelAccountId" if ads => binding(ChannelAccount, "ad-account"),
        "channelAccountId" => binding(ChannelAccount, "sender"),
        "phoneNumberId" => binding(PhoneNumber, "sending-number"),
        "paymentAccountId" => binding(PaymentAccount, "payment-account"),
        "userId" => binding(User, "user"),
        "calendarConnectionId" => binding(CalendarConnection, "calendar-connection"),
        _ => return None,
    })
}

fn hears_ads(owner: &JsonObject) -> bool {
    owner.text("kind") == Some("lead-form.submitted")
}

fn collect(owner: &JsonObject, ads: bool, out: &mut Vec<BindingNeed>) {
    let ads = ads || hears_ads(owner);
    for key in js_keys(owner) {
        let value = &owner[key];
        if let Some(text) = value.as_str() {
            let found = if key == "kind" && text == "send" && owner.field("channel") == "sms" { need("phoneNumberId", ads) } else { need(key, ads) };
            if let Some(need) = found.filter(|n| !out.contains(n)) {
                out.push(need);
            }
        }
        collect_value(value, ads, out);
    }
}

fn collect_value(value: &Value, ads: bool, out: &mut Vec<BindingNeed>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| collect_value(item, ads, out)),
        Value::Object(map) => collect(map, ads, out),
        _ => {}
    }
}

pub fn bindings(d: &JsonObject) -> Vec<BindingNeed> {
    let mut out = vec![];
    collect(d, false, &mut out);
    let by_default = |s: &Value| matches!(s["kind"].as_str(), Some("send" | "interactive")) && s["channel"] == "sms" && s["channelAccountId"].is_null();
    if !d.items("steps").iter().any(by_default) {
        out.retain(|n| n.name != "sending-number");
    }
    out
}

pub fn sends_to(draft: &Value) -> Vec<String> {
    static ADDRESS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\s@<>,;{}]+@[^\s@<>,;{}]+\.[^\s@<>,;{}]+|^\s*\+?[\d ().-]{7,}$").expect("address pattern"));
    fn walk(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::Array(items) => items.iter().for_each(|item| walk(item, out)),
            Value::Object(step) => {
                for (key, value) in step {
                    if matches!(key.as_str(), "address" | "to" | "cc" | "bcc") {
                        let typed = value.as_array().map_or(std::slice::from_ref(value), Vec::as_slice).iter().filter_map(Value::as_str);
                        out.extend(typed.flat_map(|text| ADDRESS.find_iter(text)).map(|found| found.as_str().trim().to_owned()));
                    }
                    walk(value, out);
                }
                if step.field("kind") == "webhook" {
                    out.extend(step.text("url").map(str::to_owned));
                }
            }
            _ => {}
        }
    }
    let mut out = vec![];
    walk(draft, &mut out);
    let mut seen = BTreeSet::new();
    out.retain(|address| seen.insert(address.clone()));
    out
}

fn bind(value: &mut Value, ads: bool, at: &Placement) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(|item| bind(item, ads, at)),
        Value::Object(owner) => {
            let ads = ads || hears_ads(owner);
            let calls = matches!(owner.text("kind"), Some("call" | "voicemail-drop"));
            let listens = matches!(owner.text("kind"), Some("lead-form.submitted" | "social-comment.received" | "phone-menu.option"));
            let account = owner.get("options").filter(|_| listens).and_then(|o| o.get("channelAccountId")).cloned();
            owner.retain(|key, v| {
                let Some(need) = need(key, ads) else {
                    bind(v, ads, at);
                    return true;
                };
                let chosen = at.bound.get(&need.name);
                if let Some(chosen) = chosen {
                    *v = json!(chosen);
                }
                chosen.is_some() || key == "userId" || (calls && key == "channelAccountId")
            });
            if let Some(account) = account
                && let Some(options) = owner.get_mut("options").and_then(Value::as_object_mut)
            {
                let same = *options.entry("channelAccountId").or_insert_with(|| account.clone()) == account;
                if !same {
                    options.shift_remove("formId");
                }
            }
        }
        _ => {}
    }
}

fn lost_form(got: &Value, before: &[&[Value]], live: &[Value]) -> bool {
    let form = |t: &Value| t["options"]["formId"].is_string();
    got["draft"].items("triggers").iter().filter(|t| t["kind"] == "lead-form.submitted" && !form(t)).any(|t| {
        let same = |b: &&Value| b["id"] == t["id"] && b["kind"] == t["kind"];
        let every_form_here = live.iter().find(same).is_some_and(|l| l["options"]["channelAccountId"] == t["options"]["channelAccountId"]);
        !every_form_here && before.iter().copied().chain([live]).any(|triggers| triggers.iter().find(same).is_some_and(form))
    })
}

fn placed(draft: &JsonObject, at: &Placement) -> Value {
    let mut out = Value::Object(draft.clone());
    bind(&mut out, false, at);
    if out["settings"]["senders"].is_object() {
        out["settings"]["senders"]["channelAccountIds"] = json!({});
    }
    if let Some(number) = at.bound.get("sending-number") {
        if !out["settings"].is_object() {
            out["settings"] = json!({});
        }
        if !out["settings"]["senders"].is_object() {
            out["settings"]["senders"] = json!({});
        }
        out["settings"]["senders"]["channelAccountIds"] = json!({"sms": number});
    }
    out
}

pub async fn place(c: &SetupCaller, id: Option<&str>, name: &str, d: &JsonObject, at: &Placement) -> Result<Made, SetupError> {
    let draft = fields(d.field("draft"));
    let definition = placed(draft, at);
    let mut was_published = false;
    let mut unasked = false;
    let (mut was, mut live) = (Value::Null, Value::Null);
    let got = if let Some(id) = id {
        was = c.call_value("workflows.get", json!({"id": id}), Some(&format!("get:{id}"))).await?;
        was_published = was["status"] == "published";
        if was_published {
            live = c.call_value("workflows.versions.get", json!({"workflowId": id, "number": was["liveVersion"]}), Some(&format!("live:{id}"))).await?;
            let runs = |t: &Value| live["definition"].items("triggers").iter().any(|l| l["id"] == t["id"] && l["kind"] == t["kind"]);
            unasked = draft.items("triggers").iter().any(|t| t["options"]["channelAccountId"].is_string() && !runs(t));
        }
        let accounts_chosen = ["sender", "ad-account"].iter().any(|name| at.bound.contains_key(*name));
        c.call_value("workflows.update", json!({"id": id, "name": name, "definition": definition, "fromElsewhere": true, "accountsChosen": accounts_chosen}), Some(&format!("update:{id}"))).await?
    } else {
        let input = json!({"name": name, "type": d.text("type").unwrap_or("marketing"), "from": definition, "fromElsewhere": true});
        c.call_value("workflows.create", input, Some(&format!("create:{name}"))).await?
    };
    let id = got.text("id").unwrap_or_default();
    let to_choose: BTreeSet<_> = got.items("bindings").iter().filter(|b| b["value"].is_null()).filter_map(|b| b.text("label")).collect();
    let no_address = got.items("inboundWebhooks").iter().any(|hook| hook["url"].is_null());
    let mut warnings: Vec<_> = to_choose.iter().map(|label| format!("Choose {label} for this Sub-account before publishing.")).collect();
    if no_address {
        warnings.push("Make the webhook's address on its trigger before publishing.".to_owned());
    }
    let mut out = Made { enabled: false, warnings: (!warnings.is_empty()).then_some(warnings), ..made(id) };
    if let Some(on) = at.live {
        let lost = lost_form(&got, &[draft.items("triggers"), was["draft"].items("triggers")], live["definition"].items("triggers"));
        if lost {
            out.warnings.get_or_insert_default().push("Choose the lead form on its trigger, then publish it.".to_owned());
        }
        out.enabled = on && !no_address && !lost && bindings(draft).iter().all(|need| at.bound.contains_key(&need.name));
        if out.enabled {
            Kind::Workflow.switch_on(c, id).await?;
        }
    } else if was_published && to_choose.is_empty() && !no_address && unasked {
        out.warnings.get_or_insert_default().push("Its new version is not live yet: look at the account of its new trigger, then publish it.".to_owned());
    } else if was_published && to_choose.is_empty() && !no_address {
        goes_live(Kind::Workflow, c, &mut out).await?;
    }
    Ok(out)
}
