// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashSet};
use std::sync::LazyLock;

use madops_base::collate::locale_compare;
use madops_base::context::{CallResult, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::{iso_ms, js_number};
use madops_base::kit::{hide_secrets, hide_secrets_in};
use madops_base::params;
use madops_base::record::schemas::list_param;
use madops_base::record::{EXAMPLE_ID, Place, can_see, contact_sight, db_of, find_records, invalid, kept, not_found, one, place_of, record_tool, rows};
use madops_base::seams::engine::report_sender_resumed;
use madops_base::shared::hidden_addresses::{HIDDEN_ADDRESS, hidden_addresses, without_addresses, without_copy_addresses};
use madops_base::shared::js;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::z;
use regex::Regex;
use serde_json::{Value, json};

use crate::attention::marketing_resumed;
use crate::common::{address_key, call_tool, contact_of, offset_of, pass_up, sees_contact, user_of};
use crate::objects::{DOMAIN, SUPPRESSION, load_row, log_change_json};
use crate::schemas::{domain_health, email_event, email_record, email_status, id, instant, page, page_input, suppression};
use crate::tools::sending::email_out;
use madops_base::tenant::PrincipalKind;
use madops_base::json::str_of as opt;
use madops_base::json::strings_of as list;
use madops_base::json::text_of as s;

fn yes(v: &Value, key: &str) -> bool {
    v.get(key) == Some(&Value::Bool(true))
}

static PERSONAL_LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(https?://[^/]+/go/[A-Za-z0-9]{6,16})/[A-Za-z0-9_-]{34}([?#]|$)").expect("a fixed pattern"));

fn link_of(url: &str) -> String {
    PERSONAL_LINK.replace(&hide_secrets(url), "$1$2").into_owned()
}

fn p(place: &Place) -> (Param, Param) {
    (Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()))
}

async fn sees_email(ctx: &Ctx, db: &Db, place: &Place, row: &Value) -> Result<bool, Error> {
    if let Some(mailbox_id) = opt(row, "mailbox_id").filter(|_| s(row, "via") == "mailbox") {
        let found = one(db, "SELECT owner_id, visibility = 'private' AND (status <> 'disconnected' OR owner_left) AS hidden FROM email_mailboxes WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![place.sub_account_id.as_str(), place.account_id.as_str(), mailbox_id])
            .await?
            .map(|r| r.to_json());
        if let Some(found) = found {
            if yes(&found, "hidden") && opt(&found, "owner_id").map(str::to_owned) != user_of(ctx) {
                return Ok(false);
            }
        }
    }
    sees_contact(ctx, db, place, opt(row, "contact_id")).await
}

async fn seen_results(ctx: &Ctx, db: &Db, place: &Place, job_ids: &[String]) -> Result<Vec<Value>, Error> {
    if job_ids.is_empty() || job_ids.len() > 50 {
        return Err(invalid("bulkJobIds", "Name between 1 and 50 bulk sends.").into());
    }
    let (sub, acc) = p(place);
    let found: Vec<Value> = rows(
        db,
        "SELECT m.id, m.contact_id, m.track_opens, m.track_clicks, m.events_purged, m.kept_facts,
            m.status IN ('sent', 'delivered', 'bounced', 'complained') AS went,
            m.status IN ('queued', 'held', 'sent') AS underway,
            (m.status = 'delivered' OR bool_or(e.type = 'delivered')) AS delivered,
            (m.status = 'bounced' OR coalesce(bool_or(e.type = 'bounced' AND coalesce(e.bounce_kind, '') <> 'temporary'), false)) AS hard_bounced,
            (coalesce(m.bounce->>'kind', '') = 'temporary' OR coalesce(bool_or(e.type = 'bounced' AND e.bounce_kind = 'temporary'), false)) AS soft_bounced,
            (m.status = 'complained' OR bool_or(e.type = 'complained')) AS complained,
            coalesce(bool_or(e.type = 'unsubscribed'), false) AS unsubscribed,
            coalesce(bool_or(e.type = 'opened' AND NOT e.automated), false) AS human_open,
            coalesce(bool_or(e.type = 'opened' AND e.automated), false) AS machine_open,
            coalesce(bool_or(e.type = 'clicked' AND NOT e.automated), false) AS human_click,
            coalesce(bool_or(e.type = 'clicked' AND e.automated), false) AS machine_click,
            count(e.id) FILTER (WHERE e.type = 'opened' AND NOT e.automated)::int AS human_opens,
            count(e.id) FILTER (WHERE e.type = 'clicked' AND NOT e.automated)::int AS human_clicks
       FROM email_messages m
       LEFT JOIN email_events e ON e.sub_account_id = m.sub_account_id AND e.account_id = m.account_id AND e.email_id = m.id
      WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.bulk_job_id = ANY ($3::uuid[])
      GROUP BY m.sub_account_id, m.account_id, m.id",
        &[sub, acc, Param::array(job_ids)],
    )
    .await?
    .into_iter()
    .map(|r| r.to_json())
    .collect();
    let mut contact_ids: Vec<String> = Vec::new();
    for r in &found {
        if let Some(c) = opt(r, "contact_id") {
            if !contact_ids.iter().any(|x| x == c) {
                contact_ids.push(c.to_owned());
            }
        }
    }
    let records = find_records(db, place, &contact_ids, false).await?;
    Ok(found
        .into_iter()
        .map(|mut r| {
            let delivered = yes(&r, "delivered");
            let hard = yes(&r, "hard_bounced");
            let kept_delivered = r.get("kept_facts").and_then(|k| k.get("delivered")) == Some(&Value::Bool(true));
            let soft = !hard && yes(&r, "soft_bounced") && !delivered && !kept_delivered;
            let complained = yes(&r, "complained");
            r["delivered"] = json!(delivered);
            r["hard_bounced"] = json!(hard);
            r["soft_bounced"] = json!(soft);
            r["bounced"] = json!(hard || soft);
            r["complained"] = json!(complained);
            r
        })
        .filter(|r| match opt(r, "contact_id") {
            None => true,
            Some(c) => match records.get(c) {
                None => true,
                Some(record) => can_see(ctx, Some(&record.id), record.owner_id.as_deref(), &record.follower_ids),
            },
        })
        .collect())
}

pub async fn seen_emails(ctx: &Ctx, place: &Place, ids: &[String]) -> Result<HashSet<String>, Error> {
    let db = db_of(ctx)?;
    let (sub, acc) = p(place);
    let found = rows(db, "SELECT * FROM email_messages WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])", &[sub, acc, Param::array(ids)]).await?;
    let mut out = HashSet::new();
    for row in found {
        let row = row.to_json();
        if sees_email(ctx, db, place, &row).await? {
            out.insert(s(&row, "id").to_owned());
        }
    }
    Ok(out)
}

async fn visible_email(ctx: &Ctx, db: &Db, place: &Place, id: &str) -> Result<Value, Error> {
    let row = one(db, "SELECT * FROM email_messages WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![place.sub_account_id.as_str(), place.account_id.as_str(), id]).await?.map(|r| r.to_json());
    match row {
        Some(row) if sees_email(ctx, db, place, &row).await? => Ok(row),
        _ => Err(not_found().into()),
    }
}

async fn hides_email(ctx: &Ctx, place: &Place) -> Result<bool, Error> {
    Ok(hidden_addresses(&contact_sight(ctx, place).await?.hidden_fields).email)
}

fn email_shown(hides: bool, row: &Value) -> Value {
    let mut out = email_out(row);
    if !hides {
        return out;
    }
    let not_sent = out.get("notSentTo").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut copies = list(row, "cc_addresses");
    copies.extend(list(row, "bcc_addresses"));
    copies.extend(not_sent.iter().map(|c| s(c, "address").to_owned()));
    let to = list(&out, "to");
    if let Some(detail) = opt(&out, "statusDetail").map(str::to_owned) {
        let copy_refs: Vec<Option<&str>> = copies.iter().map(|c| Some(c.as_str())).collect();
        let to_refs: Vec<Option<&str>> = to.iter().map(|c| Some(c.as_str())).collect();
        out["statusDetail"] = json!(without_addresses(&without_copy_addresses(&detail, &copy_refs), &to_refs));
    }
    out["to"] = json!(to.iter().map(|_| HIDDEN_ADDRESS).collect::<Vec<_>>());
    if !out.get("replyTo").is_none_or(Value::is_null) {
        out["replyTo"] = json!(HIDDEN_ADDRESS);
    }
    out["notSentTo"] = Value::Array(
        not_sent
            .into_iter()
            .map(|mut c| {
                c["address"] = json!(HIDDEN_ADDRESS);
                c
            })
            .collect(),
    );
    out
}

async fn events_of(db: &Db, place: &Place, email_id: &str) -> Result<Vec<Value>, Error> {
    let found = rows(
        db,
        "SELECT id, type, at, automated, bounce_kind, url FROM email_events WHERE sub_account_id = $1 AND account_id = $2 AND email_id = $3 ORDER BY at, id",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), email_id],
    )
    .await?;
    Ok(found
        .into_iter()
        .map(|r| {
            let e = r.to_json();
            json!({ "id": e.get("id"), "type": e.get("type"), "at": e.get("at"), "automated": e.get("automated"), "bounceKind": e.get("bounce_kind"), "url": e.get("url").map(hide_secrets_in) })
        })
        .collect())
}

static WRITTEN_ADDRESS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}").expect("a fixed pattern"));

