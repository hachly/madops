// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, place_of, record_tool};
use madops_base::seams::engine::{EnqueueSend, LookupResult, awaiting_provider, dispatch_prepared, dispatch_ref, dispatch_settlement, enqueue_send, withdraw_sends};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::visit_source::tagged;
use madops_base::z;
use serde_json::{Value, json};

use crate::marketing::accounts::account_revoked;
use crate::marketing::approval_state::watch_approval;
use crate::marketing::common::{
    CAMPAIGN, MARKETING, SOCIAL_CHANNEL, SOCIAL_MODULE, SocialNets, TARGET, accounts_here, check_post, comment_takers, content_of, kept_sender, networks_of, targets_of, version_for,
};
use crate::marketing::post_values::{POST_VALUE_READS, filled_post};
use crate::objects::{Row, change_row, field, id_of, insert_row, log_change, obj, row_of, rows_of, same_stored, str_list, text};
use crate::providers::Net;

fn place_params(place: &Place) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}

async fn target_row(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<Row>, Error> {
    let mut params = place_params(place);
    params.push(Param::from(id));
    let sql = format!("SELECT * FROM campaign_targets WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {}", if lock { "FOR UPDATE" } else { "" });
    Ok(db.query(&sql, &params).await?.first().map(row_of))
}

fn status_of(row: &Row) -> &str {
    field(row, "status").as_str().unwrap_or_default()
}

fn due_at(post: &Row) -> Option<i64> {
    field(post, "scheduled_at").as_str().and_then(madops_base::js::date_parse)
}

fn goes(post: &Row) -> bool {
    field(post, "deleted_at").is_null() && matches!(status_of(post), "scheduled" | "publishing" | "partly-published") && !matches!(field(post, "approval").as_str(), Some("requested" | "rejected"))
}

pub async fn change_post(ctx: &Ctx, db: &Db, place: &Place, before: &Row, values: &Row) -> Result<(Row, bool), Error> {
    let (row, changed) = change_row(ctx, db, place, &CAMPAIGN, before, values, false).await?;
    follow_post(db, place, Some(before), &row, ctx.now()).await?;
    Ok((row, changed))
}

pub async fn add_post(ctx: &Ctx, db: &Db, place: &Place, values: &Row) -> Result<Row, Error> {
    let row = insert_row(db, place, &CAMPAIGN, values).await?;
    log_change(ctx, &CAMPAIGN, None, &row);
    follow_post(db, place, None, &row, ctx.now()).await?;
    Ok(row)
}

const DECIDES: [&str; 7] = ["content", "account_ids", "scheduled_at", "scheduled_by", "status", "approval", "deleted_at"];

pub async fn follow_post(db: &Db, place: &Place, was: Option<&Row>, post: &Row, now: i64) -> Result<(), Error> {
    if was.is_some_and(|was| DECIDES.iter().all(|c| same_stored(field(was, c), field(post, c)))) {
        return Ok(());
    }
    if field(post, "type").as_str() == Some("social") && field(post, "outside").as_bool() != Some(true) {
        keep_queue(db, place, was, post, now).await?;
    }
    watch_approval(db, post, now).await
}

pub async fn none_leaving(db: &Db, targets: &[Row]) -> Result<(), Error> {
    let queued: Vec<String> = targets.iter().filter(|t| status_of(t) == "queued").map(id_of).collect();
    withdraw_sends(db, SOCIAL_MODULE, &queued).await?;
    if awaiting_provider(db, &queued).await?.is_empty() {
        return Ok(());
    }
    Err(invalid("id", "This post is going out right now. Try again once it shows whether it went.").into())
}

async fn keep_queue(db: &Db, place: &Place, was: Option<&Row>, post: &Row, now: i64) -> Result<(), Error> {
    let targets = targets_of(db, place, &id_of(post), true).await?;
    if was.is_some() {
        none_leaving(db, &targets).await?;
    }
    let on = str_list(field(post, "account_ids"));
    let ended = !field(post, "deleted_at").is_null() || matches!(status_of(post), "cancelled" | "removed");
    let goes = goes(post);
    for target in &targets {
        let off = !on.contains(&text(field(target, "social_account_id")));
        let next = match status_of(target) {
            "pending" | "queued" | "waiting-reconnect" if off || ended => "cancelled",
            "failed" if off => "cancelled",
            "queued" | "waiting-reconnect" if !goes => "pending",
            _ => continue,
        };
        let mut params = place_params(place);
        params.extend([Param::from(id_of(target)), Param::from(next)]);
        db.execute("UPDATE campaign_targets SET status = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?;
    }
    if !goes {
        return Ok(());
    }
    let moved = was.is_some_and(|was| ["scheduled_at", "scheduled_by"].iter().any(|c| !same_stored(field(was, c), field(post, c))));
    let after = ((due_at(post).unwrap_or(now) - now) as f64 / 1000.0).max(0.0);
    for account in accounts_here(db, place, &on).await? {
        let target = targets.iter().find(|t| text(field(t, "social_account_id")) == id_of(&account));
        let waits = field(&account, "status").as_str() != Some("connected");
        let queue = match target.map(status_of) {
            Some("published" | "unknown" | "removed") => false,
            Some("queued") => moved,
            Some("waiting-reconnect") => !waits,
            Some("pending") => true,
            _ => status_of(post) == "scheduled",
        };
        if !queue {
            continue;
        }
        let id = madops_base::ids::new_id();
        let status = if waits { "waiting-reconnect" } else { "queued" };
        let reason = if waits { json!(format!("{} needs to reconnect.", text(field(&account, "name")))) } else { Value::Null };
        if let Some(target) = target {
            let mut params = place_params(place);
            params.extend([Param::from(id_of(target)), Param::from(id.as_str()), Param::from(status), Param::from_value(&reason)]);
            db.execute("UPDATE campaign_targets SET id = $4, status = $5, reason = $6, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?;
        } else {
            let values = obj(vec![("id", json!(id)), ("campaign_id", json!(id_of(post))), ("social_account_id", json!(id_of(&account))), ("status", json!(status)), ("reason", reason)]);
            insert_row(db, place, &TARGET, &values).await?;
        }
        if waits {
            continue;
        }
        enqueue_send(
            db,
            &EnqueueSend {
                id,
                module: SOCIAL_MODULE.into(),
                channel: SOCIAL_CHANNEL.into(),
                purpose: "marketing".into(),
                after_seconds: Some(after),
                reservation_id: None,
                sender: kept_sender(field(post, "scheduled_by")),
                contact_id: None,
            },
        )
        .await?;
    }
    Ok(())
}

fn label_of(network: Option<&Net>) -> String {
    network.map_or_else(|| "The network".to_owned(), Net::label)
}

fn failed_key(campaign_id: &str, account_id: &str) -> String {
    format!("social-post-failed:campaign:{campaign_id}:{account_id}")
}

pub async fn roll_up(ctx: &Ctx, db: &Db, place: &Place, campaign_id: &str, after_out: bool) -> Result<(), Error> {
    let mut params = place_params(place);
    params.push(Param::from(campaign_id));
    let post = db.query("SELECT * FROM campaigns WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &params).await?.first().map(row_of);
    let mut rolled = vec!["scheduled", "publishing", "partly-published", "failed"];
    if after_out {
        rolled.push("published");
    }
    let Some(post) = post else { return Ok(()) };
    let status_now = text(field(&post, "status"));
    if !field(&post, "deleted_at").is_null() || !rolled.contains(&status_now.as_str()) {
        return Ok(());
    }
    let targets = rows_of(&db.query("SELECT status, published_at FROM campaign_targets WHERE sub_account_id = $1 AND account_id = $2 AND campaign_id = $3", &params).await?);
    let live: Vec<&Row> = targets
        .iter()
        .filter(|t| {
            let s = field(t, "status").as_str().unwrap_or_default();
            s != "cancelled" && !(after_out && s == "removed")
        })
        .collect();
    let count = |status: &str| live.iter().filter(|t| status_of(t) == status).count();
    let (published, failed) = (count("published"), count("failed"));
    let open = live.len() - published - failed;
    let status = if open > 0 {
        if published + failed + count("unknown") > 0 { "publishing".to_owned() } else { status_now.clone() }
    } else if failed == 0 {
        "published".to_owned()
    } else if published == 0 {
        "failed".to_owned()
    } else {
        "partly-published".to_owned()
    };
    if status == status_now {
        return Ok(());
    }
    let mut times: Vec<(i64, String)> = live
        .iter()
        .filter_map(|t| field(t, "published_at").as_str().map(|s| (madops_base::js::date_parse(s).unwrap_or(0), s.to_owned())))
        .collect();
    times.sort_by_key(|(ms, _)| *ms);
    let mut values = obj(vec![("status", json!(status))]);
    if field(&post, "published_at").is_null()
        && let Some((ms, _)) = times.first()
    {
        values.insert("published_at".into(), json!(madops_base::json::iso_ms(*ms)));
    }
    change_row(ctx, db, place, &CAMPAIGN, &post, &values, false).await?;
    if status == "published" || status == "partly-published" {
        ctx.activity.event(BusinessEventInput::new("marketing.social-post.published", obj(vec![("postId", json!(campaign_id)), ("status", json!(status))])));
    }
    Ok(())
}

pub enum Failed {
    Refused,
    Stopped,
    Unsure,
}

pub async fn target_failed(ctx: &Ctx, account: Option<&Row>, nets: &SocialNets, campaign_id: &str, reason: &str, account_id: Option<&str>, how: Failed) -> Result<(), Error> {
    let network = match account {
        Some(a) => nets.get(&text(field(a, "network"))).await?,
        None => None,
    };
    let name = account.map_or_else(|| "an account".to_owned(), |a| text(field(a, "name")));
    let account_id = account_id.map(str::to_owned).unwrap_or_else(|| account.map(id_of).unwrap_or_default());
    let (title, detail) = match how {
        Failed::Refused => ("did not go out", format!("{} refused it: {reason} Fix the post for this account, then publish it again.", label_of(network.as_ref()))),
        Failed::Stopped => ("did not go out", format!("{reason} Fix the post for this account, then publish it again.")),
        Failed::Unsure => ("may not have gone out", reason.to_owned()),
    };
    ctx.activity.event(BusinessEventInput::new(
        "marketing.social-post.failed",
        obj(vec![
            ("postId", json!(campaign_id)),
            ("accountId", json!(account_id)),
            ("reason", json!(reason)),
            (
                "attention",
                json!({
                    "key": failed_key(campaign_id, &account_id),
                    "kind": "social-post-failed",
                    "title": format!("A post {title} on {name}"),
                    "detail": detail,
                    "about": { "kind": CAMPAIGN.kind, "id": campaign_id },
                    "fix": { "label": "Publish it again", "tool": "social.posts.publish", "input": { "id": campaign_id, "accountIds": [account_id] }, "url": null },
                    "right": { "module": MARKETING, "action": "publish" },
                }),
            ),
        ]),
    ));
    Ok(())
}

fn gone(reason: &str) -> Value {
    json!({ "dispatch": { "gone": { "reason": reason } } })
}

fn stop(status: &str, reason: String) -> Value {
    json!({ "dispatch": { "stop": { "status": status, "reason": reason } } })
}

async fn prepare(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let Some(target) = target_row(db, &place, &text(input.get("id").unwrap_or(&Value::Null)), false).await?.filter(|t| field(t, "status").as_str() == Some("queued")) else {
        return Ok(gone("Not sent: it was taken back before it went."));
    };
    let mut params = place_params(&place);
    params.push(Param::from_value(field(&target, "campaign_id")));
    let post = db.query("SELECT * FROM campaigns WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?.first().map(row_of);
    let Some(post) = post.filter(|p| goes(p) && str_list(field(p, "account_ids")).contains(&text(field(&target, "social_account_id")))) else {
        return Ok(gone("Not sent: the post no longer goes to this account."));
    };
    if let Some(at) = due_at(&post).filter(|at| *at > ctx.now() + 5_000) {
        return Ok(json!({ "dispatch": { "later": { "at": madops_base::json::iso_ms(at), "reason": "Its time has not come yet." } } }));
    }
    let accounts = accounts_here(db, &place, &[text(field(&target, "social_account_id"))]).await?;
    let Some(account) = accounts.into_iter().next() else {
        return Ok(stop("failed", "Not sent: its social account was removed.".into()));
    };
    if field(&account, "status").as_str() != Some("connected") {
        return Ok(stop("waiting-reconnect", format!("Not sent yet: {} needs to reconnect; it goes once it is.", text(field(&account, "name")))));
    }
    let one = vec![account.clone()];
    let takers = comment_takers(&nets, &one).await?;
    let filled = filled_post(&ctx, &content_of(&post), &[id_of(&account)], None, Some(&takers)).await?;
    let content = filled.content;
    let mut problems = filled.problems;
    problems.extend(check_post(&content, &one, &nets).await?);
    if !problems.is_empty() {
        let words: Vec<String> = problems.iter().map(|p| text(p.get("message").unwrap_or(&Value::Null))).collect();
        return Ok(stop("failed", format!("Not sent: {}", words.join(" "))));
    }
    let takes_comment = match nets.get(&text(field(&account, "network"))).await? {
        Some(n) => n.fact("rules").get("firstComment").cloned().unwrap_or(Value::Bool(false)),
        None => Value::Bool(false),
    };
    let v = version_for(&content, &id_of(&account), madops_base::js::truthy(&takes_comment));
    let media: Vec<Value> = v.get("media").and_then(Value::as_array).cloned().unwrap_or_default();
    let network = text(field(&account, "network"));
    let link = v.get("link").and_then(Value::as_str).map(|link| match v["text"].as_str() {
        Some(words) if words.contains(link) => link.to_owned(),
        _ => tagged(link, &[("utm_source", &network), ("utm_medium", "social"), ("utm_id", &id_of(&post))]),
    });
    let mut payload = obj(vec![
        ("network", json!(network)),
        ("text", v.get("text").cloned().unwrap_or(Value::Null)),
        ("media", Value::Array(media.iter().map(|m| json!({ "url": m.get("url").cloned().unwrap_or(Value::Null), "kind": m.get("kind").cloned().unwrap_or(Value::Null) })).collect())),
        (
            "details",
            Value::Array(
                media
                    .iter()
                    .map(|m| {
                        let mut d = serde_json::Map::new();
                        for key in ["seconds", "bytes", "name"] {
                            if let Some(x) = m.get(key) {
                                d.insert(key.into(), x.clone());
                            }
                        }
                        Value::Object(d)
                    })
                    .collect(),
            ),
        ),
        ("link", json!(link)),
        ("firstComment", match v.get("firstComment") {
            Some(Value::String(s)) if s.is_empty() => Value::Null,
            Some(c) => c.clone(),
            None => Value::Null,
        }),
    ]);
    if let Some(options) = v.get("options") {
        payload.insert("options".into(), options.clone());
    }
    let external_ref = text(field(&account, "external_ref"));
    let send = json!({ "channel": SOCIAL_CHANNEL, "to": external_ref, "account": external_ref, "body": madops_base::json::stringify(&Value::Object(payload)) });
    let consent = json!({ "none": "a post on the Sub-account's own social account reaches no one person" });
    let charge = json!({ "none": "the Wallet charges no social post" });
    Ok(json!({ "dispatch": { "send": send, "consent": consent, "charge": charge } }))
}

async fn went_out(ctx: &Ctx, db: &Db, place: &Place, network: Option<&Net>, account: Option<&Row>, target: &Row, post_id: Option<&str>) -> Result<Row, Error> {
    let campaign_id = text(field(target, "campaign_id"));
    let target_account = text(field(target, "social_account_id"));
    let mut p = place_params(place);
    p.push(Param::from(id_of(target)));
    let receipt = db
        .query(
            "DELETE FROM social_stages WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND status = 'committing' AND state @> '{\"accepted\":true}' RETURNING state->>'url' AS url",
            &p,
        )
        .await?
        .first()
        .map(row_of);
    let url = match receipt.as_ref().map(|r| field(r, "url").clone()) {
        Some(Value::String(u)) => json!(u),
        _ => match (post_id, account, network) {
            (Some(post_id), Some(account), Some(network)) => network.call("postUrl", vec![json!(text(field(account, "external_ref"))), json!(post_id)]).await?,
            _ => Value::Null,
        },
    };
    ctx.activity.event(BusinessEventInput::new(
        "marketing.social-post.attention-cleared",
        obj(vec![("postId", json!(campaign_id)), ("attentionResolved", json!(failed_key(&campaign_id, &target_account)))]),
    ));
    if let Some(post_id) = post_id {
        let mut p = place_params(place);
        p.push(Param::from(format!("{target_account}:{post_id}")));
        let twin = db.query("SELECT * FROM campaigns WHERE sub_account_id = $1 AND account_id = $2 AND outside AND external_id = $3 AND deleted_at IS NULL FOR UPDATE", &p).await?.first().map(row_of);
        if let Some(twin) = twin {
            change_row(ctx, db, place, &CAMPAIGN, &twin, &obj(vec![("deleted_at", json!(madops_base::json::iso_ms(ctx.now())))]), false).await?;
        }
    }
    Ok(obj(vec![
        ("status", json!("published")),
        ("reason", Value::Null),
        ("external_id", json!(post_id)),
        ("url", url),
        ("published_at", json!(madops_base::json::iso_ms(ctx.now()))),
    ]))
}

pub async fn settle_unsure(ctx: &Ctx, db: &Db, place: &Place, nets: &SocialNets, account: &Row, looked: &Value) -> Result<Vec<String>, Error> {
    let network = nets.get(&text(field(account, "network"))).await?;
    let mut ids = Vec::new();
    for (id, found) in looked.as_object().into_iter().flatten() {
        let found = LookupResult::from_value(found);
        let Some(target) = target_row(db, place, id, true).await?.filter(|t| status_of(t) == "unknown" && found != LookupResult::Null) else { continue };
        let campaign_id = text(field(&target, "campaign_id"));
        let values = if matches!(found, LookupResult::ProviderId(_) | LookupResult::Bool(true)) {
            ids.extend(found.provider_id().map(str::to_owned));
            went_out(ctx, db, place, network.as_ref(), Some(account), &target, found.provider_id()).await?
        } else {
            let mut params = place_params(place);
            params.push(Param::from(id.as_str()));
            db.execute("DELETE FROM social_stages WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?;
            let reason = format!("{} never confirmed this post. Look for it there before you publish it again.", label_of(network.as_ref()));
            target_failed(ctx, Some(account), nets, &campaign_id, &reason, None, Failed::Unsure).await?;
            obj(vec![("status", json!("failed")), ("reason", json!(reason))])
        };
        change_row(ctx, db, place, &TARGET, &target, &values, false).await?;
        roll_up(ctx, db, place, &campaign_id, true).await?;
    }
    Ok(ids)
}

async fn settle(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let id = text(input.get("id").unwrap_or(&Value::Null));
    let Some(target) = target_row(db, &place, &id, true).await? else { return Ok(json!({ "id": id, "status": "gone" })) };
    let mut params = place_params(&place);
    params.push(Param::from_value(field(&target, "social_account_id")));
    let account = db.query("SELECT * FROM social_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &params).await?.first().map(row_of);
    let network = match &account {
        Some(a) => nets.get(&text(field(a, "network"))).await?,
        None => None,
    };
    let campaign_id = text(field(&target, "campaign_id"));
    let target_account = text(field(&target, "social_account_id"));
    let reason_in = input.get("reason").and_then(Value::as_str).map(str::to_owned);
    let values = match input.get("outcome").and_then(Value::as_str).unwrap_or_default() {
        "sent" => {
            let post_id = input.get("providerId").and_then(Value::as_str);
            went_out(&ctx, db, &place, network.as_ref(), account.as_ref(), &target, post_id).await?
        }
        "unknown" => obj(vec![
            ("status", json!("unknown")),
            ("reason", json!(format!("{} has not said whether it took the post. It is still being checked.", label_of(network.as_ref())))),
        ]),
        "stopped" => {
            if input.get("status").and_then(Value::as_str) == Some("waiting-reconnect") {
                obj(vec![("status", json!("waiting-reconnect")), ("reason", reason_in.clone().map_or(Value::Null, Value::String))])
            } else {
                let reason = reason_in.clone().unwrap_or_else(|| "Not sent.".into());
                target_failed(&ctx, account.as_ref(), &nets, &campaign_id, &reason, Some(&target_account), Failed::Stopped).await?;
                obj(vec![("status", json!("failed")), ("reason", json!(reason))])
            }
        }
        _ => {
            let reason = reason_in.clone().unwrap_or_else(|| "The network refused the post.".into());
            match &account {
                Some(account) if input.get("code").and_then(Value::as_str) == Some("revoked") => {
                    account_revoked(&ctx, db, &place, &nets, account, &reason).await?;
                    obj(vec![("status", json!("waiting-reconnect")), ("reason", json!(reason))])
                }
                _ => {
                    target_failed(&ctx, account.as_ref(), &nets, &campaign_id, &reason, Some(&target_account), Failed::Refused).await?;
                    obj(vec![("status", json!("failed")), ("reason", json!(reason))])
                }
            }
        }
    };
    let (row, _) = change_row(&ctx, db, &place, &TARGET, &target, &values, false).await?;
    roll_up(&ctx, db, &place, &campaign_id, false).await?;
    Ok(json!({ "id": id, "status": text(field(&row, "status")) }))
}

pub fn dispatch_tools() -> Vec<Tool> {
    let prepare_tool = record_tool(Tool {
        name: "campaigns.dispatch.prepare",
        title: "Prepare one account's version of a social post",
        description: "For the dispatcher only: right before one account's version of a post goes, checks it is still scheduled and approved, the account connected and the version within its network's rules, and answers the version to publish, the Sub-account's custom values filled in; a custom value or business field with nothing to fill it stops it, naming the field.",
        input: dispatch_ref(),
        output: dispatch_prepared(),
        tables: vec![],
        action_class: ActionClass::Read,
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MARKETING, action: RoleAction::Publish },
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: None },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        platform_calls: POST_VALUE_READS.to_vec(),
        handler: handler(prepare),
        ..Tool::default()
    });
    let settle_tool = record_tool(Tool {
        name: "campaigns.dispatch.settle",
        title: "Record what became of one account's version of a social post",
        description: "For the dispatcher only: what the network answered for one account's version of a post: published (with the network's id and link), refused or failed (with its reason, which Needs attention lists with a retry), unknown, or held back as it left.",
        input: dispatch_settlement(),
        output: z::object([("id", z::uuid()), ("status", z::string())]),
        tables: vec!["campaign_targets", "campaigns", "social_accounts", "social_stages"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("What a network answered stays what it answered."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MARKETING, action: RoleAction::Publish },
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: None },
        examples: vec![json!({ "id": EXAMPLE_ID, "outcome": "sent", "providerId": "post-1" })],
        handler: handler(settle),
        ..Tool::default()
    });
    vec![prepare_tool, settle_tool]
}
