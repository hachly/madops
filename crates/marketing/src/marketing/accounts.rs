// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::attention::fix_page;
use madops_base::context::{BusinessEventInput, Ctx, OutsideAgain, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, acting_user, db_of, invalid, place_of, record_tool};
use madops_base::secrets::{PutSecret, secrets};
use madops_base::seams::engine::{EnqueueSend, ReleaseLater, ScheduledEventInput, cancel_events, enqueue_send, release_later, schedule_event};
use madops_base::seams::relay::handle_of;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};
use std::sync::Arc;

use crate::marketing::common::{
    ACCOUNT, GROUP, MARKETING, SOCIAL_CHANNEL, SOCIAL_MODULE, SOCIAL_TOKEN, SocialNets, account_kind, account_out, accounts_here, kept_sender, networks_of, social_account,
};
use crate::marketing::forget::plan_forget;
use crate::objects::{Row, change_row, field, id_of, insert_row, log_change, must_load, obj, principal_of, reconnect_row, row_of, rows_of, str_list, text};
use crate::outside::{again, outside};
use crate::providers::Net;

const COPY: CopyRule = CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A connection holds a key of one Sub-account.") };
pub const SYNC_TOOL: &str = "social-accounts.sync";
pub const SYNC_EVERY_MS: i64 = 15 * 60_000;

fn attention_key(id: &str) -> String {
    format!("social-account-reconnect:social-account:{id}")
}

pub fn place_json(place: &Place) -> Value {
    json!({ "subAccountId": place.sub_account_id, "accountId": place.account_id })
}

pub fn started_by(place: &Place, by: Option<String>) -> Value {
    let mut out = place_json(place);
    out["startedBy"] = by.map_or(Value::Null, Value::String);
    out
}

fn signer_of(ctx: &Ctx, place: &Place) -> Value {
    let mut out = place_json(place);
    if let Some(user) = acting_user(&ctx.tenant) {
        out["userId"] = json!(user);
    }
    out
}

pub async fn account_revoked(ctx: &Ctx, db: &Db, place: &Place, nets: &SocialNets, account: &Row, reason: &str) -> Result<(), Error> {
    if field(account, "status").as_str() != Some("connected") {
        return Ok(());
    }
    change_row(ctx, db, place, &ACCOUNT, account, &obj(vec![("status", json!("needs-reconnect")), ("status_reason", json!(reason))]), false).await?;
    plan_forget(db, ctx, account, nets.get(&text(field(account, "network"))).await?.as_ref(), "revoked").await?;
    let signs_in_on = match field(account, "connected_through") {
        Value::Null => text(field(account, "network")),
        other => text(other),
    };
    let label = nets.get(&signs_in_on).await?.map_or_else(|| signs_in_on.clone(), |n| n.label());
    let id = id_of(account);
    ctx.activity.event(BusinessEventInput::new(
        "marketing.social-account.needs-reconnect",
        obj(vec![
            ("accountId", json!(id)),
            ("reason", json!(reason)),
            (
                "attention",
                json!({
                    "key": attention_key(&id),
                    "kind": "social-account-reconnect",
                    "title": format!("{} needs to reconnect", text(field(account, "name"))),
                    "detail": format!("{reason} Its scheduled posts wait until an Admin signs in to {label} again."),
                    "about": { "kind": ACCOUNT.kind, "id": id },
                    "fix": { "label": "Reconnect", "tool": "social-accounts.connect", "input": { "network": signs_in_on }, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), "settings/social-accounts") },
                    "right": { "module": MARKETING, "action": "manage-settings" },
                }),
            ),
        ]),
    ));
    Ok(())
}

pub async fn keep_account_sync(db: &Db, ctx: &Ctx, account_id: &str) -> Result<(), Error> {
    let now = ctx.now();
    schedule_event(
        db,
        &ScheduledEventInput {
            data: Some(obj(vec![("accountId", json!(account_id))])),
            now: Some(now),
            tool: Some(SYNC_TOOL.into()),
            ..ScheduledEventInput::new(format!("{SYNC_TOOL}:{account_id}"), "social-accounts.sync-due", now + SYNC_EVERY_MS)
        },
    )
    .await
}

pub async fn sign_in_link(db: &Db, place: &Value, network: &Net) -> Result<String, Error> {
    if let Value::String(through) = network.fact("connectsThrough") {
        let label = network.label();
        return Err(invalid(
            "network",
            &format!("{label} accounts connect here through {through}: connect the {through} Page an account is linked to, and the account comes with it."),
        )
        .into());
    }
    if !network.has("signIn.authorize") {
        return Ok(network.str_fact("signInUrl"));
    }
    let host = db.query("SELECT current_setting('mados.request_host', true) AS host", &[]).await?.first().and_then(|r| r.str("host"));
    let origin = match host {
        Some(h) if !h.is_empty() => json!(format!("https://{h}")),
        _ => Value::Null,
    };
    let url = network.call("signIn.authorize", vec![place.clone(), origin]).await.map_err(Error::from)?;
    Ok(text(&url))
}