pub fn email_logged_as(snapshot: Value, hidden: &BTreeSet<String>) -> Value {
    if !hidden.contains("email") {
        return snapshot;
    }
    let Value::Object(mut state) = snapshot else { return snapshot };
    let to: Vec<String> = match state.get("to_addresses") {
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        _ => Vec::new(),
    };
    let from = state.get("from_address").and_then(Value::as_str).map(js::to_lower);
    let words = |value: &Value| -> Value {
        let Some(text) = value.as_str() else { return value.clone() };
        let mut written: Vec<String> = Vec::new();
        for m in WRITTEN_ADDRESS.find_iter(text) {
            let a = m.as_str().to_owned();
            if !written.contains(&a) {
                written.push(a);
            }
        }
        written.retain(|a| Some(js::to_lower(a)) != from);
        let written_refs: Vec<Option<&str>> = written.iter().map(|a| Some(a.as_str())).collect();
        let mut all: Vec<Option<&str>> = to.iter().map(|a| Some(a.as_str())).collect();
        all.extend(written_refs.iter().copied());
        json!(without_addresses(&without_copy_addresses(text, &written_refs), &all))
    };
    if let Some(Value::Array(a)) = state.get("to_addresses") {
        let hidden_list = Value::Array(a.iter().map(|_| json!(HIDDEN_ADDRESS)).collect());
        state.insert("to_addresses".into(), hidden_list);
    }
    for key in ["status_detail", "block_reason"] {
        if let Some(value) = state.get(key).cloned() {
            state.insert(key.into(), words(&value));
        }
    }
    Value::Object(state)
}

fn statuses_of(input: &Value) -> Option<Vec<String>> {
    match input.get("status") {
        None | Some(Value::Null) => None,
        Some(Value::Array(a)) => Some(a.iter().filter_map(Value::as_str).map(str::to_owned).collect()),
        Some(Value::String(one)) => Some(vec![one.clone()]),
        _ => None,
    }
}

