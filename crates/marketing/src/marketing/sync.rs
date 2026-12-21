// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};

use madops_base::context::{BusinessEventInput, Ctx, OutsideAgain, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, db_of, place_of, record_tool};
use madops_base::secrets::secrets;
use madops_base::seams::engine::{DueEvent, due_event, take_due};
use madops_base::shared::merge_fields::{MergeGrammar, merge_field_uses};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::marketing::accounts::{SYNC_TOOL, account_revoked, keep_account_sync};
use crate::marketing::common::{CAMPAIGN, MARKETING, SOCIAL_TOKEN, SocialNets, TARGET, comment_failed_key, content_of, networks_of, version_for};
use crate::marketing::dispatch::{roll_up, target_failed};
use crate::marketing::forget::{forget_stale, plan_forget};
use crate::marketing::post_values::post_field;
use crate::objects::{Row, change_row, js_space, field, id_of, insert_row, iso_or_null, log_change, number, obj, row_of, rows_of, same_stored, text};
use crate::outside::{again, answer_of, outside};
use crate::providers::Net;

fn place_params(place: &Place) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}

fn figures_changed(ctx: &Ctx, post_id: &str, account: &Row, published_at: &Value, figures: &Value) {
    ctx.activity.event(BusinessEventInput::new(
        "marketing.social-post.figures",
        obj(vec![
            ("postId", json!(post_id)),
            ("accountId", json!(id_of(account))),
            ("network", json!(text(field(account, "network")))),
            ("publishedAt", published_at.clone()),
            ("figures", if figures.is_object() { figures.clone() } else { json!({}) }),
        ]),
    ));
}

async fn comment_failed(ctx: &Ctx, account: &Row, nets: &SocialNets, target: &Row, reason: &str) -> Result<(), Error> {
    let campaign_id = text(field(target, "campaign_id"));
    let label = match nets.get(&text(field(account, "network"))).await? {
        Some(n) => n.label(),
        None => "the network".to_owned(),
    };
    let url = match field(target, "url") {
        Value::String(s) if !s.is_empty() => json!(s),
        _ => Value::Null,
    };
    let account_id = id_of(account);
    ctx.activity.event(BusinessEventInput::new(
        "marketing.social-post.comment-failed",
        obj(vec![
            ("postId", json!(campaign_id)),
            ("accountId", json!(account_id)),
            ("reason", json!(reason)),
            (
                "attention",
                json!({
                    "key": comment_failed_key(&campaign_id, &account_id),
                    "kind": "social-comment-failed",
                    "title": format!("The first comment did not post on {}", text(field(account, "name"))),
                    "detail": format!("{reason} The post itself is live; add the comment on {label}."),
                    "about": { "kind": CAMPAIGN.kind, "id": campaign_id },
                    "fix": { "label": "Open the post", "tool": null, "input": null, "url": url },
                    "right": { "module": MARKETING, "action": "publish" },
                }),
            ),
        ]),
    ));
    Ok(())
}

#[derive(Clone)]
pub struct PostsAsk {
    pub account_id: String,
    pub network: Net,
    pub token: String,
    pub ref_: String,
    pub since: Option<String>,
}

pub async fn posts_ask(db: &Db, nets: &SocialNets, account: &Row) -> Result<Option<PostsAsk>, Error> {
    let Some(network) = nets.get(&text(field(account, "network"))).await? else { return Ok(None) };
    let Value::String(secret_id) = field(account, "token_secret_id") else { return Ok(None) };
    if field(account, "status").as_str() != Some("connected") {
        return Ok(None);
    }
    let Some(token) = secrets::get(db, secret_id, SOCIAL_TOKEN).await? else { return Ok(None) };
    let oldest = db
        .query(
            "SELECT min(t.published_at) AS at FROM campaign_targets t
      WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.social_account_id = $3 AND t.external_id IS NOT NULL
        AND (t.status = 'published' OR (t.status = 'removed' AND EXISTS (
          SELECT 1 FROM campaigns c WHERE c.sub_account_id = t.sub_account_id AND c.account_id = t.account_id AND c.id = t.campaign_id
            AND c.outside AND c.deleted_at IS NULL)))",
            &[Param::from_value(field(account, "sub_account_id")), Param::from_value(field(account, "account_id")), Param::from(id_of(account).as_str())],
        )
        .await?
        .first()
        .map(row_of);
    let since = oldest.as_ref().and_then(|r| iso_or_null(field(r, "at")));
    Ok(Some(PostsAsk { account_id: id_of(account), network, token, ref_: text(field(account, "external_ref")), since }))
}