pub async fn sign_in_context(network: &Net, place: &Value, state: Option<&str>) -> Result<Value, Error> {
    if !network.has("signIn.authorize") {
        return Ok(json!({ "place": place, "state": null }));
    }
    let checked = match state {
        None => false,
        Some(state) => network.call("signIn.checkState", vec![json!(state), place.clone()]).await.map_err(Error::from)?.as_bool() == Some(true),
    };
    if !checked {
        return Err(invalid("state", &format!("The {} sign-in's state is missing, expired or not from this sign-in; start connecting again from its link.", network.label())).into());
    }
    Ok(json!({ "place": place, "state": state }))
}

fn place_params(place: &Place) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}

async fn send_waiting(db: &Db, place: &Place, account_id: &str, now: i64) -> Result<(), Error> {
    let mut params = place_params(place);
    params.push(Param::from(account_id));
    let waiting = rows_of(
        &db.query(
            "SELECT t.id, c.scheduled_at, c.scheduled_by FROM campaign_targets t JOIN campaigns c ON c.sub_account_id = t.sub_account_id AND c.account_id = t.account_id AND c.id = t.campaign_id
      WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.social_account_id = $3 AND t.status = 'waiting-reconnect' AND c.deleted_at IS NULL FOR UPDATE OF t",
            &params,
        )
        .await?,
    );
    for w in waiting {
        let id = id_of(&w);
        let mut params = place_params(place);
        params.push(Param::from(id.as_str()));
        db.execute("UPDATE campaign_targets SET status = 'queued', reason = NULL, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?;
        let after = match field(&w, "scheduled_at").as_str().and_then(madops_base::js::date_parse) {
            None => 0.0,
            Some(at) => ((at - now) as f64 / 1000.0).max(0.0),
        };
        enqueue_send(
            db,
            &EnqueueSend {
                id,
                module: SOCIAL_MODULE.into(),
                channel: SOCIAL_CHANNEL.into(),
                purpose: "marketing".into(),
                after_seconds: Some(after),
                reservation_id: None,
                sender: kept_sender(field(&w, "scheduled_by")),
                contact_id: None,
            },
        )
        .await?;
    }
    Ok(())
}

async fn connect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let name = text(&input["network"]);
    if let Some(closed) = nets.unavailable(&name).await? {
        return Err(invalid("network", &closed).into());
    }
    let Some(network) = nets.get(&name).await? else {
        let all: Vec<String> = nets.all().await?.iter().map(Net::name).collect();
        let listed = if all.is_empty() { "none".to_owned() } else { all.join(", ") };
        return Err(invalid("network", &format!("{name} cannot be connected here: no provider for it is set up. Networks: {listed}.")).into());
    };
    let signer = signer_of(&ctx, &place);
    let Some(code) = input.get("code").and_then(Value::as_str) else {
        let url = sign_in_link(db_of(&ctx)?, &signer, &network).await?;
        return Ok(kept(&ctx, json!({ "accounts": [], "account": null, "signInUrl": url })));
    };
    let accounts = connect_accounts(
        &ctx,
        &place,
        &signer,
        &nets,
        &network.name(),
        code,
        input.get("ownCredentials").and_then(Value::as_bool),
        None,
        input.get("state").and_then(Value::as_str),
    )
    .await?;
    let first = accounts.first().cloned().unwrap_or(Value::Null);
    Ok(json!({ "accounts": accounts, "account": first, "signInUrl": null }))
}