async fn list_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    if let (Some(after), Some(before)) = (opt(&input, "sentAfter"), opt(&input, "sentBefore")) {
        if let (Some(b), Some(a)) = (madops_base::js::date_parse(before), madops_base::js::date_parse(after)) {
            if b < a {
                return Err(invalid("sentBefore", format!("The date range ends ({before}) before it starts ({after}).")).into());
            }
        }
    }
    let hides = hides_email(&ctx, &place).await?;
    if hides && input.get("recipient").is_some() {
        return Err(invalid("recipient", "Your Role hides Contacts' email addresses, so the email log cannot be searched by recipient.").into());
    }
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(50);
    let mut offset = offset_of(opt(&input, "cursor"));
    let q = opt(&input, "q").map(js::trim).filter(|q| !q.is_empty()).map(|q| {
        let lowered = js::to_lower(q);
        let mut escaped = String::new();
        for c in lowered.chars() {
            if matches!(c, '\\' | '%' | '_') {
                escaped.push('\\');
            }
            escaped.push(c);
        }
        format!("%{escaped}%")
    });
    let statuses = statuses_of(&input);
    let recipient = opt(&input, "recipient").filter(|r| !r.is_empty()).map(address_key);
    let sender = opt(&input, "sender").filter(|r| !r.is_empty()).map(address_key);
    let mut out: Vec<Value> = Vec::new();
    const BATCH: i64 = 200;
    loop {
        let (sub, acc) = p(&place);
        let batch = rows(
            db,
            "SELECT * FROM email_messages
           WHERE sub_account_id = $1 AND account_id = $2
             AND ($3::text IS NULL OR $3 = ANY (to_addresses))
             AND ($4::text IS NULL OR from_address = $4)
             AND ($5::text[] IS NULL OR status = ANY ($5))
             AND ($6::timestamptz IS NULL OR coalesce(sent_at, created_at) >= $6)
             AND ($7::timestamptz IS NULL OR coalesce(sent_at, created_at) <= $7)
             AND ($8::text IS NULL OR lower(subject) LIKE $8 OR from_address LIKE $8 OR (NOT $11 AND EXISTS (SELECT 1 FROM unnest(to_addresses) a WHERE a LIKE $8)))
           ORDER BY created_at DESC, id DESC LIMIT $9 OFFSET $10",
            &[
                sub,
                acc,
                Param::from(recipient.clone()),
                Param::from(sender.clone()),
                statuses.as_ref().map_or(Param::Null, |s| Param::array(s)),
                Param::from(opt(&input, "sentAfter").map(str::to_owned)),
                Param::from(opt(&input, "sentBefore").map(str::to_owned)),
                Param::from(q.clone()),
                Param::from(BATCH),
                Param::from(offset),
                Param::from(hides),
            ],
        )
        .await?;
        let count = batch.len() as i64;
        for (i, row) in batch.into_iter().enumerate() {
            if out.len() as i64 == limit {
                return Ok(json!({ "emails": out.iter().map(|r| email_shown(hides, r)).collect::<Vec<_>>(), "cursor": (offset + i as i64).to_string() }));
            }
            let row = row.to_json();
            if sees_email(&ctx, db, &place, &row).await? {
                out.push(row);
            }
        }
        offset += count;
        if count < BATCH {
            return Ok(json!({ "emails": out.iter().map(|r| email_shown(hides, r)).collect::<Vec<_>>(), "cursor": null }));
        }
    }
}

async fn get_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = visible_email(&ctx, db, &place, s(&input, "id")).await?;
    let mut out = email_shown(hides_email(&ctx, &place).await?, &row);
    out["events"] = json!(events_of(db, &place, s(&row, "id")).await?);
    Ok(out)
}

async fn events_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = visible_email(&ctx, db, &place, s(&input, "emailId")).await?;
    let tracked = |on: bool| if on { "tracked" } else { "not-tracked" };
    Ok(json!({ "events": events_of(db, &place, s(&row, "id")).await?, "tracking": { "opens": tracked(yes(&row, "track_opens")), "clicks": tracked(yes(&row, "track_clicks")) } }))
}

fn kept_fact(r: &Value, key: &str) -> bool {
    r.get("kept_facts").and_then(|k| k.get(key)) == Some(&Value::Bool(true))
}

fn ids_of(input: &Value, key: &str) -> Vec<String> {
    list(input, key)
}

