// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap, HashSet};

use madops_base::context::{Ctx, NestedCallOptions};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::indexmap::IndexMap;
use madops_base::js::encode_uri_component;
use madops_base::kit::{fix_page, wallet_page, wallet_top_up_page};
use madops_base::record::hooks::{LinkTarget, hooks_of};
use madops_base::record::kinds::{built_in, record_page, resolve_kind};
use madops_base::record::names_shown;
use madops_base::record::{MEMBER_THREAD, Place, db_of, may_do, may_do_all, rows, unseen_ids};
use madops_base::shared::phone::display_phones;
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
    tool: Option<&'static str>,
    module: &'static str,
}

fn read_of(kind: &str) -> Option<Read> {
    match kind {
        "sites-work" => Some(Read { tool: Some("sites.work.destination"), module: "sites" }),
        "sites-generation" => Some(Read { tool: Some("sites.generations.get"), module: "sites" }),
        "conversation" => Some(Read { tool: None, module: "conversations" }),
        "team-chat" => Some(Read { tool: Some("conversations.team-chats.get"), module: "conversations" }),
        thread if thread.starts_with(MEMBER_THREAD) => Some(Read { tool: None, module: "memberships" }),
        _ => None,
    }
}

async fn seen_by_kind(reader: &Ctx, place: &Place, kind: &str, ids: &[String], module: &str, names: bool) -> Result<HashSet<String>, Error> {
    if ids.is_empty() || !may_do(reader, place, module, RoleAction::View).await? {
        return Ok(HashSet::new());
    }
    if kind.starts_with(MEMBER_THREAD) {
        return Ok(ids.iter().cloned().collect());
    }
    if matches!(kind, "sites-generation" | "sites-work") {
        return Ok(match hooks_of(kind).and_then(|h| h.notification_names.clone()) {
            Some(opens) if !names => opens(reader.clone(), place.clone(), ids.to_vec()).await?.into_keys().collect(),
            _ => ids.iter().cloned().collect(),
        });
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

pub const SUBJECT_READS: [&str; 3] = ["conversations.team-chats.get", "sites.generations.get", "sites.work.destination"];

pub const MAIL_SUBJECT: &str = "notifications.mail.subject";

const CLASS: &str = "class:";

pub const CUSTOMER_WROTE: [&str; 2] = ["New message", "New comment"];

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
        "handover" => Some(if sub_account_id.is_some() { "settings/handover" } else { "settings/handovers" }.to_owned()),
        "snapshot" => Some("snapshots".to_owned()),
        "import" => Some("settings/imports".to_owned()),
        _ => None,
    };
    if let Some(page) = anywhere {
        return Some(fix_page(sub_account_id, &page));
    }
    let sub_account_id = sub_account_id?;
    if let Some((page, _)) = record_page(kind, id) {
        return Some(fix_page(Some(sub_account_id), &page));
    }
    let page = match kind {
        "conversation" => format!("conversations/{id}"),
        "team-chat" => format!("conversations/internal-chat?chat={}", encode_uri_component(id)),
        "calendar-connection" => "settings/calendar-sync".to_owned(),
        "payment" => "payments".to_owned(),
        "sites-editor" => format!("sites/{id}/editor"),
        "sites-project" => format!("sites/{id}"),
        "sites-generation" => "sites".to_owned(),
        "routine" => format!("ai-agents/routines/{id}"),
        "a2p-brand" | "a2p-campaign" | "regulatory-bundle" => "settings/phone-registration".to_owned(),
        "regulatory-bundle-approved" => format!("settings/phone-numbers#buy-{id}"),
        "phone-number" => "settings/phone-numbers".to_owned(),
        "approval" => "approvals".to_owned(),
        "community-reports" => format!("memberships/communities/{id}?section=moderation"),
        "review" => "reputation".to_owned(),
        "ad-rule" => "marketing/ads".to_owned(),
        "social-post" => format!("marketing/posts/{id}"),
        "email-campaign" => format!("marketing/emails/{id}"),
        "ad" => format!("marketing/ads/{id}"),
        "campaign" => "marketing".to_owned(),
        thread if thread.starts_with(MEMBER_THREAD) => format!("memberships/{}", &thread[MEMBER_THREAD.len()..]),
        other if other.starts_with(CLASS) => format!("calendars?class={id}&at={}", encode_uri_component(&other[CLASS.len()..])),
        _ => return None,
    };
    Some(fix_page(Some(sub_account_id), &page))
}

pub fn kind_page(kind: &str, sub_account_id: Option<&str>) -> Option<(String, &'static str)> {
    let at = |page: &str| fix_page(sub_account_id, page);
    match kind {
        "grant.revoked" => Some((at("settings/connected-assistants"), "Open Connected assistants")),
        "emergency-call" => Some((at("conversations/calls"), "Open calls")),
        "wallet.top-up-declined" => Some((at("settings/billing"), "Fix the card")),
        "wallet.client-top-up-declined" => Some((wallet_page(sub_account_id), "Fix the card")),
        "wallet.top-up-limit" | "wallet.top-up-not-taken" => Some((wallet_page(sub_account_id), "Open the Wallet")),
        "wallet.low" => Some((wallet_top_up_page(sub_account_id), "Top up the Wallet")),
        "client-plans.payment-failed" => Some((at("settings/billing"), "Pay now")),
        "data-export.ready" => Some((at("settings/privacy"), "Download it")),
        "data-export.failed" => Some((at("settings/privacy"), "Start it again")),
        "privacy.erasure-completed" => Some((at("settings/privacy"), "Open privacy settings")),
        _ => None,
    }
}