async fn disconnect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let id = text(&input["id"]);
    let account = must_load(db_of(&ctx)?, &place, &ACCOUNT, &id, false).await?;
    if field(&account, "status").as_str() == Some("disconnected") {
        return Ok(kept(&ctx, account_out(&nets, &account).await?));
    }
    let held = field(&account, "token_secret_id").as_str().map(str::to_owned);
    let network = nets.get(&text(field(&account, "network"))).await?;
    let token = match &held {
        None => None,
        Some(held) => secrets::get(db_of(&ctx)?, held, SOCIAL_TOKEN).await?,
    };
    let cut_off = field(&account, "status").as_str() == Some("needs-reconnect");
    if let (Some(token), Some(network)) = (token, &network) {
        let (net, given) = (network.clone(), token.clone());
        let told = outside(&ctx, again(OutsideAgain::ChecksFirst), move || async move { net.call("revoke", vec![json!(given)]).await.map_err(Error::from) }).await.is_ok();
        match handle_of(Some(&token)).filter(|_| !told) {
            Some(handle) => {
                let name = field(&account, "name").as_str().map(str::to_owned);
                release_later(db_of(&ctx)?, &ReleaseLater { handle, name, tries: None, now: ctx.now(), after_ms: None }).await?;
            }
            None if !told && !cut_off => {
                return Err(invalid("id", &format!("{}'s sign-in could not be given back just now, so the account stays connected. Try again in a moment.", network.label())).into());
            }
            None => {}
        }
    }
    let db = db_of(&ctx)?;
    let now = must_load(db, &place, &ACCOUNT, &id, true).await?;
    if field(&now, "status").as_str() == Some("disconnected") {
        return Ok(kept(&ctx, account_out(&nets, &now).await?));
    }
    let secret_id = field(&now, "token_secret_id").as_str().map(str::to_owned);
    change_row(&ctx, db, &place, &ACCOUNT, &now, &obj(vec![("status", json!("disconnected")), ("status_reason", Value::Null)]), false).await?;
    let account_id = id_of(&account);
    let mut params = place_params(&place);
    params.push(Param::from(account_id.as_str()));
    let after = db
        .query("UPDATE social_accounts SET token_secret_id = NULL WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *", &params)
        .await?
        .first()
        .map(row_of);
    if let Some(secret_id) = secret_id {
        secrets::delete(db, &secret_id).await?;
    }
    cancel_events(db, &format!("{SYNC_TOOL}:{account_id}")).await?;
    let forgotten = after.clone().unwrap_or_else(|| now.clone());
    plan_forget(db, &ctx, &forgotten, nets.get(&text(field(&account, "network"))).await?.as_ref(), "disconnected").await?;
    ctx.activity.event(BusinessEventInput::new(
        "marketing.social-account.disconnected",
        obj(vec![("accountId", json!(account_id)), ("attentionResolved", json!(attention_key(&account_id)))]),
    ));
    account_out(&nets, after.as_ref().unwrap_or(&account)).await
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let mut params = place_params(&place);
    params.push(input.get("status").and_then(Value::as_str).map_or(Param::Null, Param::from));
    let found = rows_of(
        &db.query("SELECT * FROM social_accounts WHERE sub_account_id = $1 AND account_id = $2 AND ($3::text IS NULL OR status = $3) ORDER BY connected_at, id", &params).await?,
    );
    let groups = rows_of(
        &db.query("SELECT * FROM social_account_groups WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL ORDER BY lower(name)", &place_params(&place)).await?,
    );
    let mut accounts = Vec::new();
    for row in &found {
        accounts.push(account_out(&nets, row).await?);
    }
    let groups: Vec<Value> = groups.iter().map(|g| json!({ "id": id_of(g), "name": text(field(g, "name")), "accountIds": str_list(field(g, "account_ids")) })).collect();
    Ok(json!({ "accounts": accounts, "groups": groups }))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let nets = networks_of(&ctx);
    let row = must_load(db_of(&ctx)?, &place_of(&ctx.tenant)?, &ACCOUNT, &text(&input["id"]), false).await?;
    account_out(&nets, &row).await
}

fn group_out(g: &Row) -> Value {
    json!({ "id": id_of(g), "name": text(field(g, "name")), "accountIds": str_list(field(g, "account_ids")), "deleted": !field(g, "deleted_at").is_null() })
}

fn unique(ids: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in ids {
        if !out.contains(id) {
            out.push(id.clone());
        }
    }
    out
}

async fn named(db: &Db, place: &Place, name: &str, except: Option<&str>) -> Result<Option<Row>, Error> {
    let mut params = place_params(place);
    params.push(Param::from(name));
    params.push(except.map_or(Param::Null, Param::from));
    Ok(db
        .query(
            "SELECT * FROM social_account_groups WHERE sub_account_id = $1 AND account_id = $2 AND lower(name) = lower($3) AND deleted_at IS NULL AND ($4::uuid IS NULL OR id <> $4) FOR UPDATE",
            &params,
        )
        .await?
        .first()
        .map(row_of))
}

