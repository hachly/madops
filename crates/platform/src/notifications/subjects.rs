// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};

use madops_base::context::{Ctx, NestedCallOptions};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::js::encode_uri_component;
use madops_base::kit::fix_page;
use madops_base::record::hooks::{LinkTarget, hooks_of};
use madops_base::record::kinds::{built_in, record_names, resolve_kind};
use madops_base::record::{Place, db_of, may_do, rows, unseen_ids};
use madops_base::tool::RoleAction;
use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq)]
pub struct Subject {
    pub kind: String,
    pub id: String,
    pub name: String,
    pub page: Option<String>,
    pub sub_account_id: String,
    pub word: String,
}

impl Subject {
    pub fn to_json(&self) -> Value {
        let mut out = json!({ "kind": self.kind, "id": self.id, "name": self.name, "subAccountId": self.sub_account_id });
        if let Some(page) = &self.page {
            out["page"] = json!(page);
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Seen {
    Subject(Subject),
    Unseen,
}

struct Read {
    tool: &'static str,
    module: &'static str,
}

fn read_of(kind: &str) -> Option<Read> {
    match kind {
        "sites-work" => Some(Read { tool: "sites.work.destination", module: "sites" }),
        "sites-generation" => Some(Read { tool: "sites.generations.get", module: "sites" }),
        "conversation" => Some(Read { tool: "conversations.get", module: "conversations" }),
        "team-chat" => Some(Read { tool: "conversations.team-chats.get", module: "conversations" }),
        _ => None,
    }
}

fn read_input(kind: &str, id: &str) -> Value {
    if kind == "conversation" { json!({ "id": id, "markRead": false }) } else { json!({ "id": id }) }
}

fn read_record(kind: &str, out: &Value) -> Option<String> {
    if kind == "conversation" { out.get("contactId").and_then(Value::as_str).map(str::to_owned) } else { None }
}

async fn seen_by_kind(reader: &Ctx, place: &Place, kind: &str, ids: &[String], module: &str) -> Result<HashSet<String>, Error> {
    if ids.is_empty() || !may_do(reader, place, module, RoleAction::View).await? {
        return Ok(HashSet::new());
    }
    if matches!(kind, "sites-generation" | "sites-work") {
        return Ok(ids.iter().cloned().collect());
    }
    let hooks = hooks_of(kind);
    if let Some(sees) = hooks.as_ref().and_then(|h| h.sees_objects.clone()) {
        return sees(reader.clone(), place.clone(), ids.to_vec()).await;
    }
    if let Some(linkable) = hooks.as_ref().and_then(|h| h.linkable.clone()) {
        let targets = ids.iter().map(|id| LinkTarget { id: id.clone(), parts: vec![] }).collect();
        return Ok(linkable(reader.clone(), place.clone(), targets).await?.into_keys().collect());
    }
    Ok(HashSet::new())
}

pub fn judged_by_kind(kind: Option<&str>) -> bool {
    kind.is_some_and(|k| read_of(k).is_some())
}

pub const SUBJECT_READS: [&str; 4] = ["conversations.get", "conversations.team-chats.get", "sites.generations.get", "sites.work.destination"];

pub const UNSEEN_TITLE: &str = "About something you can no longer see";

pub const MAIL_SUBJECT: &str = "notifications.mail.subject";

pub fn mail_described(kind: &str) -> Option<&'static str> {
    match kind {
        "call" => Some("calls.notification.describe"),
        "sites-generation" => Some("sites.notification.describe"),
        "sites-work" => Some("sites.work.describe"),
        _ => None,
    }
}

pub fn subject_page(kind: Option<&str>, sub_account_id: Option<&str>, id: &str) -> Option<String> {
    let kind = kind?;
    let anywhere = match kind {
        "handover" => Some("settings/handovers".to_owned()),
        "snapshot" => Some("snapshots".to_owned()),
        "import" => Some("settings/imports".to_owned()),
        _ => None,
    };
    if let Some(page) = anywhere {
        return Some(fix_page(sub_account_id, &page));
    }
    let sub_account_id = sub_account_id?;
    let page = match kind {
        "contact" => format!("contacts/{id}"),
        "opportunity" => format!("opportunities/{id}"),
        "task" => format!("tasks/{id}"),
        "project" => format!("tasks/projects/{id}"),
        "company" => format!("companies/{id}"),
        "conversation" => format!("conversations/{id}"),
        "ticket" => format!("conversations/tickets/{id}"),
        "team-chat" => format!("conversations/internal-chat?chat={}", encode_uri_component(id)),
        "prospect" => format!("marketing/prospects/{id}"),
        "booking" => format!("calendars/appointments/{id}"),
        "product" => format!("payments/products/{id}"),
        "sites-editor" => format!("sites/{id}/editor"),
        "sites-project" => format!("sites/{id}"),
        "sites-generation" => "sites".to_owned(),
        "routine" => format!("ai-agents/routines/{id}"),
        "a2p-brand" | "a2p-campaign" | "regulatory-bundle" => "settings/phone-registration".to_owned(),
        "phone-number" => "settings/phone-numbers".to_owned(),
        "approval" => "approvals".to_owned(),
        "community-reports" => format!("memberships/communities/{id}?section=moderation"),
        "review" => "reputation".to_owned(),
        "ad-rule" => "marketing/ads".to_owned(),
        other if other.starts_with("custom:") => format!("objects/{id}"),
        _ => return None,
    };
    Some(fix_page(Some(sub_account_id), &page))
}

pub fn kind_page(kind: &str) -> Option<(&'static str, &'static str)> {
    match kind {
        "grant.revoked" => Some(("settings/connected-assistants", "Open Connected assistants")),
        "emergency-call" => Some(("conversations/calls", "Open calls")),
        "wallet.top-up-declined" => Some(("settings/billing", "Fix the card")),
        "wallet.client-top-up-declined" => Some(("wallet", "Fix the card")),
        "wallet.top-up-limit" => Some(("wallet", "Open the Wallet")),
        "wallet.low" => Some(("wallet?topUp=1", "Top up the Wallet")),
        "privacy.erasure-completed" => Some(("settings/privacy", "Open privacy settings")),
        _ => None,
    }
}

pub fn subject_action(kind: Option<&str>) -> &'static str {
    match kind.unwrap_or("") {
        "contact" => "Open the Contact",
        "opportunity" => "Open the Opportunity",
        "task" => "Open the Task",
        "project" => "Open the Project",
        "company" => "Open the company",
        "conversation" => "Open the conversation",
        "ticket" => "Open the Ticket",
        "team-chat" => "Open the chat",
        "prospect" => "Open the prospect",
        "booking" => "Open the Appointment",
        "product" => "Open the product",
        "sites-editor" => "Open the editor",
        "sites-project" => "Open the Site",
        "sites-generation" => "Open Sites",
        "routine" => "Open the Routine",
        "a2p-brand" | "a2p-campaign" | "regulatory-bundle" => "Open texting registration",
        "phone-number" => "Open phone numbers",
        "approval" => "Open Approvals",
        "community-reports" => "Open the reports",
        "review" => "Open reviews",
        "ad-rule" => "Open ads",
        "handover" => "Open handovers",
        "snapshot" => "Open Snapshots",
        "import" => "Open imports",
        "call" => "Open the call",
        _ => "Open it",
    }
}

pub fn is_record_kind(kind: &str) -> bool {
    built_in(kind).is_some() || kind.starts_with("custom:")
}

#[derive(Clone, Debug)]
pub struct AboutRow {
    pub id: String,
    pub sub_account_id: Option<String>,
    pub record_id: Option<String>,
    pub record_kind: Option<String>,
}

fn unique(items: impl Iterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

pub fn notification_body(kind: &str, body: String, name: Option<&str>) -> String {
    // Older booking notices stored the original name before the appointment time.
    if kind == "booking.new" && let Some((_, time)) = body.rsplit_once(" booked for ") {
        return format!("{} booked for {time}", name.filter(|s| !s.is_empty()).unwrap_or("A Contact"));
    }
    body
}

pub async fn subjects_of(ctx: &Ctx, notifications: &[AboutRow], reads: bool) -> Result<HashMap<String, Seen>, Error> {
    let mut out = HashMap::new();
    let db = db_of(ctx)?;
    let here = ctx.tenant.sub_account_id.as_deref();
    let mut by_sub: Vec<(String, Vec<&AboutRow>)> = Vec::new();
    for n in notifications {
        if let (Some(_), Some(sub)) = (&n.record_id, &n.sub_account_id) {
            match by_sub.iter_mut().find(|(s, _)| s == sub) {
                Some((_, list)) => list.push(n),
                None => by_sub.push((sub.clone(), vec![n])),
            }
        }
    }
    for (sub, list) in by_sub {
        let place = Place::new(sub.clone(), ctx.tenant.account_id.clone());
        let ids = unique(list.iter().filter_map(|n| n.record_id.clone()));
        let mut seen: HashMap<String, Subject> = HashMap::new();
        let mut unseen: HashSet<String> = HashSet::new();
        let reader = if here == Some(sub.as_str()) {
            Some(ctx.clone())
        } else if here.is_none() {
            let mut reader = ctx.clone();
            reader.visibility = ctx.services.visibility_in(&sub).await?;
            Some(reader)
        } else {
            None
        };
        match reader {
            None => {
                for id in &ids {
                    unseen.insert(id.clone());
                }
            }
            Some(reader) => {
                let found = rows(
                    db,
                    "SELECT id::text AS id, kind, deleted_at IS NOT NULL AS trashed FROM records WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])",
                    &[Param::from(sub.as_str()), Param::from(place.account_id.as_str()), Param::array(&ids)],
                )
                .await?;
                let mut records: Vec<(String, String)> = Vec::new();
                for r in &found {
                    let id = r.string("id");
                    match records.iter_mut().find(|(k, _)| *k == id) {
                        Some(entry) => entry.1 = r.string("kind"),
                        None => records.push((id, r.string("kind"))),
                    }
                }
                let kind_of = |id: &str| records.iter().find(|(k, _)| k == id).map(|(_, kind)| kind.clone());
                let keys: Vec<String> = records.iter().map(|(k, _)| k.clone()).collect();
                let mut hidden = unseen_ids(&reader, &place, &keys).await?;
                for r in &found {
                    if r.bool("trashed") == Some(true) {
                        hidden.insert(r.string("id"));
                    }
                }
                let mut viewable: HashMap<String, bool> = HashMap::new();
                let mut words: HashMap<String, String> = HashMap::new();
                let kinds = unique(records.iter().map(|(_, kind)| kind.clone()));
                for kind in kinds {
                    let spec = resolve_kind(db, &place, &kind).await?;
                    viewable.insert(kind.clone(), may_do(&reader, &place, &spec.module, RoleAction::View).await?);
                    words.insert(kind.clone(), spec.word.clone());
                }
                let mut shown: Vec<String> = Vec::new();
                for (id, kind) in records.iter() {
                    if hidden.contains(id) || viewable.get(kind) != Some(&true) {
                        unseen.insert(id.clone());
                    } else {
                        shown.push(id.clone());
                    }
                }
                let mut names = record_names(db, &sub, &shown, Some(&reader.visibility)).await?;
                for kind in viewable.keys() {
                    let Some(resolve) = hooks_of(kind).and_then(|h| h.notification_names.clone()) else { continue };
                    let ids: Vec<_> = shown.iter().filter(|id| kind_of(id).as_ref() == Some(kind)).cloned().collect();
                    if !ids.is_empty() {
                        names.extend(resolve(reader.clone(), place.clone(), ids).await?);
                    }
                }
                for id in &shown {
                    let kind = kind_of(id).unwrap_or_default();
                    let word = words.get(&kind).cloned().unwrap_or_default();
                    let named = names.get(id).cloned().unwrap_or_default();
                    let name = if named == format!("this {word}") { String::new() } else { named };
                    seen.insert(id.clone(), Subject { page: None, kind, id: id.clone(), name, sub_account_id: sub.clone(), word });
                }
                let mut judged: Vec<(String, Vec<String>)> = Vec::new();
                for id in ids.iter().filter(|x| kind_of(x).is_none()) {
                    let Some(kind) = list.iter().find(|n| n.record_id.as_deref() == Some(id.as_str())).and_then(|n| n.record_kind.clone()) else { continue };
                    if is_record_kind(&kind) {
                        unseen.insert(id.clone());
                        continue;
                    }
                    let Some(read) = read_of(&kind) else { continue };
                    if !reads {
                        match judged.iter_mut().find(|(k, _)| *k == kind) {
                            Some((_, ids)) => ids.push(id.clone()),
                            None => judged.push((kind.clone(), vec![id.clone()])),
                        }
                        continue;
                    }
                    let options = if here.is_none() { NestedCallOptions { sub_account_id: Some(sub.clone()), ..NestedCallOptions::default() } } else { NestedCallOptions::default() };
                    let answer = ctx.tools().call_with(read.tool, read_input(&kind, id), options).await?;
                    let data = match answer.into_result() {
                        Ok(data @ (Value::Object(_) | Value::Array(_))) => data,
                        _ => {
                            unseen.insert(id.clone());
                            continue;
                        }
                    };
                    let named = read_record(&kind, &data);
                    let named_seen = match &named {
                        Some(named) => !unseen_ids(&reader, &place, std::slice::from_ref(named)).await?.contains(named),
                        None => false,
                    };
                    let name = match (named_seen, &named) {
                        (true, Some(named)) => record_names(db, &sub, std::slice::from_ref(named), Some(&reader.visibility)).await?.get(named).cloned().unwrap_or_default(),
                        _ => String::new(),
                    };
                    let page = data.get("resultPage").and_then(Value::as_str).filter(|_| matches!(kind.as_str(), "sites-generation" | "sites-work")).map(str::to_owned);
                    seen.insert(id.clone(), Subject { page, kind: kind.clone(), id: id.clone(), name, sub_account_id: sub.clone(), word: String::new() });
                }
                for (kind, ids) in judged {
                    let Some(read) = read_of(&kind) else { continue };
                    let sees = seen_by_kind(&reader, &place, &kind, &ids, read.module).await?;
                    for id in ids {
                        if sees.contains(&id) {
                            seen.insert(id.clone(), Subject { page: None, kind: kind.clone(), id: id.clone(), name: String::new(), sub_account_id: sub.clone(), word: String::new() });
                        } else {
                            unseen.insert(id);
                        }
                    }
                }
            }
        }
        for n in &list {
            let Some(record_id) = &n.record_id else { continue };
            if let Some(subject) = seen.get(record_id) {
                out.insert(n.id.clone(), Seen::Subject(subject.clone()));
            } else if unseen.contains(record_id) {
                out.insert(n.id.clone(), Seen::Unseen);
            }
        }
    }
    Ok(out)
}