async fn summary_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let results = seen_results(&ctx, db, &place, &ids_of(&input, "bulkJobIds")).await?;
    let count = |test: &dyn Fn(&Value) -> bool| results.iter().filter(|r| test(r)).count();
    let ids: Vec<String> = results.iter().map(|r| s(r, "id").to_owned()).collect();
    let (sub, acc) = p(&place);
    let clicks = rows(
        db,
        "SELECT e.email_id, e.url, bool_or(NOT e.automated) AS human, bool_or(e.automated) AS machine FROM email_events e
          WHERE e.sub_account_id = $1 AND e.account_id = $2 AND e.type = 'clicked' AND e.url IS NOT NULL AND e.email_id = ANY ($3::uuid[])
          GROUP BY e.email_id, e.url",
        &[sub, acc, Param::array(&ids)],
    )
    .await?;
    let mut per_email: Vec<((String, String), (String, bool, bool))> = Vec::new();
    let mut click_on = |email_id: &str, url: &str, human: bool, machine: bool| {
        let key = (email_id.to_owned(), url.to_owned());
        match per_email.iter_mut().find(|(k, _)| *k == key) {
            Some((_, was)) => *was = (url.to_owned(), human || was.1, machine || was.2),
            None => per_email.push((key, (url.to_owned(), human, machine))),
        }
    };
    for c in clicks {
        let c = c.to_json();
        click_on(s(&c, "email_id"), &link_of(s(&c, "url")), yes(&c, "human"), yes(&c, "machine"));
    }
    for r in &results {
        if let Some(links) = r.get("kept_facts").and_then(|k| k.get("links")).and_then(Value::as_object) {
            for (url, link) in links {
                click_on(s(r, "id"), &link_of(url), link.get("human") == Some(&Value::Bool(true)), link.get("machine") == Some(&Value::Bool(true)));
            }
        }
    }
    let mut links: Vec<(String, i64, i64)> = Vec::new();
    for (_, (url, human, machine)) in &per_email {
        let at = match links.iter().position(|l| l.0 == *url) {
            Some(at) => at,
            None => {
                links.push((url.clone(), 0, 0));
                links.len() - 1
            }
        };
        let link = &mut links[at];
        if *human {
            link.1 += 1;
        } else if *machine {
            link.2 += 1;
        }
    }
    let delivered = |r: &Value| yes(r, "delivered") || kept_fact(r, "delivered");
    let human_open = |r: &Value| yes(r, "human_open") || kept_fact(r, "humanOpen");
    let human_click = |r: &Value| yes(r, "human_click") || kept_fact(r, "humanClick");
    let total_of = |key: &str, once: &dyn Fn(&Value) -> bool| -> i64 { results.iter().map(|r| r.get(key).and_then(Value::as_i64).unwrap_or(0).max(i64::from(once(r)))).sum() };
    links.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| locale_compare(&a.0, &b.0)));
    Ok(json!({
        "emails": results.len(),
        "sent": count(&|r| yes(r, "went")),
        "delivered": count(&delivered),
        "opened": count(&human_open),
        "clicked": count(&human_click),
        "opens": { "unique": count(&human_open), "total": total_of("human_opens", &human_open) },
        "clicks": { "unique": count(&human_click), "total": total_of("human_clicks", &human_click) },
        "bounced": count(&|r| yes(r, "bounced")),
        "bounces": { "hard": count(&|r| yes(r, "hard_bounced")), "soft": count(&|r| yes(r, "soft_bounced")) },
        "unsubscribed": count(&|r| yes(r, "unsubscribed")),
        "complained": count(&|r| yes(r, "complained")),
        "machineOpens": count(&|r| (yes(r, "machine_open") || kept_fact(r, "machineOpen")) && !human_open(r)),
        "machineClicks": count(&|r| (yes(r, "machine_click") || kept_fact(r, "machineClick")) && !human_click(r)),
        "openTracking": results.iter().any(|r| yes(r, "track_opens")),
        "clickTracking": results.iter().any(|r| yes(r, "track_clicks")),
        "deliveredOpenTracked": count(&|r| delivered(r) && yes(r, "track_opens")),
        "deliveredClickTracked": count(&|r| delivered(r) && yes(r, "track_clicks")),
        "expired": results.iter().any(|r| yes(r, "events_purged")),
        "links": links.iter().map(|(url, c, m)| json!({ "url": url, "clicks": c, "machineClicks": m })).collect::<Vec<_>>(),
    }))
}

async fn recipients_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let event = s(&input, "event");
    let url = opt(&input, "url");
    if url.is_some() && event != "clicked" {
        return Err(invalid("url", "Only clicks are on a link.").into());
    }
    let results = seen_results(&ctx, db, &place, &ids_of(&input, "bulkJobIds")).await?;
    let chosen: Vec<&Value> = match (event, url) {
        ("clicked", Some(url)) => {
            let ids: Vec<String> = results.iter().map(|r| s(r, "id").to_owned()).collect();
            let (sub, acc) = p(&place);
            let on = rows(
                db,
                "SELECT DISTINCT email_id, url FROM email_events WHERE sub_account_id = $1 AND account_id = $2 AND type = 'clicked' AND NOT automated AND url IS NOT NULL AND email_id = ANY ($3::uuid[])",
                &[sub, acc, Param::array(&ids)],
            )
            .await?;
            let on: HashSet<String> = on.into_iter().filter(|r| link_of(&r.string("url")) == link_of(url)).map(|r| r.string("email_id")).collect();
            results.iter().filter(|r| on.contains(s(r, "id"))).collect()
        }
        ("not-opened", _) => {
            let read = |r: &Value| yes(r, "human_open") || kept_fact(r, "humanOpen") || yes(r, "human_click") || kept_fact(r, "humanClick");
            let on_its_way = |r: &Value| yes(r, "underway") && !yes(r, "delivered") && !yes(r, "bounced");
            let left_out: HashSet<&str> = results.iter().filter(|r| read(r) || on_its_way(r)).filter_map(|r| opt(r, "contact_id")).collect();
            results.iter().filter(|r| yes(r, "delivered") && yes(r, "track_opens") && opt(r, "contact_id").is_some_and(|c| !left_out.contains(c))).collect()
        }
        _ => results
            .iter()
            .filter(|r| match event {
                "opened" => yes(r, "human_open"),
                "clicked" => yes(r, "human_click"),
                "bounced" => yes(r, "bounced"),
                _ => yes(r, "unsubscribed"),
            })
            .collect(),
    };
    let mut contact_ids: Vec<String> = Vec::new();
    for r in chosen {
        if let Some(c) = opt(r, "contact_id") {
            if !contact_ids.iter().any(|x| x == c) {
                contact_ids.push(c.to_owned());
            }
        }
    }
    Ok(json!({ "contactIds": contact_ids, "expired": results.iter().any(|r| yes(r, "events_purged")) }))
}

async fn went_out_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let (sub, acc) = p(&place);
    let found = one(
        db_of(&ctx)?,
        "SELECT EXISTS (SELECT 1 FROM email_messages WHERE sub_account_id = $1 AND account_id = $2 AND bulk_job_id = ANY ($3::uuid[])
            AND (status IN ('sent', 'delivered', 'bounced', 'complained') OR sent_at IS NOT NULL)) AS went,
          EXISTS (SELECT 1 FROM email_messages WHERE sub_account_id = $1 AND account_id = $2 AND bulk_job_id = ANY ($3::uuid[])
            AND status IN ('queued', 'held') AND sent_at IS NULL) AS waiting",
        &[sub, acc, Param::array(&ids_of(&input, "bulkJobIds"))],
    )
    .await?
    .map(|r| r.to_json());
    Ok(json!({ "wentOut": found.as_ref().is_some_and(|f| yes(f, "went")), "waiting": found.as_ref().is_some_and(|f| yes(f, "waiting")) }))
}

fn view() -> Permission {
    Permission { module: "email", action: RoleAction::View }
}