async fn groups_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let account_ids = input.get("accountIds").map(str_list);
    if let Some(ids) = &account_ids {
        accounts_here(db, &place, ids).await?;
    }
    let name = input.get("name").and_then(Value::as_str);
    let deleted = input.get("deleted").and_then(Value::as_bool);
    let emptied = account_ids.as_ref().is_some_and(Vec::is_empty);
    let id = match input.get("id").and_then(Value::as_str) {
        Some(id) => id.to_owned(),
        None => {
            let Some(name) = name else {
                return Err(invalid("name", "A group needs a name, or the id of the group to change.").into());
            };
            match named(db, &place, name, None).await? {
                Some(existing) => id_of(&existing),
                None => {
                    if deleted == Some(true) || emptied {
                        return Err(invalid("name", &format!("No group is called \"{name}\".")).into());
                    }
                    let row = insert_row(
                        db,
                        &place,
                        &GROUP,
                        &obj(vec![("id", json!(madops_base::ids::new_id())), ("name", json!(name)), ("account_ids", json!(unique(&account_ids.clone().unwrap_or_default())))]),
                    )
                    .await?;
                    log_change(&ctx, &GROUP, None, &row);
                    return Ok(group_out(&row));
                }
            }
        }
    };
    let before = must_load(db, &place, &GROUP, &id, true).await?;
    let remove = deleted == Some(true) || emptied;
    let mut values = Map::new();
    if let Some(name) = name {
        if named(db, &place, name, Some(&id_of(&before))).await?.is_some() {
            return Err(invalid("name", &format!("A group is already called \"{name}\".")).into());
        }
        values.insert("name".into(), json!(name));
    }
    if let Some(ids) = account_ids.as_ref().filter(|ids| !ids.is_empty()) {
        values.insert("account_ids".into(), json!(unique(ids)));
    }
    if remove {
        let at = match field(&before, "deleted_at") {
            Value::Null => json!(madops_base::json::iso_ms(ctx.now())),
            other => other.clone(),
        };
        values.insert("deleted_at".into(), at);
    } else if deleted == Some(false) {
        values.insert("deleted_at".into(), Value::Null);
    }
    let (row, changed) = change_row(&ctx, db, &place, &GROUP, &before, &values, false).await?;
    Ok(if changed { group_out(&row) } else { kept(&ctx, group_out(&row)) })
}

async fn offered(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let nets = networks_of(&ctx);
    let all = nets.all().await?;
    let networks: Vec<Value> = all
        .iter()
        .map(|n| {
            let settings: Vec<Value> = n
                .fact("settings")
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|s| {
                    let or_null = |key: &str| s.get(key).cloned().unwrap_or(Value::Null);
                    json!({
                        "key": or_null("key"),
                        "label": or_null("label"),
                        "kind": or_null("kind"),
                        "choices": s.get("choices").cloned().unwrap_or_else(|| json!([])),
                        "maxLength": or_null("maxLength"),
                        "unset": or_null("unset"),
                        "unsetValue": or_null("unsetValue"),
                        "help": or_null("help"),
                        "media": or_null("media"),
                    })
                })
                .collect();
            json!({
                "name": n.name(),
                "label": n.label(),
                "kind": n.fact("kind"),
                "signIn": n.has("signIn.authorize"),
                "closedToOutsideAgents": n.fact("closedToOutsideAgents"),
                "outsideAgentsDraftOnly": n.fact("outsideAgentsDraftOnly"),
                "rules": n.fact("rules"),
                "settings": settings,
            })
        })
        .collect();
    let coming_soon = nets.coming_soon().await?;
    Ok(json!({ "networks": networks, "comingSoon": coming_soon }))
}

#[allow(clippy::too_many_arguments)]
pub async fn connect_accounts(
    ctx: &Ctx,
    place: &Place,
    signer: &Value,
    nets: &SocialNets,
    network_name: &str,
    code: &str,
    own_credentials: Option<bool>,
    invite_id: Option<&str>,
    state: Option<&str>,
) -> Result<Vec<Value>, Error> {
    if let Some(closed) = nets.unavailable(network_name).await? {
        return Err(invalid("network", &closed).into());
    }
    let Some(network) = nets.get(network_name).await? else {
        return Err(invalid("network", &format!("{network_name} cannot be connected here.")).into());
    };
    let signed_in = match sign_in_context(&network, signer, state).await {
        Ok(signed_in) => signed_in,
        Err(error) => {
            if network.has("spend") {
                let (net, given) = (network.clone(), code.to_owned());
                outside(ctx, again(OutsideAgain::ChecksFirst), move || async move { net.call("spend", vec![json!(given)]).await.map_err(Error::from) }).await?;
            }
            return Err(error);
        }
    };
    let (net, given) = (network.clone(), code.to_owned());
    let answer = outside(ctx, again(OutsideAgain::ChecksFirst), move || async move { net.call("connect", vec![json!(given), signed_in]).await.map_err(Error::from) }).await?;
    let db = db_of(ctx)?;
    let label = network.label();
    if answer.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(invalid("code", &format!("{label} refused the sign-in: {}", text(answer.get("reason").unwrap_or(&Value::Null)))).into());
    }
    if !str_list(answer.get("rights").unwrap_or(&Value::Null)).iter().any(|r| r == "publish") {
        return Err(invalid("code", &format!("{label}'s sign-in did not grant the right to publish posts, which connecting for posting needs; sign in again and allow posting.")).into());
    }
    let given_accounts = answer.get("accounts").and_then(Value::as_array).cloned().unwrap_or_default();
    if given_accounts.is_empty() {
        return Err(invalid("code", &format!("{label}'s sign-in gave no account to connect.")).into());
    }
    let out = keep_accounts(ctx, place, nets, &network, &answer, own_credentials, invite_id, false).await?;
    if let Some(shared) = answer.get("shared").filter(|s| s.is_object()) {
        share_sign_in(ctx, db, shared).await?;
    }
    Ok(out)
}

