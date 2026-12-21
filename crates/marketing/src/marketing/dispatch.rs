// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::{EXAMPLE_ID, Place, db_of, place_of, record_tool};
use madops_base::seams::engine::{dispatch_prepared, dispatch_ref, dispatch_settlement};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::marketing::accounts::account_revoked;
use crate::marketing::common::{CAMPAIGN, MARKETING, SOCIAL_CHANNEL, SocialNets, TARGET, accounts_here, check_post, comment_takers, content_of, networks_of, version_for};
use crate::marketing::post_values::{POST_VALUE_READS, filled_post};
use crate::objects::{Row, change_row, field, id_of, obj, row_of, rows_of, text};

fn place_params(place: &Place) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}

async fn target_row(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<Row>, Error> {
    let mut params = place_params(place);
    params.push(Param::from(id));
    let sql = format!("SELECT * FROM campaign_targets WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {}", if lock { "FOR UPDATE" } else { "" });
    Ok(db.query(&sql, &params).await?.first().map(row_of))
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
    let published = live.iter().filter(|t| matches!(field(t, "status").as_str(), Some("published" | "unknown"))).count();
    let failed = live.iter().filter(|t| field(t, "status").as_str() == Some("failed")).count();
    let open = live.len() - published - failed;
    let status = if open > 0 {
        if published + failed > 0 { "publishing".to_owned() } else { status_now.clone() }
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

pub async fn target_failed(ctx: &Ctx, account: Option<&Row>, nets: &SocialNets, campaign_id: &str, reason: &str, account_id: Option<&str>, stopped: bool) -> Result<(), Error> {
    let network = match account {
        Some(a) => nets.get(&text(field(a, "network"))).await?,
        None => None,
    };
    let name = account.map_or_else(|| "an account".to_owned(), |a| text(field(a, "name")));
    let account_id = account_id.map(str::to_owned).unwrap_or_else(|| account.map(id_of).unwrap_or_default());
    let detail = if stopped {
        format!("{reason} Fix the post for this account, then publish it again.")
    } else {
        format!("{} refused it: {reason} Fix the post for this account, then publish it again.", network.map_or_else(|| "The network".to_owned(), |n| n.label()))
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
                    "title": format!("A post did not go out on {name}"),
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
    let Some(post) = post.filter(|p| field(p, "deleted_at").is_null() && matches!(field(p, "status").as_str(), Some("scheduled" | "publishing" | "partly-published" | "failed"))) else {
        return Ok(gone("Not sent: the post is no longer scheduled."));
    };
    if matches!(field(&post, "approval").as_str(), Some("requested" | "rejected")) {
        return Ok(gone("Not sent: the post waits for approval."));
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
    let mut payload = obj(vec![
        ("network", json!(text(field(&account, "network")))),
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
        ("link", v.get("link").cloned().unwrap_or(Value::Null)),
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
            let post_id = input.get("providerId").and_then(Value::as_str).map(str::to_owned);
            let mut p = place_params(&place);
            p.push(Param::from(id_of(&target).as_str()));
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
                _ => match (&post_id, &account, &network) {
                    (Some(post_id), Some(account), Some(network)) => network.call("postUrl", vec![json!(text(field(account, "external_ref"))), json!(post_id)]).await?,
                    _ => Value::Null,
                },
            };
            let values = obj(vec![
                ("status", json!("published")),
                ("reason", Value::Null),
                ("external_id", post_id.clone().map_or(Value::Null, Value::String)),
                ("url", url),
                ("published_at", json!(madops_base::json::iso_ms(ctx.now()))),
            ]);
            ctx.activity.event(BusinessEventInput::new(
                "marketing.social-post.attention-cleared",
                obj(vec![("postId", json!(campaign_id)), ("attentionResolved", json!(failed_key(&campaign_id, &target_account)))]),
            ));
            if let Some(post_id) = &post_id {
                let mut p = place_params(&place);
                p.push(Param::from(format!("{target_account}:{post_id}").as_str()));
                let twin = db.query("SELECT * FROM campaigns WHERE sub_account_id = $1 AND account_id = $2 AND outside AND external_id = $3 AND deleted_at IS NULL FOR UPDATE", &p).await?.first().map(row_of);
                if let Some(twin) = twin {
                    change_row(&ctx, db, &place, &CAMPAIGN, &twin, &obj(vec![("deleted_at", json!(madops_base::json::iso_ms(ctx.now())))]), false).await?;
                }
            }
            values
        }
        "unknown" => obj(vec![
            ("status", json!("unknown")),
            ("reason", json!(reason_in.clone().unwrap_or_else(|| "The network did not say whether it took the post; it is not sent again.".into()))),
        ]),
        "stopped" => {
            if input.get("status").and_then(Value::as_str) == Some("waiting-reconnect") {
                obj(vec![("status", json!("waiting-reconnect")), ("reason", reason_in.clone().map_or(Value::Null, Value::String))])
            } else {
                let reason = reason_in.clone().unwrap_or_else(|| "Not sent.".into());
                target_failed(&ctx, account.as_ref(), &nets, &campaign_id, &reason, Some(&target_account), true).await?;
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
                    target_failed(&ctx, account.as_ref(), &nets, &campaign_id, &reason, Some(&target_account), false).await?;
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