pub fn log_tools() -> Vec<Tool> {
    let mut list_input = vec![
        ("q", z::string().optional()),
        ("recipient", z::string().optional()),
        ("sender", z::string().optional()),
        ("status", list_param(email_status()).optional()),
        ("sentAfter", instant().optional()),
        ("sentBefore", instant().optional()),
    ];
    list_input.extend(page_input());
    let list_tool = record_tool(Tool {
        name: "email-logs.list",
        title: "Search the email log",
        description: "Searches the emails of the Sub-account, newest first: by recipient, sender or subject (q), status and when they were sent. Only emails the caller may see come back.",
        input: madops_base::kit::list_query::with_query(z::object(list_input), "q"),
        output: page("emails", email_record()),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        examples: vec![json!({ "status": ["bounced"], "limit": 50 })],
        handler: madops_base::kit::list_query::query_as("q", handler(list_handler)),
        ..Tool::default()
    });
    let get_tool = record_tool(Tool {
        name: "email-logs.get",
        title: "Read one email's log",
        description: "Reads one email: who it went to and from, its status and why, its provider id, and every event the provider reported.",
        input: z::object([("id", id())]),
        output: email_record().extend([("events", z::array(email_event()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(get_handler),
        ..Tool::default()
    });
    let events_tool = record_tool(Tool {
        name: "email-events.list",
        title: "List an email's events",
        description: "Lists what the provider reported about one email: accepted, delivered, deferred, bounced, complained, unsubscribed, opened and clicked, each with its time. Opens and clicks by security scanners are marked automated.",
        input: z::object([("emailId", id())]),
        output: z::object([
            ("events", z::array(email_event())),
            ("tracking", z::object([("opens", z::enumeration(&["tracked", "not-tracked"])), ("clicks", z::enumeration(&["tracked", "not-tracked"]))])),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        examples: vec![json!({ "emailId": EXAMPLE_ID })],
        handler: handler(events_handler),
        ..Tool::default()
    });
    let int = || z::number().int();
    let summary_tool = record_tool(Tool {
        name: "email-logs.summary",
        title: "Read a bulk send's email results",
        description: "What the emails of one or more bulk sends (records.bulk.start's jobs, such as an email Campaign's) came to, counted per email: delivered, opened, clicked, bounced, unsubscribed and complained, opens and clicks by people apart from those a machine made (a mail scanner or privacy proxy), and each link's clicks. opened and clicked count each email once (unique); opens and clicks give unique and total (every open and click a person made, so one email opened three times counts three). openTracking and clickTracking say whether any of them was tracked, so an untracked figure reads as not tracked rather than 0; deliveredOpenTracked and deliveredClickTracked are the delivered emails each was tracked for, which open and click rates are taken over. Only emails to Contacts the caller may see count.",
        input: z::object([("bulkJobIds", list_param(id()))]),
        output: z::object([
            ("emails", int().describe("The emails the sends made for their recipients, whether each went or not (blocked, held, failed and cancelled ones too).")),
            ("sent", int().describe("Emails that went to the receiving server (not blocked, held, failed or cancelled), as email-logs.stats counts them: what delivery and bounce rates are taken of.")),
            ("delivered", int()),
            ("opened", int()),
            ("clicked", int()),
            ("opens", z::object([("unique", int()), ("total", int())]).describe("People's opens: unique (emails opened at least once, as opened) and total (every open; short when expired).")),
            ("clicks", z::object([("unique", int()), ("total", int())]).describe("People's clicks: unique (emails clicked at least once, as clicked) and total (every click on any link; short when expired).")),
            ("bounced", int()),
            ("bounces", z::object([("hard", int()), ("soft", int())]).describe("The bounced emails apart: hard (the address does not exist, or refuses for good) and soft (a full mailbox, a busy server; never delivered after).")),
            ("unsubscribed", int()),
            ("complained", int()),
            ("machineOpens", int()),
            ("machineClicks", int()),
            ("openTracking", z::boolean()),
            ("clickTracking", z::boolean()),
            ("deliveredOpenTracked", int().describe("Delivered emails sent with open tracking on: what an open rate is taken of, so an email whose opens could not be seen never counts as unopened.")),
            ("deliveredClickTracked", int().describe("Delivered emails sent with click tracking on: what a click rate is taken of.")),
            ("expired", z::boolean()),
            ("links", z::array(z::object([("url", z::string()), ("clicks", int()), ("machineClicks", int())]))),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        examples: vec![json!({ "bulkJobIds": [EXAMPLE_ID] })],
        handler: handler(summary_handler),
        ..Tool::default()
    });
    let recipients_tool = record_tool(Tool {
        name: "email-logs.recipients",
        title: "Who a bulk send's emails reached",
        description: "The Contacts of one or more bulk sends' emails who opened, clicked (a link, when url names it), bounced or unsubscribed, or who were delivered one and never opened or clicked any of them (not-opened; one with another of these emails still on its way is left out), for a follow-up such as sending again to those who did not open. Opens and clicks a machine made do not count. expired says some emails' opens and clicks were removed by the retention run, so the answer is short. Only Contacts the caller may see.",
        input: z::object([
            ("bulkJobIds", list_param(id())),
            ("event", z::enumeration(&["opened", "clicked", "bounced", "unsubscribed", "not-opened"])),
            ("url", z::string().max(4_000).optional()),
        ]),
        output: z::object([("contactIds", z::array(id())), ("expired", z::boolean())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        examples: vec![json!({ "bulkJobIds": [EXAMPLE_ID], "event": "not-opened" })],
        handler: handler(recipients_handler),
        ..Tool::default()
    });
    let went_out_tool = record_tool(Tool {
        name: "email-logs.went-out",
        title: "Read whether any email of bulk sends went out or waits to go",
        description: "Use this to tell, inside an email Campaign's delete, whether any email of its bulk sends (records.bulk.start's jobs) ever went to the provider (wentOut: sent, delivered, bounced or complained) and whether any still waits to go (waiting: queued for the provider, scheduled, or held until sending resumes or a person approves), whoever it went to. It names no email, Contact or count, and is never called on its own.",
        input: z::object([("bulkJobIds", z::array(id()).min(1).max(50))]),
        output: z::object([("wentOut", z::boolean()), ("waiting", z::boolean())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        nested_in: Some(vec!["email-campaigns.delete", "email-campaigns.cancel"]),
        examples: vec![json!({ "bulkJobIds": [EXAMPLE_ID] })],
        handler: handler(went_out_handler),
        ..Tool::default()
    });
    vec![list_tool, get_tool, events_tool, summary_tool, recipients_tool, went_out_tool]
}

pub fn suppression_out(row: &Value, now: i64, own: bool) -> Value {
    let expires = opt(row, "expires_at");
    let expired = expires.and_then(madops_base::js::date_parse).is_some_and(|ms| ms <= now);
    let cleared = row.get("cleared_at").filter(|v| !v.is_null());
    json!({
        "id": row.get("id"),
        "address": row.get("address"),
        "scope": row.get("scope"),
        "reason": row.get("reason"),
        "bounceKind": row.get("bounce_kind").cloned().unwrap_or(Value::Null),
        "at": row.get("at"),
        "expiresAt": expires,
        "expired": expired,
        "clearable": own && s(row, "scope") == "sending-business" && s(row, "reason") == "bounce" && cleared.is_none(),
        "clearedAt": cleared.cloned().unwrap_or(Value::Null),
    })
}

async fn suppressions_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = ctx.now();
    let hides = hides_email(&ctx, &place).await?;
    if hides && input.get("address").is_some() {
        return Err(invalid("address", "Your Role hides Contacts' email addresses, so this list cannot be searched by address.").into());
    }
    let mut addresses: Option<Vec<String>> = opt(&input, "address").map(|a| vec![address_key(a)]);
    if let Some(contact_id) = opt(&input, "contactId") {
        let contact = contact_of(&ctx, contact_id).await?.ok_or_else(not_found)?;
        let mut theirs: Vec<String> = Vec::new();
        let mut candidates: Vec<&Value> = vec![contact.get("email").unwrap_or(&Value::Null)];
        if let Some(emails) = contact.get("emails").and_then(Value::as_array) {
            candidates.extend(emails.iter().map(|e| e.get("value").unwrap_or(&Value::Null)));
        }
        for c in candidates.into_iter().filter_map(Value::as_str) {
            let key = address_key(c);
            if !theirs.contains(&key) {
                theirs.push(key);
            }
        }
        addresses = Some(match addresses {
            None => theirs,
            Some(given) => given.into_iter().filter(|a| theirs.contains(a)).collect(),
        });
    }
    let (sub, acc) = p(&place);
    let own = rows(
        db,
        "SELECT * FROM email_suppressions WHERE sub_account_id = $1 AND account_id = $2 AND reason <> 'unsubscribe' AND ($3::text[] IS NULL OR address = ANY ($3)) ORDER BY at DESC, id",
        &[sub, acc, addresses.as_ref().map_or(Param::Null, |a| Param::array(a))],
    )
    .await?;
    let mut out: Vec<Value> = own.into_iter().map(|r| suppression_out(&r.to_json(), now, true)).collect();
    if let Some(addresses) = addresses.as_ref().filter(|a| !a.is_empty()) {
        let platform = rows(db, "SELECT * FROM email_platform_suppressions($1::text[])", &[Param::array(addresses)]).await?;
        for p in platform {
            let mut p = p.to_json();
            if out.iter().any(|o| o.get("id") == p.get("id")) {
                continue;
            }
            p["scope"] = json!("platform");
            p["reason"] = json!("bounce");
            p["cleared_at"] = Value::Null;
            out.push(suppression_out(&p, now, false));
        }
    }
    let mut ask = json!({});
    if let Some(addresses) = &addresses {
        ask["addresses"] = json!(addresses);
    }
    let opt_outs = match call_tool(&ctx, "consent.email-opt-outs.list", ask, None).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) => return Err(pass_up(error)),
    };
    out.extend(opt_outs["optOuts"].as_array().into_iter().flatten().filter(|o| s(o, "method") != "complaint").map(|o| {
        suppression_out(&json!({ "id": o["id"], "address": o["address"], "scope": "sending-business", "reason": "unsubscribe", "at": o["at"] }), now, true)
    }));
    let with_expired = input.get("includeExpired").and_then(Value::as_bool).unwrap_or(addresses.is_some());
    let mut shown: Vec<Value> = out.into_iter().filter(|s| with_expired || !yes(s, "expired")).collect();
    shown.sort_by(|a, b| madops_base::json::js_cmp(s(b, "at"), s(a, "at")));
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(50);
    let offset = offset_of(opt(&input, "cursor"));
    let len = shown.len() as i64;
    let mut page: Vec<Value> = shown.into_iter().skip(offset as usize).take(limit.max(0) as usize).collect();
    for one in page.iter_mut().filter(|_| hides) {
        one["address"] = json!(HIDDEN_ADDRESS);
    }
    Ok(json!({ "suppressions": page, "cursor": if len > offset + limit { json!((offset + limit).to_string()) } else { Value::Null } }))
}

async fn suppressions_clear(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = load_row(db, &place, &SUPPRESSION, s(&input, "id"), true).await?.ok_or_else(not_found)?.to_json();
    match s(&before, "reason") {
        "complaint" => return Err(invalid("id", "A spam complaint cannot be cleared: the person said they do not want this email.").into()),
        "bounce" => {}
        _ => return Err(invalid("id", "Undo the opt-out on the Contact, or let them subscribe again from the preferences link in an email.").into()),
    }
    if s(&before, "scope") != "sending-business" {
        return Err(invalid("id", "The mailbox does not exist, so this cannot be cleared here.").into());
    }
    if !before.get("cleared_at").is_none_or(Value::is_null) {
        return Ok(kept(&ctx, suppression_out(&before, ctx.now(), true)));
    }
    db.query(
        "UPDATE email_suppressions SET cleared_at = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), s(&before, "id"), iso_ms(ctx.now()).as_str()],
    )
    .await?;
    let after = load_row(db, &place, &SUPPRESSION, s(&before, "id"), false).await?.ok_or_else(|| Error::other("the suppression went missing"))?.to_json();
    log_change_json(&ctx, &SUPPRESSION, Some(&before), &after);
    Ok(suppression_out(&after, ctx.now(), true))
}

async fn suppressions_check(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let given = list(&input, "addresses");
    let mut keys: Vec<String> = Vec::new();
    for a in &given {
        let key = address_key(a);
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    let now = ctx.now();
    let mut hit: HashSet<String> = HashSet::new();
    for r in rows(db, "SELECT address, expires_at FROM email_platform_suppressions($1::text[])", &[Param::array(&keys)]).await? {
        let r = r.to_json();
        match opt(&r, "expires_at") {
            None => {
                hit.insert(s(&r, "address").to_owned());
            }
            Some(at) if madops_base::js::date_parse(at).is_some_and(|ms| ms > now) => {
                hit.insert(s(&r, "address").to_owned());
            }
            _ => {}
        }
    }
    Ok(json!({ "suppressed": given.iter().filter(|a| hit.contains(&address_key(a))).collect::<Vec<_>>() }))
}

pub fn suppression_tools() -> Vec<Tool> {
    let mut list_input = vec![("address", z::string().optional()), ("contactId", id().optional()), ("includeExpired", z::query_boolean().optional())];
    list_input.extend(page_input());
    let list_tool = record_tool(Tool {
        name: "email-suppressions.list",
        title: "List suppressed addresses",
        description: "Lists the addresses email does not go to: this business's bounces, complaints and unsubscribes, and addresses whose mailbox does not exist (for every Sub-account, for 12 months). Filter by address or by a Contact's addresses; filtered, it shows expired ones too (marked expired), and unfiltered only with includeExpired.",
        input: z::object(list_input),
        output: page("suppressions", suppression()),
        tables: vec![],
        includes: vec!["consent.email-opt-outs.list"],
        action_class: ActionClass::Read,
        permission: view(),
        examples: vec![json!({ "address": "ada@example.com" })],
        handler: handler(suppressions_list),
        ..Tool::default()
    });
    let clear_tool = record_tool(Tool {
        name: "email-suppressions.clear",
        title: "Lift a suppression",
        description: "Lifts one of this business's bounce suppressions, so email goes to the address again. A complaint is never cleared here, nor an unsubscribe (only the person subscribes again), and a mailbox that does not exist is suppressed for every business.",
        input: z::object([("id", id())]),
        output: suppression(),
        tables: vec!["email_suppressions"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "email", action: RoleAction::ManageSettings },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(suppressions_clear),
        ..Tool::default()
    });
    let check_tool = record_tool(Tool {
        name: "email-suppressions.check",
        title: "Check addresses against suppressions",
        description: "The platform's own Account-level sends only (account-emails.send): which of these addresses email must not go to, by the platform's suppressions (a mailbox that does not exist, for every Sub-account). Says only which are suppressed.",
        input: z::object([("addresses", z::array(z::string().trim().min(1).max(320)).min(1).max(100))]),
        output: z::object([("suppressed", z::array(z::string()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        scope: ToolScope::Account,
        principals: vec![PrincipalKind::System],
        permission: view(),
        examples: vec![json!({ "addresses": ["ada@example.com"] })],
        handler: handler(suppressions_check),
        ..Tool::default()
    });
    vec![list_tool, clear_tool, check_tool]
}

const BOUNCE_LIMIT: f64 = 0.05;
const COMPLAINT_LIMIT: f64 = 0.001;
const LEAST_SENT: f64 = 100.0;
const LEAST_BOUNCED: f64 = 10.0;
const LEAST_COMPLAINED: f64 = 3.0;
const WEEK: i64 = 7 * 86_400_000;

pub fn to_fixed_2(x: f64) -> String {
    let exact = format!("{x:.60}");
    if let Some(dot) = exact.find('.') {
        let rest = &exact[dot + 3..];
        if rest.starts_with('5') && rest[1..].bytes().all(|b| b == b'0') {
            return format!("{:.2}", x + 0.005);
        }
    }
    format!("{x:.2}")
}

fn percent(rate: f64) -> String {
    to_fixed_2(rate * 100.0)
}

fn limit_percent(limit: f64) -> String {
    js_number(limit * 100.0)
}

pub struct Health {
    sent: f64,
    delivered: f64,
    bounced: f64,
    complained: f64,
}

impl Health {
    pub async fn of(db: &Db, place: &Place, domain_id: &str, now: i64) -> Result<Self, Error> {
        let (sub, acc) = p(place);
        let counts = one(
            db,
            "SELECT count(*) FILTER (WHERE m.status IN ('sent', 'delivered', 'bounced', 'complained')) AS sent,
              count(*) FILTER (WHERE m.status = 'delivered' OR m.delivered_at IS NOT NULL) AS delivered,
              count(*) FILTER (WHERE m.status = 'bounced' AND coalesce(m.bounce->>'kind', '') <> 'temporary') AS bounced,
              count(*) FILTER (WHERE m.status = 'complained') AS complained
       FROM email_messages m
       WHERE m.sub_account_id = $1 AND m.account_id = $2 AND NOT m.test AND m.via = 'ours' AND m.created_at >= $4
         AND m.from_address IN (SELECT address FROM email_senders WHERE sub_account_id = $1 AND account_id = $2 AND domain_id = $3)
         AND coalesce(m.sent_at, m.created_at) >= coalesce((SELECT max(e.at) FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
              WHERE l.sub_account_id = $1 AND l.account_id = $2 AND l.record_kind = $5 AND l.record_id = $3
                AND l.before->>'marketing_paused_at' IS NOT NULL AND l.after->>'marketing_paused_at' IS NULL), '-infinity')",
            &[sub, acc, Param::from(domain_id), Param::from(iso_ms(now - WEEK)), Param::from(DOMAIN.kind)],
        )
        .await?
        .map(|r| r.to_json());
        let n = |key: &str| counts.as_ref().and_then(|c| opt(c, key)).map_or(0.0, js::number);
        Ok(Self { sent: n("sent"), delivered: n("delivered"), bounced: n("bounced"), complained: n("complained") })
    }

    fn rate(&self, count: f64) -> f64 {
        if self.sent == 0.0 { 0.0 } else { (count / self.sent).min(1.0) }
    }

    pub fn problem(&self) -> Option<String> {
        let over = |count: f64, least: f64, limit: f64| self.sent >= LEAST_SENT && count >= least && self.rate(count) > limit;
        if over(self.complained, LEAST_COMPLAINED, COMPLAINT_LIMIT) {
            return Some(format!(
                "{} of the last {} emails got a spam complaint: {}%, over the {}% limit. Those people get no more marketing email. Write only to people who asked for it, then resume.",
                self.complained, self.sent, percent(self.rate(self.complained)), limit_percent(COMPLAINT_LIMIT)
            ));
        }
        over(self.bounced, LEAST_BOUNCED, BOUNCE_LIMIT).then(|| {
            format!(
                "{} of the last {} emails bounced: {}%, over the {}% limit. Those addresses get no more email. Check the rest of your list with Email validation, then resume.",
                self.bounced, self.sent, percent(self.rate(self.bounced)), limit_percent(BOUNCE_LIMIT)
            )
        })
    }
}

async fn health_of(db: &Db, place: &Place, now: i64) -> Result<Vec<Value>, Error> {
    let (sub, acc) = p(place);
    let domains = rows(db, "SELECT * FROM email_domains WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL ORDER BY created_at, id", &[sub, acc]).await?;
    let mut out = Vec::new();
    for d in domains {
        let d = d.to_json();
        let health = Health::of(db, place, s(&d, "id"), now).await?;
        out.push(json!({
            "domainId": d.get("id"),
            "domain": d.get("domain"),
            "sent": health.sent as i64,
            "deliveryRate": madops_base::json::num(health.rate(health.delivered)),
            "bounceRate": madops_base::json::num(health.rate(health.bounced)),
            "complaintRate": madops_base::json::num(health.rate(health.complained)),
            "limits": { "bounceRate": BOUNCE_LIMIT, "complaintRate": COMPLAINT_LIMIT },
            "marketing": if d.get("marketing_paused_at").is_none_or(Value::is_null) { "active" } else { "paused" },
            "pausedReason": d.get("paused_reason").cloned().unwrap_or(Value::Null),
        }));
    }
    Ok(out)
}

async fn health_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = ctx.now();
    let domains = health_of(db, &place, now).await?;
    let oldest = one(db, "SELECT min(verified_at) AS at FROM email_domains WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL", params![place.sub_account_id.as_str(), place.account_id.as_str()])
        .await?
        .and_then(|r| r.ms("at"));
    let total: i64 = domains.iter().map(|d| d.get("sent").and_then(Value::as_i64).unwrap_or(0)).sum();
    let established = oldest.is_some_and(|at| now - at > 30 * 86_400_000) && total >= 1000;
    Ok(json!({ "domains": domains, "pool": if established { "established" } else { "new" } }))
}

async fn health_resume(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = ctx.now();
    let health = health_of(db, &place, now).await?;
    let wanted = opt(&input, "domainId");
    let paused: Vec<&Value> = health.iter().filter(|d| s(d, "marketing") == "paused" && wanted.is_none_or(|w| opt(d, "domainId") == Some(w))).collect();
    if let Some(w) = wanted {
        if !health.iter().any(|d| opt(d, "domainId") == Some(w)) {
            return Err(not_found().into());
        }
    }
    if paused.is_empty() {
        return Ok(kept(&ctx, json!({ "domains": health })));
    }
    for d in paused {
        let Some(domain_id) = opt(d, "domainId") else { continue };
        let Some(before) = load_row(db, &place, &DOMAIN, domain_id, true).await? else { continue };
        db.query(
            "UPDATE email_domains SET marketing_paused_at = NULL, paused_reason = NULL, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), domain_id],
        )
        .await?;
        if let Some(after) = load_row(db, &place, &DOMAIN, domain_id, false).await? {
            log_change_json(&ctx, &DOMAIN, Some(&before.to_json()), &after.to_json());
        }
        marketing_resumed(&ctx, domain_id);
        report_sender_resumed(db, "email", domain_id).await?;
    }
    Ok(json!({ "domains": health_of(db, &place, now).await? }))
}

pub fn health_tools() -> Vec<Tool> {
    let get_tool = record_tool(Tool {
        name: "email-health.get",
        title: "Read sending health",
        description: "Reads each sending domain's last 7 days: emails sent, delivery, bounce and complaint rates against their limits, and whether its marketing email is paused. Tests are not counted. After a resume they count from the resume. Marketing email pauses when a rate is over its limit on at least 100 emails, with at least 10 bounces or 3 complaints.",
        input: z::object([]),
        output: z::object([("domains", z::array(domain_health())), ("pool", z::enumeration(&["new", "established"]))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        examples: vec![json!({})],
        handler: handler(health_get),
        ..Tool::default()
    });
    let resume_tool = record_tool(Tool {
        name: "email-health.resume",
        title: "Resume marketing email",
        description: "Resumes marketing email that sending health paused, for one domain or all. Resume once the cause is fixed: the rates then count only new email, and it pauses again if that does the same.",
        input: z::object([("domainId", id().optional())]),
        output: z::object([("domains", z::array(domain_health()))]),
        tables: vec!["email_domains"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "email", action: RoleAction::ManageSettings },
        examples: vec![json!({})],
        handler: handler(health_resume),
        ..Tool::default()
    });
    vec![get_tool, resume_tool]
}