pub const SHARED_SIGN_IN: &str = "platform.shared-sign-in";
pub const SIGNED_IN: &str = "social-accounts.signed-in";

async fn share_sign_in(ctx: &Ctx, db: &Db, shared: &Value) -> Result<(), Error> {
    let id = secrets::put(db, PutSecret { purpose: SHARED_SIGN_IN.into(), value: shared.to_string(), sub_account_id: None }).await?;
    ctx.activity.event(BusinessEventInput {
        record_kind: Some("sign-in".into()),
        record_id: Some(id.clone()),
        ..BusinessEventInput::new(SIGNED_IN, obj(vec![("provider", shared.get("provider").cloned().unwrap_or(Value::Null)), ("signInId", json!(id))]))
    });
    Ok(())
}

async fn signed_in_elsewhere(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let nothing = |ctx: &Ctx| Ok(kept(ctx, json!({ "accounts": [] })));
    let Some(id) = input.get("recordId").and_then(Value::as_str).map(str::to_owned) else { return nothing(&ctx) };
    let Some(value) = secrets::get(db, &id, SHARED_SIGN_IN).await? else { return nothing(&ctx) };
    secrets::delete(db, &id).await?;
    let shared: Value = serde_json::from_str(&value).unwrap_or(Value::Null);
    if shared.get("provider").and_then(Value::as_str) != Some("meta") || nets.unavailable("facebook").await?.is_some() {
        return nothing(&ctx);
    }
    let Some(network) = nets.get("facebook").await?.filter(|n| n.has("adopt")) else { return nothing(&ctx) };
    let held = rows_of(
        &db.query(
            "SELECT external_ref FROM social_accounts WHERE sub_account_id = $1 AND account_id = $2 AND status <> 'disconnected' AND (network = 'facebook' OR network = 'instagram') ORDER BY connected_at, id",
            &place_params(&place),
        )
        .await?,
    );
    let wanted: Vec<String> = held.iter().map(|r| text(field(r, "external_ref"))).collect();
    if wanted.is_empty() {
        return nothing(&ctx);
    }
    let (net, token, app, signer) = (network.clone(), shared["token"].clone(), shared["app"].clone(), json!({ "place": place_json(&place), "state": null }));
    let answer = outside(&ctx, again(OutsideAgain::ChecksFirst), move || async move { net.call("adopt", vec![token, app, signer, json!(wanted)]).await.map_err(Error::from) }).await?;
    let given = answer.get("accounts").and_then(Value::as_array).is_some_and(|a| !a.is_empty());
    if answer.get("ok").and_then(Value::as_bool) != Some(true) || !given || !str_list(answer.get("rights").unwrap_or(&Value::Null)).iter().any(|r| r == "publish") {
        return nothing(&ctx);
    }
    let accounts = keep_accounts(&ctx, &place, &nets, &network, &answer, None, None, true).await?;
    Ok(json!({ "accounts": accounts }))
}