pub fn subject_action(kind: Option<&str>) -> &'static str {
    if let Some((_, open)) = kind.and_then(|kind| record_page(kind, "")) {
        return open;
    }
    match kind.unwrap_or("") {
        class if class.starts_with(CLASS) => "Open the class",
        "conversation" => "Open the conversation",
        "team-chat" => "Open the chat",
        "calendar-connection" => "Reconnect the calendar",
        "payment" => "Open payments",
        "sites-editor" => "Open the editor",
        "sites-project" => "Open the Site",
        "sites-generation" => "Open Sites",
        "routine" => "Open the Routine",
        "a2p-brand" | "a2p-campaign" => "Open texting registration",
        "regulatory-bundle" => "Open the papers",
        "regulatory-bundle-approved" => "Buy a number",
        "phone-number" => "Open phone numbers",
        "approval" => "Open Approvals",
        "community-reports" => "Open the reports",
        "review" => "Open reviews",
        "ad-rule" => "Open ads",
        "social-post" => "Open the post",
        "email-campaign" | "campaign" => "Open the Campaign",
        "ad" => "Open the ad",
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
    if kind == "booking.new" && let Some((_, time)) = body.rsplit_once(" booked for ") {
        return format!("{} booked for {time}", name.filter(|s| !s.is_empty()).unwrap_or("A Contact"));
    }
    display_phones(&body)
}

pub async fn subjects_of(ctx: &Ctx, notifications: &[AboutRow], names: bool, reads: bool) -> Result<HashMap<String, Seen>, Error> {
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
                let mut rights: Vec<(String, RoleAction)> = Vec::new();
                for kind in &kinds {
                    let spec = resolve_kind(db, &place, kind).await?;
                    rights.push((spec.module.clone(), RoleAction::View));
                    words.insert(kind.clone(), spec.word.clone());
                }
                viewable.extend(kinds.into_iter().zip(may_do_all(&reader, &place, &rights).await?));
                let mut shown: Vec<String> = Vec::new();
                for (id, kind) in records.iter() {
                    if hidden.contains(id) || viewable.get(kind) != Some(&true) {
                        unseen.insert(id.clone());
                    } else {
                        shown.push(id.clone());
                    }
                }
                let mut named = if names { names_shown(&reader, &place, &shown).await? } else { IndexMap::new() };
                for kind in viewable.keys().filter(|_| names) {
                    let Some(resolve) = hooks_of(kind).and_then(|h| h.notification_names.clone()) else { continue };
                    let ids: Vec<_> = shown.iter().filter(|id| kind_of(id).as_ref() == Some(kind)).cloned().collect();
                    if !ids.is_empty() {
                        named.extend(resolve(reader.clone(), place.clone(), ids).await?);
                    }
                }
                for id in &shown {
                    let kind = kind_of(id).unwrap_or_default();
                    let word = words.get(&kind).cloned().unwrap_or_default();
                    let name = named.get(id).filter(|name| **name != format!("this {word}")).cloned().unwrap_or_default();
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
                    let Some(tool) = read.tool.filter(|_| reads) else {
                        match judged.iter_mut().find(|(k, _)| *k == kind) {
                            Some((_, ids)) => ids.push(id.clone()),
                            None => judged.push((kind.clone(), vec![id.clone()])),
                        }
                        continue;
                    };
                    let options = if here.is_none() { NestedCallOptions { sub_account_id: Some(sub.clone()), ..NestedCallOptions::default() } } else { NestedCallOptions::default() };
                    let answer = ctx.tools().call_with(tool, json!({ "id": id }), options).await?;
                    let data = match answer.into_result() {
                        Ok(data @ (Value::Object(_) | Value::Array(_))) => data,
                        _ => {
                            unseen.insert(id.clone());
                            continue;
                        }
                    };
                    let page = data.get("resultPage").and_then(Value::as_str).filter(|_| matches!(kind.as_str(), "sites-generation" | "sites-work")).map(str::to_owned);
                    seen.insert(id.clone(), Subject { page, kind: kind.clone(), id: id.clone(), name: String::new(), sub_account_id: sub.clone(), word: String::new() });
                }
                for (kind, ids) in judged {
                    let Some(read) = read_of(&kind) else { continue };
                    let sees = seen_by_kind(&reader, &place, &kind, &ids, read.module, names).await?;
                    let mut names = match hooks_of(&kind).and_then(|h| h.notification_names.clone()) {
                        Some(resolve) if reads && !sees.is_empty() => resolve(reader.clone(), place.clone(), sees.iter().cloned().collect()).await?,
                        _ => BTreeMap::new(),
                    };
                    for id in ids {
                        if sees.contains(&id) {
                            let name = names.remove(&id).unwrap_or_default();
                            seen.insert(id.clone(), Subject { page: None, kind: kind.clone(), id: id.clone(), name, sub_account_id: sub.clone(), word: String::new() });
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