pub async fn read_posts(asks: Vec<PostsAsk>) -> Result<Value, Error> {
    let mut out = Map::new();
    for a in asks {
        let answer = answer_of(a.network.call_some("posts", vec![Some(json!(a.token)), Some(json!(a.ref_)), a.since.clone().map(Value::String)])).await;
        out.insert(a.account_id.clone(), answer.value());
    }
    Ok(Value::Object(out))
}

#[derive(Default, Clone, Copy)]
pub struct Synced {
    pub captured: i64,
    pub updated: i64,
    pub removed: i64,
    pub revoked: bool,
}

enum AsSent {
    Exact(String),
    Parts(Vec<String>, String),
}

impl AsSent {
    fn of(words: &str) -> Self {
        if !words.contains("{{") {
            return Self::Exact(words.to_owned());
        }
        let mut parts: Vec<String> = Vec::new();
        let mut from = 0;
        for u in merge_field_uses(words, MergeGrammar::default()) {
            if !post_field(&u.field) {
                continue;
            }
            parts.push(words[from..u.index].to_owned());
            from = u.index + u.whole.len();
        }
        parts.push(words[from..].to_owned());
        if parts.len() == 1 || parts.concat().chars().filter(|c| !js_space(*c)).count() < 12 {
            return Self::Exact(words.to_owned());
        }
        Self::Parts(parts, words.to_owned())
    }

    fn matches(&self, said: &str) -> bool {
        match self {
            Self::Exact(words) => said == words,
            Self::Parts(parts, words) => {
                if said == words {
                    return true;
                }
                let first = parts.first().map_or("", String::as_str);
                let last = parts.last().map_or("", String::as_str);
                if said.len() < first.len() + last.len() || !said.starts_with(first) || !said.ends_with(last) {
                    return false;
                }
                let end = said.len() - last.len();
                let mut at = first.len();
                for middle in &parts[1..parts.len() - 1] {
                    let Some(found) = said.get(at..).and_then(|rest| rest.find(middle.as_str())).map(|i| i + at) else { return false };
                    if found + middle.len() > end {
                        return false;
                    }
                    at = found + middle.len();
                }
                true
            }
        }
    }
}

fn time_of(value: &Value) -> Option<i64> {
    iso_or_null(value).and_then(|at| madops_base::js::date_parse(&at))
}