#[allow(clippy::too_many_arguments)]
async fn keep_accounts(
    ctx: &Ctx,
    place: &Place,
    nets: &SocialNets,
    network: &Net,
    answer: &Value,
    own_credentials: Option<bool>,
    invite_id: Option<&str>,
    only_existing: bool,
) -> Result<Vec<Value>, Error> {
    let db = db_of(ctx)?;
    let given_accounts = answer.get("accounts").and_then(Value::as_array).cloned().unwrap_or_default();
    let token = text(answer.get("token").unwrap_or(&Value::Null));
    let mut out: Vec<Value> = Vec::new();
    let mut replaced: Vec<(String, i64)> = Vec::new();
    for account in &given_accounts {
        let named_network = account.get("network").and_then(Value::as_str);
        let is_network = named_network.is_none_or(|n| n == network.name());
        let own = if is_network { Some(network.clone()) } else { nets.get(named_network.unwrap_or_default()).await? };
        let Some(own) = own else { continue };
        if nets.unavailable(&own.name()).await?.is_some() {
            continue;
        }
        let through = if is_network { Value::Null } else { json!(network.name()) };
        let reference = account.get("ref").cloned().unwrap_or(Value::Null);
        let account_name = account.get("name").cloned().unwrap_or(Value::Null);
        let mut params = place_params(place);
        params.push(Param::from(own.name().as_str()));
        params.push(Param::from_value(&reference));
        let mut existing = db
            .query("SELECT * FROM social_accounts WHERE sub_account_id = $1 AND account_id = $2 AND network = $3 AND external_ref = $4 FOR UPDATE", &params)
            .await?
            .first()
            .map(row_of);
        if existing.is_none() && !is_network {
            let mut params = place_params(place);
            params.push(Param::from(own.name().as_str()));
            params.push(Param::from_value(&account_name));
            existing = db
                .query(
                    "SELECT * FROM social_accounts WHERE sub_account_id = $1 AND account_id = $2 AND network = $3 AND name = $4 AND connected_through IS NULL AND status <> 'disconnected'
              ORDER BY connected_at DESC LIMIT 1 FOR UPDATE",
                    &params,
                )
                .await?
                .first()
                .map(row_of);
        }
        if only_existing && existing.as_ref().is_none_or(|e| field(e, "status").as_str() == Some("disconnected")) {
            continue;
        }
        let secret_id = secrets::put(db, PutSecret { purpose: SOCIAL_TOKEN.into(), value: token.clone(), sub_account_id: None }).await?;
        let row = match existing {
            Some(existing) => {
                let held_before = field(&existing, "token_secret_id").as_str().map(str::to_owned);
                let before = match held_before {
                    None => None,
                    Some(held) => secrets::get(db, &held, SOCIAL_TOKEN).await?,
                };
                if let Some(before) = before.filter(|b| *b != token) {
                    let leaving = i64::from(field(&existing, "status").as_str() == Some("connected"));
                    match replaced.iter_mut().find(|(old, _)| *old == before) {
                        Some(slot) => slot.1 += leaving,
                        None => replaced.push((before, leaving)),
                    }
                }
                let mut values = obj(vec![
                    ("status", json!("connected")),
                    ("status_reason", Value::Null),
                    ("name", account_name.clone()),
                    ("own_credentials", json!(own_credentials.unwrap_or(field(&existing, "own_credentials").as_bool() == Some(true)))),
                    ("connected_by", json!(principal_of(ctx))),
                    ("connected_at", json!(madops_base::json::iso_ms(ctx.now()))),
                    ("connected_through", through.clone()),
                    ("external_ref", reference.clone()),
                ]);
                if let Some(invite) = invite_id {
                    values.insert("invite_id".into(), json!(invite));
                }
                let row = reconnect_row(ctx, db, place, &ACCOUNT, &existing, &secret_id, &values).await?;
                if field(&existing, "status").as_str() != Some("connected") {
                    let existing_id = id_of(&existing);
                    ctx.activity.event(BusinessEventInput::new(
                        "marketing.social-account.reconnected",
                        obj(vec![("accountId", json!(existing_id)), ("attentionResolved", json!(attention_key(&existing_id)))]),
                    ));
                    send_waiting(db, place, &existing_id, ctx.now()).await?;
                }
                row
            }
            None => {
                let row = insert_row(
                    db,
                    place,
                    &ACCOUNT,
                    &obj(vec![
                        ("id", json!(madops_base::ids::new_id())),
                        ("network", json!(own.name())),
                        ("kind", own.fact("kind").clone()),
                        ("name", account_name.clone()),
                        ("external_ref", reference.clone()),
                        ("status", json!("connected")),
                        ("token_secret_id", json!(secret_id)),
                        ("own_credentials", json!(own_credentials.unwrap_or(false))),
                        ("connected_by", json!(principal_of(ctx))),
                        ("connected_at", json!(madops_base::json::iso_ms(ctx.now()))),
                        ("invite_id", invite_id.map_or(Value::Null, |i| json!(i))),
                        ("connected_through", through.clone()),
                    ]),
                )
                .await?;
                log_change(ctx, &ACCOUNT, None, &row);
                row
            }
        };
        let row_id = id_of(&row);
        ctx.activity.event(BusinessEventInput::new(
            "marketing.social-account.connected",
            obj(vec![("accountId", json!(row_id)), ("network", json!(own.name())), ("inviteId", invite_id.map_or(Value::Null, |i| json!(i)))]),
        ));
        if let Some(direction) = answer.get("direction").filter(|d| madops_base::js::truthy(d)) {
            ctx.activity.event(BusinessEventInput::new(
                "marketing.social-account.direction.recorded",
                obj(vec![
                    ("accountId", json!(row_id)),
                    ("network", json!(own.name())),
                    ("version", direction.get("version").cloned().unwrap_or(Value::Null)),
                    ("givenAt", direction.get("givenAt").cloned().unwrap_or(Value::Null)),
                    ("by", json!(principal_of(ctx))),
                ]),
            ));
        }
        keep_account_sync(db, ctx, &row_id).await?;
        out.push(account_out(nets, &row).await?);
    }
    for (old, leaving) in replaced {
        if !network.has("release") {
            continue;
        }
        let told = network.call("release", vec![json!(old), json!(leaving)]).await.is_ok();
        let handle = handle_of(Some(&old));
        if !told && let Some(handle) = handle {
            let name = out.first().and_then(|a| a.get("name")).and_then(Value::as_str).map(str::to_owned);
            release_later(db, &ReleaseLater { handle, name, tries: None, now: ctx.now(), after_ms: None }).await?;
        }
    }
    Ok(out)
}

