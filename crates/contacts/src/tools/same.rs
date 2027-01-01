// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::sync::LazyLock;

use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::indexmap::IndexSet;
use madops_base::record::{EXAMPLE_ID, ID, LoadFields, Place, db_of, hidden_keys, load_fields, one, phone_country, place_of, record_tool, rows, text, unseen_ids};
use madops_base::shared::js;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use regex::Regex;
use serde_json::{Value, json};

use crate::contact::visible_contact;
use crate::rules::holders;
use crate::store::{ContactRow, KIND, hidden_own, load_rows, name_of};
use crate::tools::merge::pair_id;
use crate::values::{ValueKind, normalise};

pub const BUYERS_NEAR: &str = "payments.buyers.near";
const READS: [&str; 3] = ["conversations.messages.list", "conversations.list", BUYERS_NEAR];
const SAME_WEEKS: chrono::TimeDelta = chrono::TimeDelta::days(30);

static EMAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\w.+-]+@[\w-]+(?:\.[\w-]+)+").unwrap_or_else(|e| panic!("an email in words: {e}")));
static PHONE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\+?\(?\d[\d ().-]{6,18}\d").unwrap_or_else(|e| panic!("a phone in words: {e}")));
static QUOTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^(?:>|On .{5,200}wrote:|-{2,} ?Original Message|From: )").unwrap_or_else(|e| panic!("a quoted mail: {e}")));

fn named(row: &ContactRow) -> Vec<String> {
    let full = [&row.typed.first_name, &row.typed.last_name].into_iter().flatten().map(|part| js::to_lower(part)).collect::<Vec<_>>().join(" ");
    let handle = row.typed.handles.iter().any(|h| js::to_lower(&h.value).trim_start_matches('@') == full);
    if handle || full.chars().any(|c| c.is_numeric() || "_@+/".contains(c)) {
        return Vec::new();
    }
    full.split_whitespace().map(|word| word.trim_end_matches('.').to_owned()).filter(|word| !word.is_empty()).collect()
}

fn may_be_one(a: &[String], b: &[String]) -> bool {
    let near = |x: &str, y: &str, least: usize| x == y || (x.chars().count().min(y.chars().count()) >= least && (x.starts_with(y) || y.starts_with(x)));
    let (Some(x), Some(y)) = (a.first(), b.first()) else { return true };
    near(x, y, 3) && (a.len() < 2 || b.len() < 2 || near(&a[a.len() - 1], &b[b.len() - 1], 1))
}

async fn wrote(ctx: &Ctx, contact_id: &str, conversation_id: &str) -> Result<Vec<(String, String)>, Error> {
    let got = ctx.tools().call("conversations.messages.list", json!({ "conversationId": conversation_id, "sort": "newest", "limit": 100 })).await?;
    let page = match got.into_result() {
        Ok(page) => page,
        Err(error) if matches!(error.code, ErrorCode::NotFound | ErrorCode::UnknownTool | ErrorCode::Forbidden) => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let of = |m: &Value, key: &str| m[key].as_str().unwrap_or_default().to_owned();
    Ok(page["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["direction"] == "inbound" && m["contactId"] == contact_id)
        .map(|m| {
            let body = of(m, "body");
            let own = QUOTE.find(&body).map_or(body.as_str(), |quote| &body[..quote.start()]).to_owned();
            (own, of(m, "at"))
        })
        .collect())
}

async fn last_wrote(ctx: &Ctx, contact_id: &str) -> Result<Option<String>, Error> {
    let got = ctx.tools().call("conversations.list", json!({ "filter": { "contactId": contact_id }, "limit": 1 })).await?;
    let id = got.data().and_then(|found| found["conversations"][0]["id"].as_str()).map(str::to_owned);
    let Some(id) = id else { return Ok(None) };
    Ok(wrote(ctx, contact_id, &id).await?.into_iter().next().map(|(_, at)| at))
}

async fn purchases(ctx: &Ctx, about: Value) -> Result<Vec<Value>, Error> {
    match ctx.tools().call(BUYERS_NEAR, about).await?.into_result() {
        Ok(found) => Ok(found["paid"].as_array().cloned().unwrap_or_default()),
        Err(error) if matches!(error.code, ErrorCode::NotFound | ErrorCode::UnknownTool | ErrorCode::Forbidden) => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

pub async fn typed_on_orders(ctx: &Ctx, db: &Db, place: &Place) -> Result<Vec<(String, String, String)>, Error> {
    let typed: IndexSet<(String, String)> = purchases(ctx, json!({})).await?.iter().filter_map(|p| Some((p["contactId"].as_str()?.to_owned(), p["phone"].as_str()?.to_owned()))).collect();
    let asked: Vec<(&str, String)> = typed.iter().map(|(_, phone)| (ValueKind::Phone.as_str(), phone.clone())).collect();
    let held = holders(db, place, &asked, &[], false).await?;
    let mut pairs: Vec<(String, String, String)> = typed
        .into_iter()
        .filter_map(|(buyer, phone)| match held.get(&format!("phone:{phone}")).map(Vec::as_slice) {
            Some([only]) if *only != buyer => Some((buyer, only.clone(), phone)),
            _ => None,
        })
        .collect();
    let people = load_rows(db, place, &pairs.iter().flat_map(|(buyer, holder, _)| [buyer.clone(), holder.clone()]).collect::<Vec<_>>(), false).await?;
    pairs.retain(|(buyer, holder, _)| people.get(buyer).zip(people.get(holder)).is_some_and(|(a, b)| a.erased_at.is_none() && may_be_one(&named(a), &named(b))));
    Ok(pairs)
}

async fn namesake(db: &Db, place: &Place, id: &str, name: &[String]) -> Result<Option<String>, Error> {
    let mut params = vec![text(&place.sub_account_id), text(&place.account_id), text(id)];
    let mut ways: Vec<String> = Vec::new();
    for at in 1..=name.len() {
        params.extend([text(name[..at].join(" ")), text(name[at..].join(" "))]);
        ways.push(format!("(c.first_name_folded = ${} AND coalesce(c.last_name_folded, '') = ${})", params.len() - 1, params.len()));
    }
    let found = rows(
        db,
        &format!(
            "SELECT c.id FROM contacts c JOIN records r ON r.sub_account_id = c.sub_account_id AND r.account_id = c.account_id AND r.id = c.id AND r.deleted_at IS NULL
             WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.id <> $3 AND c.erased_at IS NULL AND ({}) LIMIT 2",
            ways.join(" OR ")
        ),
        &params,
    )
    .await?;
    Ok(if found.len() == 1 { Some(found[0].string("id")) } else { None })
}

async fn suits(ctx: &Ctx, db: &Db, place: &Place, me: &ContactRow, other: &ContactRow) -> Result<bool, Error> {
    if other.erased_at.is_some() || !may_be_one(&named(me), &named(other)) {
        return Ok(false);
    }
    let dismissed = "SELECT 1 FROM contact_duplicate_dismissals WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL";
    if one(db, dismissed, &[text(&place.sub_account_id), text(&place.account_id), Param::from(pair_id(place, &me.id, &other.id))]).await?.is_some() {
        return Ok(false);
    }
    Ok(unseen_ids(ctx, place, std::slice::from_ref(&other.id)).await?.is_empty())
}

async fn maybe(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let me = visible_contact(&ctx, &place, input["contactId"].as_str().unwrap_or_default(), false, false).await?.row;
    let hidden = hidden_own(&hidden_keys(&load_fields(db, &place, Some(KIND), LoadFields::default()).await?, &ctx.visibility));
    let said = match input["conversationId"].as_str() {
        Some(conversation) => wrote(&ctx, &me.id, conversation).await?,
        None => Vec::new(),
    };
    let answer = |other: &ContactRow, field: &str, value: &str| json!({ "maybe": { "contactId": other.id, "name": name_of(other), "field": field, "value": value } });
    let nobody = || json!({ "maybe": null });

    let phones: Vec<&String> = me.typed.phones.iter().filter(|_| !hidden.contains(ValueKind::Phone.as_str())).map(|v| &v.value).collect();
    let paid = purchases(&ctx, json!({ "contactId": me.id, "phones": phones })).await?;
    let (mine, others): (Vec<&Value>, Vec<&Value>) = paid.iter().partition(|p| p["contactId"] == me.id);
    let country = phone_country(db, &place).await?;
    let mut signs: IndexSet<(&str, String)> = IndexSet::new();
    for (kind, own, pattern) in [(ValueKind::Email, &me.typed.emails, &EMAIL), (ValueKind::Phone, &me.typed.phones, &PHONE)] {
        if hidden.contains(kind.as_str()) {
            continue;
        }
        signs.extend(own.iter().map(|v| (kind.as_str(), v.value.clone())));
        let written = said.iter().flat_map(|(body, _)| pattern.find_iter(body)).filter_map(|found| normalise(kind, found.as_str(), Some(&country)));
        signs.extend(written.map(|value| (kind.as_str(), value)));
        if kind == ValueKind::Phone {
            signs.extend(mine.iter().filter_map(|p| Some((kind.as_str(), p["phone"].as_str()?.to_owned()))));
        }
    }
    let asked: Vec<(&str, String)> = signs.into_iter().collect();
    let held = holders(db, &place, &asked, std::slice::from_ref(&me.id), false).await?;
    for (field, value) in &asked {
        let Some([only]) = held.get(&format!("{field}:{value}")).map(Vec::as_slice) else { continue };
        if let Some(other) = load_rows(db, &place, std::slice::from_ref(only), false).await?.remove(only) {
            if suits(&ctx, db, &place, &me, &other).await? {
                return Ok(answer(&other, field, value));
            }
        }
    }

    let near: BTreeSet<&str> = mine.iter().filter_map(|p| p["sentTo"].as_str()).chain(others.iter().filter_map(|p| p["contactId"].as_str())).filter(|id| *id != me.id).collect();
    if let (Some(only), 1) = (near.first(), near.len()) {
        if let Some(other) = load_rows(db, &place, &[(*only).to_owned()], false).await?.remove(*only) {
            if suits(&ctx, db, &place, &me, &other).await? {
                return Ok(answer(&other, "purchase", ""));
            }
        }
    }

    let name = named(&me);
    if name.len() < 2 || hidden.contains("firstName") || hidden.contains("lastName") {
        return Ok(nobody());
    }
    let Some(id) = namesake(db, &place, &me.id, &name).await? else { return Ok(nobody()) };
    let Some(other) = load_rows(db, &place, std::slice::from_ref(&id), false).await?.remove(&id) else { return Ok(nobody()) };
    let shares = |a: &Option<String>, b: &Option<String>, key: &str| !hidden.contains(key) && a.as_ref().zip(b.as_ref()).is_some_and(|(a, b)| !a.is_empty() && js::to_lower(a) == js::to_lower(b));
    let (mine, theirs) = (&me.typed, &other.typed);
    let born = shares(&mine.date_of_birth, &theirs.date_of_birth, "dateOfBirth");
    if (mine.date_of_birth.is_some() && theirs.date_of_birth.is_some() && !born) || !suits(&ctx, db, &place, &me, &other).await? {
        return Ok(nobody());
    }
    if born || shares(&mine.company_name, &theirs.company_name, "companyName") || shares(&mine.city, &theirs.city, "city") {
        return Ok(answer(&other, "name", &name_of(&other)));
    }
    let Some((_, at)) = said.first() else { return Ok(nobody()) };
    let Some(then) = last_wrote(&ctx, &other.id).await? else { return Ok(nobody()) };
    let time = |at: &str| chrono::DateTime::parse_from_rfc3339(at).ok();
    let same_weeks = time(at).zip(time(&then)).is_some_and(|(a, b)| (a - b).abs() <= SAME_WEEKS);
    Ok(if same_weeks { answer(&other, "name", &name_of(&other)) } else { nobody() })
}

pub fn same_tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: "contacts.duplicates.maybe",
        title: "Is this maybe somebody already here",
        description: "The one Contact this one may be the same person as, on a real sign only: they share an email or phone, or this one wrote the other's email or phone in the conversation given or typed the other's phone when buying; or one of them paid a payment link sent to the other; or they have the same first and last name, nobody else has it, and both wrote within 30 days or share a birthday, company or city. field says which sign (email, phone, purchase or name). maybe is null when nothing is sure enough, when their names speak against it, or once the pair was dismissed with contacts.duplicates.dismiss. Nothing is merged: that is contacts.merge.preview.",
        input: z::object([("contactId", ID.clone()), ("conversationId", ID.clone().optional().describe("A conversation of theirs, to read what they wrote in it."))]),
        output: z::object([(
            "maybe",
            z::object([("contactId", ID.clone()), ("name", z::string()), ("field", z::enumeration(&["email", "phone", "purchase", "name"])), ("value", z::string())]).nullable(),
        )]),
        tables: vec![],
        includes: READS.to_vec(),
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        examples: vec![json!({ "contactId": EXAMPLE_ID })],
        handler: handler(maybe),
        ..Tool::default()
    })]
}