pub async fn sync_account(ctx: &Ctx, db: &Db, place: &Place, nets: &SocialNets, account: &Row, answer: Option<&Value>, forget: bool) -> Result<Synced, Error> {
    let zero = Synced::default();
    let Some(answer) = answer else { return Ok(zero) };
    if field(account, "status").as_str() != Some("connected") {
        return Ok(zero);
    }
    if !madops_base::js::truthy(answer.get("ok").unwrap_or(&Value::Null)) {
        if madops_base::js::truthy(answer.get("revoked").unwrap_or(&Value::Null)) {
            account_revoked(ctx, db, place, nets, account, &text(answer.get("reason").unwrap_or(&Value::Null))).await?;
            return Ok(Synced { revoked: true, ..zero });
        }
        return Ok(zero);
    }
    let read_to: Option<Option<i64>> = match answer.get("readTo") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_str().and_then(madops_base::js::date_parse)),
    };
    let read = |published_at: &Value| -> bool {
        match read_to {
            None => true,
            Some(None) => false,
            Some(Some(to)) => time_of(published_at).is_some_and(|at| at >= to),
        }
    };
    let account_id = id_of(account);
    let mut params = place_params(place);
    params.push(Param::from(account_id.as_str()));
    let mut targets = rows_of(&db.query("SELECT * FROM campaign_targets WHERE sub_account_id = $1 AND account_id = $2 AND social_account_id = $3 AND external_id IS NOT NULL FOR UPDATE", &params).await?);
    let captured = rows_of(&db.query("SELECT * FROM campaigns WHERE sub_account_id = $1 AND account_id = $2 AND outside AND $3 = ANY (account_ids) FOR UPDATE", &params).await?);
    let mut captured_by_external: HashMap<String, usize> = HashMap::new();
    for (i, c) in captured.iter().enumerate() {
        captured_by_external.insert(text(field(c, "external_id")), i);
    }
    let captured_ids: HashSet<String> = captured.iter().map(id_of).collect();
    let ours: Vec<usize> = (0..targets.len()).filter(|i| !captured_ids.contains(&text(field(&targets[*i], "campaign_id")))).collect();
    let mut target_by_campaign: HashMap<String, usize> = HashMap::new();
    for (i, t) in targets.iter().enumerate() {
        target_by_campaign.insert(text(field(t, "campaign_id")), i);
    }
    let in_flight = rows_of(
        &db.query(
            "SELECT c.content, t.campaign_id, t.social_account_id FROM campaign_targets t JOIN campaigns c ON c.sub_account_id = t.sub_account_id AND c.account_id = t.account_id AND c.id = t.campaign_id
      WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.social_account_id = $3 AND t.status IN ('queued', 'unknown')",
            &params,
        )
        .await?,
    );
    let our_texts: Vec<AsSent> = in_flight
        .iter()
        .map(|f| {
            let row = obj(vec![("id", field(f, "campaign_id").clone()), ("version", json!(1)), ("content", field(f, "content").clone())]);
            AsSent::of(&text(version_for(&content_of(&row), &text(field(f, "social_account_id")), true).get("text").unwrap_or(&Value::Null)))
        })
        .collect();
    let mut seen: Vec<String> = Vec::new();
    let mut out = zero;
    let network = nets.get(&text(field(account, "network"))).await?;
    let keeps = network.as_ref().is_some_and(|n| !n.fact("keeps").is_null());
    let account_ref = text(field(account, "external_ref"));
    let posts = answer.get("posts").and_then(Value::as_array).cloned().unwrap_or_default();
    for post in &posts {
        let post_id = post.get("id").cloned().unwrap_or(Value::Null);
        let post_text = post.get("text").cloned().unwrap_or(Value::Null);
        let post_url = post.get("url").cloned().unwrap_or(Value::Null);
        let published_at = post.get("publishedAt").cloned().unwrap_or(Value::Null);
        let figures = post.get("figures").cloned().unwrap_or(Value::Null);
        let id_text = text(&post_id);
        if !seen.contains(&id_text) {
            seen.push(id_text.clone());
        }
        let mine = ours.iter().copied().find(|i| *field(&targets[*i], "external_id") == post_id).or_else(|| match post.get("sentAs") {
            None => None,
            Some(sent_as) => ours.iter().copied().find(|i| field(&targets[*i], "external_id") == sent_as),
        });
        if let Some(i) = mine {
            let fallback = match &network {
                Some(n) => Some(n.call("postUrl", vec![json!(account_ref), post_id.clone()]).await?),
                None => None,
            };
            let mine_row = &targets[i];
            let link_changed = *field(mine_row, "external_id") != post_id || fallback.as_ref().is_some_and(|f| field(mine_row, "url") == f && post_url != *f);
            if link_changed {
                let (row, _) = change_row(ctx, db, place, &TARGET, mine_row, &obj(vec![("external_id", post_id.clone()), ("url", post_url.clone())]), true).await?;
                for (k, v) in row {
                    targets[i].insert(k, v);
                }
            }
            let mine_row = &targets[i];
            let held_figures = if field(mine_row, "figures").is_null() { json!({}) } else { field(mine_row, "figures").clone() };
            let figures_differ = !same_stored(&held_figures, &figures);
            if figures_differ {
                let mut p = place_params(place);
                p.push(Param::from(id_of(mine_row).as_str()));
                p.push(Param::json(&figures));
                db.execute("UPDATE campaign_targets SET figures = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &p).await?;
                figures_changed(ctx, &text(field(mine_row, "campaign_id")), account, &published_at, &figures);
            }
            if link_changed || figures_differ {
                out.updated += 1;
            }
            continue;
        }
        let external_id = format!("{account_id}:{id_text}");
        if let Some(&k) = captured_by_external.get(&external_id) {
            let known = &captured[k];
            let known_id = id_of(known);
            let held = match field(known, "content") {
                Value::Object(c) => c.get("text").cloned(),
                _ => None,
            };
            if keeps
                && let Some(Value::String(held)) = &held
                && Value::String(held.clone()) != post_text
            {
                let mut p = place_params(place);
                p.push(Param::from(known_id.as_str()));
                p.push(Param::from_value(&post_text));
                db.execute("UPDATE campaigns SET content = jsonb_set(content, '{text}', to_jsonb($4::text)), updated_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &p).await?;
            }
            let target = target_by_campaign.get(&known_id).map(|i| &targets[*i]);
            let or_empty = |v: &Value| if v.is_null() { json!({}) } else { v.clone() };
            let changed = !same_stored(&or_empty(field(known, "figures")), &figures)
                || field(known, "status").as_str() == Some("removed")
                || target.is_some_and(|t| field(t, "status").as_str() == Some("removed") || !same_stored(&or_empty(field(t, "figures")), &figures));
            if changed {
                let mut p = place_params(place);
                p.push(Param::from(known_id.as_str()));
                p.push(Param::json(&figures));
                db.execute("UPDATE campaigns SET figures = $4, status = 'published' WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &p).await?;
                db.execute("UPDATE campaign_targets SET figures = $4, status = 'published' WHERE sub_account_id = $1 AND account_id = $2 AND campaign_id = $3", &p).await?;
                figures_changed(ctx, &known_id, account, &published_at, &figures);
                out.updated += 1;
            }
            continue;
        }
        if our_texts.iter().any(|m| m.matches(&text(&post_text))) {
            continue;
        }
        let row = insert_row(
            db,
            place,
            &CAMPAIGN,
            &obj(vec![
                ("id", json!(madops_base::ids::new_id())),
                ("type", json!("social")),
                ("status", json!("published")),
                ("scheduled_at", Value::Null),
                ("content", json!({ "text": post_text, "media": [], "link": null, "firstComment": null, "versions": {} })),
                ("account_ids", json!([account_id])),
                ("outside", json!(true)),
                ("external_id", json!(external_id)),
                ("figures", figures.clone()),
                ("published_at", published_at.clone()),
                ("created_by", json!(format!("network:{}", text(field(account, "network"))))),
            ]),
        )
        .await?;
        insert_row(
            db,
            place,
            &TARGET,
            &obj(vec![
                ("id", json!(madops_base::ids::new_id())),
                ("campaign_id", json!(id_of(&row))),
                ("social_account_id", json!(account_id)),
                ("status", json!("published")),
                ("external_id", post_id.clone()),
                ("url", post_url.clone()),
                ("published_at", published_at.clone()),
                ("figures", figures.clone()),
            ]),
        )
        .await?;
        log_change(ctx, &CAMPAIGN, None, &row);
        ctx.activity.event(BusinessEventInput::new("marketing.social-post.captured", obj(vec![("postId", json!(id_of(&row))), ("accountId", json!(account_id))])));
        if figures.as_object().is_some_and(|f| !f.is_empty()) {
            figures_changed(ctx, &id_of(&row), account, &published_at, &figures);
        }
        out.captured += 1;
    }
    let seen_here: HashSet<String> = seen.iter().map(|id| format!("{account_id}:{id}")).collect();
    for c in &captured {
        if field(c, "status").as_str() != Some("removed") && !seen_here.contains(&text(field(c, "external_id"))) && read(field(c, "published_at")) {
            change_row(ctx, db, place, &CAMPAIGN, c, &obj(vec![("status", json!("removed"))]), false).await?;
            if let Some(&i) = target_by_campaign.get(&id_of(c)) {
                change_row(ctx, db, place, &TARGET, &targets[i], &obj(vec![("status", json!("removed"))]), false).await?;
            }
            out.removed += 1;
        }
    }
    for failed in answer.get("failed").and_then(Value::as_array).cloned().unwrap_or_default() {
        let sent_as = failed.get("sentAs").cloned().unwrap_or(Value::Null);
        let Some(i) = ours.iter().copied().find(|i| *field(&targets[*i], "external_id") == sent_as && field(&targets[*i], "status").as_str() == Some("published")) else { continue };
        let reason = text(failed.get("reason").unwrap_or(&Value::Null));
        change_row(ctx, db, place, &TARGET, &targets[i], &obj(vec![("status", json!("failed")), ("reason", json!(reason))]), false).await?;
        let sent_text = text(&sent_as);
        if !seen.contains(&sent_text) {
            seen.push(sent_text);
        }
        let campaign_id = text(field(&targets[i], "campaign_id"));
        target_failed(ctx, Some(account), nets, &campaign_id, &reason, None, false).await?;
        roll_up(ctx, db, place, &campaign_id, true).await?;
    }
    let base = |id: &str| id.split('~').next().unwrap_or(id).to_owned();
    for failed in answer.get("commentsFailed").and_then(Value::as_array).cloned().unwrap_or_default() {
        let post_id = text(failed.get("postId").unwrap_or(&Value::Null));
        let found = ours.iter().copied().find(|i| matches!(field(&targets[*i], "external_id"), Value::String(e) if base(e) == base(&post_id)));
        if let Some(i) = found {
            comment_failed(ctx, account, nets, &targets[i], &text(failed.get("reason").unwrap_or(&Value::Null))).await?;
        }
    }
    for &i in &ours {
        let t = targets[i].clone();
        if field(&t, "status").as_str() == Some("published") && !seen.contains(&text(field(&t, "external_id"))) && read(field(&t, "published_at")) {
            change_row(ctx, db, place, &TARGET, &t, &obj(vec![("status", json!("removed"))]), false).await?;
            let mut p = place_params(place);
            p.push(Param::from_value(field(&t, "campaign_id")));
            let left = db
                .query("SELECT count(*)::int AS n FROM campaign_targets WHERE sub_account_id = $1 AND account_id = $2 AND campaign_id = $3 AND status <> 'removed'", &p)
                .await?
                .first()
                .map(row_of)
                .map_or(0.0, |r| number(field(&r, "n")));
            if left == 0.0 {
                let post = db.query("SELECT * FROM campaigns WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &p).await?.first().map(row_of);
                if let Some(post) = post
                    && field(&post, "outside").as_bool() != Some(true)
                {
                    change_row(ctx, db, place, &CAMPAIGN, &post, &obj(vec![("status", json!("removed"))]), false).await?;
                }
            }
            out.removed += 1;
        }
    }
    if let Some(network) = &network
        && keeps
    {
        if !seen.is_empty() {
            let mut p = place_params(place);
            p.push(Param::from(account_id.as_str()));
            p.push(Param::array(&seen));
            db.execute("UPDATE campaign_targets SET read_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND social_account_id = $3 AND external_id = ANY ($4::text[])", &p).await?;
        }
        if forget {
            forget_stale(ctx, db, place, network, account).await?;
        }
    }
    db.execute("UPDATE social_accounts SET synced_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?;
    Ok(out)
}

async fn due(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let event: DueEvent = serde_json::from_value(input).map_err(|e| Error::other(e.to_string()))?;
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let none = json!({ "accountId": null, "captured": 0, "updated": 0, "removed": 0 });
    let id = {
        let db = db_of(&ctx)?;
        if !take_due(db, &event.event_id).await? {
            return Ok(kept(&ctx, none));
        }
        let id = match event.data.get("accountId") {
            Some(v @ Value::String(s)) if ID.parse(v).is_ok() => s.clone(),
            _ => return Ok(kept(&ctx, none)),
        };
        let mut params = place_params(&place);
        params.push(Param::from(id.as_str()));
        let account = db.query("SELECT * FROM social_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?.first().map(row_of);
        if let Some(a) = &account
            && field(a, "status").as_str() == Some("needs-reconnect")
        {
            let network = nets.get(&text(field(a, "network"))).await?;
            plan_forget(db, &ctx, a, network.as_ref(), "revoked").await?;
        }
        let Some(account) = account.filter(|a| field(a, "status").as_str() == Some("connected")) else { return Ok(kept(&ctx, none)) };
        keep_account_sync(db, &ctx, &id).await?;
        let ask = posts_ask(db, &nets, &account).await?;
        let answer = match ask {
            None => None,
            Some(ask) => outside(&ctx, again(OutsideAgain::Reads), move || read_posts(vec![ask])).await?.get(&id).cloned(),
        };
        (id, answer)
    };
    let (id, answer) = id;
    let tx = db_of(&ctx)?;
    let mut params = place_params(&place);
    params.push(Param::from(id.as_str()));
    let Some(now) = tx.query("SELECT * FROM social_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &params).await?.first().map(row_of) else {
        return Ok(kept(&ctx, none));
    };
    let got = sync_account(&ctx, tx, &place, &nets, &now, answer.as_ref(), true).await?;
    let after = tx.query("SELECT status FROM social_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?.first().map(row_of);
    if after.as_ref().is_some_and(|a| field(a, "status").as_str() == Some("connected")) {
        keep_account_sync(tx, &ctx, &id).await?;
    }
    let out = json!({ "accountId": id, "captured": got.captured, "updated": got.updated, "removed": got.removed });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

pub fn sync_tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: SYNC_TOOL,
        title: "Read a social account's posts again",
        description: "For the platform's timers only: every 15 minutes a connected social account's posts are read again at its network.",
        input: due_event(),
        output: z::object([("accountId", ID.clone().nullable()), ("captured", z::number().int()), ("updated", z::number().int()), ("removed", z::number().int())]),
        tables: vec!["campaigns", "campaign_targets", "social_accounts"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("What the network holds stands; its next read changes it."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MARKETING, action: RoleAction::View },
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: None },
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "social-accounts.sync-due", "recordKind": null, "recordId": null, "data": { "accountId": EXAMPLE_ID }, "activityId": null, "occurredAt": "2027-01-18T09:00:00.000Z" })],
        handler: handler(due),
        ..Tool::default()
    })]
}