pub fn account_tools() -> Vec<Tool> {
    let connect_tool = record_tool(Tool {
        name: "social-accounts.connect",
        title: "Connect social accounts",
        description: "Connects social pages, profiles, business profiles or short-video accounts for posting, through the network's own sign-in. Without code it answers the sign-in link for a person to finish, and connects nothing; with the code the sign-in handed back (and its state, where the link carried one) it connects the accounts the person chose, which must grant posting. An account already here signs in afresh, and posts that waited for it go out. Tokens are never shown. An agent's connect needs a person's approval, since it stores a key.",
        input: z::object([
            ("network", z::string().min(1).max(63)),
            ("code", z::string().min(1).max(4000).optional()),
            ("state", z::string().min(1).max(2000).optional().describe("The state the network's sign-in handed back with the code, for a network whose link carries one.")),
            ("ownCredentials", z::boolean().optional().describe("The business signed in with its own developer credentials for this network, which opens it to outside agents.")),
        ]),
        output: z::object([
            ("accounts", z::array(social_account())),
            ("account", social_account().nullable().describe("The first account connected, when the sign-in gave several.")),
            ("signInUrl", z::string().nullable()),
        ]),
        tables: vec!["social_accounts", "campaign_targets"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("Disconnect it with social-accounts.disconnect: the token goes back to the network and is deleted."),
        sensitive: Some(Sensitivity { applies_to: Some(Arc::new(|input: &Value| input.get("code").is_some())), ..Sensitivity::always(SensitiveKind::KeysPermissionsPayments) }),
        permission: Permission { module: MARKETING, action: RoleAction::ManageSettings },
        copy: COPY,
        examples: vec![json!({ "network": "fake-social", "code": "social-code" }), json!({ "network": "fake-social" })],
        handler: handler(connect),
        ..Tool::default()
    });
    let disconnect_tool = record_tool(Tool {
        name: "social-accounts.disconnect",
        title: "Disconnect a social account",
        description: "Disconnects a social account: its token is deleted, and goes back to the network unless another connected account (here or in another Sub-account) still uses the same person's sign-in; its posts stay on the calendar, and its posts not yet published wait for it to be connected again. Where the network's terms limit how long its data is kept (YouTube at once, Google Business Profile within 30 days), what it answered is then forgotten: the words of posts captured from it, its posts' figures there, and its name, which becomes the network's; the posts themselves stay.",
        input: z::object([("id", ID.clone())]),
        output: social_account(),
        tables: vec!["social_accounts"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("The token was deleted (and given back to the network when nothing else used the sign-in); connect the account again with social-accounts.connect."),
        permission: Permission { module: MARKETING, action: RoleAction::ManageSettings },
        copy: COPY,
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(disconnect),
        ..Tool::default()
    });
    let list_tool = record_tool(Tool {
        name: "social-accounts.list",
        title: "List social accounts",
        description: "The Sub-account's social accounts for posting, with each one's network and status, and the groups an Admin made of them.",
        input: z::object([("status", z::enumeration(&["connected", "needs-reconnect", "disconnected"]).optional())]),
        output: z::object([
            ("accounts", z::array(social_account())),
            ("groups", z::array(z::object([("id", ID.clone()), ("name", z::string()), ("accountIds", z::array(ID.clone()))]))),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MARKETING, action: RoleAction::View },
        copy: COPY,
        examples: vec![json!({}), json!({ "status": "connected" })],
        handler: handler(list),
        ..Tool::default()
    });
    let get_tool = record_tool(Tool {
        name: "social-accounts.get",
        title: "Read a social account",
        description: "One social account for posting: its network, name and status.",
        input: z::object([("id", ID.clone())]),
        output: social_account(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MARKETING, action: RoleAction::View },
        copy: COPY,
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(get),
        ..Tool::default()
    });
    let groups_tool = record_tool(Tool {
        name: "social-accounts.groups.update",
        title: "Group social accounts",
        description: "Makes or changes a group of social accounts to post to together (picked as one in a new post): without id the group of that name (made when there is none), with id that group; an empty list of accounts or deleted true removes it (undo brings it back).",
        input: z::object([
            ("id", ID.clone().optional()),
            ("name", z::string().trim().min(1).max(100).optional()),
            ("accountIds", z::array(ID.clone()).max(100).optional()),
            ("deleted", z::boolean().optional()),
        ]),
        output: z::object([("id", ID.clone()), ("name", z::string()), ("accountIds", z::array(ID.clone())), ("deleted", z::boolean())]),
        tables: vec!["social_account_groups"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MARKETING, action: RoleAction::ManageSettings },
        copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("Names the Sub-account's own accounts.") },
        examples: vec![json!({ "name": "All pages" }), json!({ "name": "Main pages", "deleted": false })],
        handler: handler(groups_update),
        ..Tool::default()
    });
    let kind = account_kind();
    let offered_tool = record_tool(Tool {
        name: "social-accounts.networks",
        title: "List the social networks you can connect",
        description: "The social networks this install can connect now (networks), and those it lists as coming soon (comingSoon: each one's name, label and kind; social-accounts.connect refuses them, saying they are not available yet). Each network it can connect comes with its name (what social-accounts.connect takes), label, kind of account, whether its sign-in hands the code back to the app by itself (signIn; otherwise the sign-in shows a code to give connect), whether its terms close it to outside agents or let them only draft, its rules for a post (text length, images and videos, video length, file size, whether it needs media, first comments), so a composer can count against them before social.posts.validate, and the settings a person sets on a post for it (settings: TikTok's privacy level, comments, duets and stitches; YouTube's title, visibility, category, made for kids and tags). Each setting is kept in an account's version as options[key] once chosen (choice: one of choices' values; switch: true or false; text: at most maxLength characters); while unset the network does what unset says, and only it may be offered for the media named (media).",
        input: z::object([]),
        output: z::object([
            (
                "networks",
                z::array(z::object([
                    ("name", z::string()),
                    ("label", z::string()),
                    ("kind", kind.clone()),
                    ("signIn", z::boolean()),
                    ("closedToOutsideAgents", z::boolean()),
                    ("outsideAgentsDraftOnly", z::boolean()),
                    (
                        "rules",
                        z::object([
                            ("maxText", z::number().int()),
                            ("maxImages", z::number().int()),
                            ("maxVideos", z::number().int()),
                            ("maxVideoSeconds", z::number().nullable()),
                            ("maxBytes", z::number().nullable()),
                            ("needsMedia", z::boolean()),
                            ("firstComment", z::boolean()),
                        ]),
                    ),
                    (
                        "settings",
                        z::array(z::object([
                            ("key", z::string()),
                            ("label", z::string()),
                            ("kind", z::enumeration(&["choice", "switch", "text"])),
                            ("choices", z::array(z::object([("value", z::string()), ("label", z::string())]))),
                            ("maxLength", z::number().int().nullable()),
                            ("unset", z::string()),
                            ("unsetValue", z::boolean().nullable()),
                            ("help", z::string().nullable()),
                            ("media", z::enumeration(&["image", "video"]).nullable()),
                        ])),
                    ),
                ])),
            ),
            ("comingSoon", z::array(z::object([("name", z::string()), ("label", z::string()), ("kind", kind)]))),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MARKETING, action: RoleAction::View },
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("What the install offers, not configuration of a Sub-account.") },
        examples: vec![json!({})],
        handler: handler(offered),
        ..Tool::default()
    });
    let signed_in_tool = record_tool(Tool {
        name: "social-accounts.signed-in-elsewhere",
        title: "Refresh the social accounts a Meta sign-in covers",
        description: "For the platform's event relay only: when a person signs in with Meta to connect a Channel account in Conversations, the same sign-in refreshes the Facebook Pages and Instagram accounts already here for posting that it covers and lets post (those a person disconnected stay so): they read connected again, and their waiting posts go. A sign-in to another Meta app than the one posting uses, or one that does not allow posting, changes nothing.",
        input: madops_base::event_jobs::event_job_input(),
        output: z::object([("accounts", z::array(social_account()))]),
        tables: vec!["social_accounts", "campaign_targets"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Disconnect an account with social-accounts.disconnect."),
        permission: Permission { module: MARKETING, action: RoleAction::ManageSettings },
        principals: vec![madops_base::tenant::PrincipalKind::System],
        copy: COPY,
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "channel-accounts.signed-in", "recordKind": "sign-in", "recordId": EXAMPLE_ID })],
        on_events: vec!["channel-accounts.signed-in"],
        handler: handler(signed_in_elsewhere),
        ..Tool::default()
    });
    vec![connect_tool, disconnect_tool, list_tool, get_tool, groups_tool, offered_tool, signed_in_tool]
}
