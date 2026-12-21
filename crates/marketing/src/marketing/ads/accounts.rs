// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{BusinessEventInput, Ctx, OutsideAgain, kept};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, acting_user, db_of, invalid, place_of, record_tool};
use madops_base::secrets::{PutSecret, secrets};
use madops_base::seams::engine::cancel_events;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, UndoRule, handler};
use madops_base::z::{self, value_string};
use serde_json::{Value, json};

use crate::marketing::accounts::{place_json, sign_in_context, sign_in_link, started_by};
use crate::marketing::ads::common::{
    AD_ACCOUNT, AD_SYNC_TOOL, AD_TOKEN, AdNets, ad_account_here, ad_account_out, ad_networks_of, closed_to_caller, connection, keep_ad_sync, makes_ads_from, read_whole_next, reconnect_key,
};
use crate::marketing::common::instant;
use crate::objects::{Row, change_row, field, id_of, insert_row, log_change, obj, principal_of, reconnect_row, row_of, rows_of, str_list, text};
use crate::outside::{again, outside};
use crate::providers::Net;

#[allow(clippy::too_many_arguments)]
async fn connect_ad_accounts(ctx: &Ctx, place: &Place, nets: &AdNets, network_name: &str, code: &str, own_credentials: Option<bool>, state: Option<&str>, meta_ad_account_id: Option<&str>) -> Result<Vec<Row>, Error> {
    let Some(network) = nets.get(network_name).cloned() else {
        return Err(invalid("network", format!("{network_name} cannot be connected here.")).into());
    };
    let signed_in = sign_in_context(&network, &place_json(place), state).await?;
    let (net, given) = (network.clone(), code.to_owned());
    let mut args = vec![json!(given), signed_in];
    if let Some(id) = meta_ad_account_id {
        args.push(json!(id));
    }
    let answer = outside(ctx, again(OutsideAgain::ChecksFirst), move || async move { net.call("connect", args).await.map_err(Error::from) }).await?;
    let db = db_of(ctx)?;
    let label = network.label();
    if answer["ok"].as_bool() != Some(true) {
        return Err(invalid("code", format!("{label} refused the sign-in: {}", value_string(&answer["reason"]))).into());
    }
    let rights = str_list(&answer["rights"]);
    let accounts = answer["accounts"].as_array().cloned().unwrap_or_default();
    let connectable: Vec<(Value, &'static str)> = accounts
        .iter()
        .filter_map(|account| {
            let own = if account.get("rights").is_some_and(|r| !r.is_null()) { str_list(&account["rights"]) } else { rights.clone() };
            makes_ads_from(&own).map(|m| (account.clone(), m))
        })
        .collect();
    if connectable.is_empty() && (!accounts.is_empty() || makes_ads_from(&rights).is_none()) {
        return Err(invalid("code", format!("{label}'s sign-in did not grant the right to manage ads (\"ads\"), which connecting an ad account needs; sign in again and allow it.")).into());
    }
    if accounts.is_empty() {
        return Err(invalid("code", format!("{label}'s sign-in gave no ad account to connect.")).into());
    }
    let pages: Vec<Value> = answer["pages"].as_array().cloned().unwrap_or_default().iter().map(|p| json!({ "ref": p["ref"], "name": p["name"] })).collect();
    let first_page = pages.first().map_or(Value::Null, |p| p["ref"].clone());
    let token = value_string(&answer["token"]);
    let mut out = Vec::new();
    for (account, makes_ads) in connectable {
        let secret_id = secrets::put(db, PutSecret { purpose: AD_TOKEN.into(), value: token.clone(), sub_account_id: None }).await?;
        let existing = db
            .query(
                "SELECT * FROM ad_accounts WHERE sub_account_id = $1 AND account_id = $2 AND network = $3 AND external_ref = $4 FOR UPDATE",
                &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(network.name()), Param::from_value(&account["ref"])],
            )
            .await?
            .first()
            .map(row_of);
        let row = match existing {
            Some(existing) => {
                let held = field(&existing, "default_page_ref");
                let kept_page = if held.is_string() && pages.iter().any(|p| &p["ref"] == held) { held.clone() } else { first_page.clone() };
                let values = obj(vec![
                    ("status", json!("connected")),
                    ("status_reason", Value::Null),
                    ("makes_ads", json!(makes_ads)),
                    ("name", account["name"].clone()),
                    ("currency", account["currency"].clone()),
                    ("time_zone", account["timeZone"].clone()),
                    ("pages", Value::Array(pages.clone())),
                    ("default_page_ref", kept_page),
                    ("own_credentials", json!(own_credentials.unwrap_or(field(&existing, "own_credentials").as_bool() == Some(true)))),
                    ("connected_by", json!(principal_of(ctx))),
                    ("connected_at", json!(madops_base::json::iso_ms(ctx.now()))),
                ]);
                let row = reconnect_row(ctx, db, place, &AD_ACCOUNT, &existing, &secret_id, &values).await?;
                if field(&existing, "status").as_str() != Some("connected") {
                    let id = id_of(&existing);
                    ctx.activity.event(BusinessEventInput::new("marketing.ad-account.reconnected", obj(vec![("adAccountId", json!(id)), ("attentionResolved", json!(reconnect_key(&id)))])));
                }
                row
            }
            None => {
                let row = insert_row(
                    db,
                    place,
                    &AD_ACCOUNT,
                    &obj(vec![
                        ("id", json!(madops_base::ids::new_id())),
                        ("network", json!(network.name())),
                        ("name", account["name"].clone()),
                        ("external_ref", account["ref"].clone()),
                        ("currency", account["currency"].clone()),
                        ("time_zone", account["timeZone"].clone()),
                        ("pages", Value::Array(pages.clone())),
                        ("default_page_ref", first_page.clone()),
                        ("status", json!("connected")),
                        ("status_reason", Value::Null),
                        ("makes_ads", json!(makes_ads)),
                        ("token_secret_id", json!(secret_id)),
                        ("own_credentials", json!(own_credentials.unwrap_or(false))),
                        ("connected_by", json!(principal_of(ctx))),
                        ("connected_at", json!(madops_base::json::iso_ms(ctx.now()))),
                    ]),
                )
                .await?;
                log_change(ctx, &AD_ACCOUNT, None, &row);
                row
            }
        };
        ctx.activity.event(BusinessEventInput::new("marketing.ad-account.connected", obj(vec![("adAccountId", json!(id_of(&row))), ("network", json!(network.name()))])));
        keep_ad_sync(db, ctx, &id_of(&row), None).await?;
        out.push(row);
    }
    Ok(out)
}

async fn ad_accounts_connect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let name = text(&input["network"]);
    let Some(network) = nets.get(&name).cloned() else {
        let all: Vec<String> = nets.all.iter().map(Net::name).collect();
        let listed = if all.is_empty() { "none".to_owned() } else { all.join(", ") };
        return Err(invalid("network", format!("{name} cannot be connected here: no provider for it is set up. Ad networks: {listed}.")).into());
    };
    if input.get("metaAdAccountId").is_some() && network.name() != "meta-ads" {
        return Err(invalid("metaAdAccountId", "Choose Meta Ads to specify a Meta ad account ID.").into());
    }
    let Some(code) = input.get("code").and_then(Value::as_str) else {
        let url = sign_in_link(db_of(&ctx)?, &started_by(&place, acting_user(&ctx.tenant)), &network).await?;
        return Ok(kept(&ctx, json!({ "adAccounts": [], "adAccount": null, "signInUrl": url })));
    };
    let connected = connect_ad_accounts(
        &ctx,
        &place,
        &nets,
        &network.name(),
        code,
        input.get("ownCredentials").and_then(Value::as_bool),
        input.get("state").and_then(Value::as_str),
        input.get("metaAdAccountId").and_then(Value::as_str),
    )
    .await?;
    let out: Vec<Value> = connected.iter().map(|r| ad_account_out(&nets, r)).collect();
    let first = out.first().cloned().unwrap_or(Value::Null);
    Ok(json!({ "adAccounts": out, "adAccount": first, "signInUrl": null }))
}

async fn ad_accounts_disconnect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let id = text(&input["id"]);
    let first = ad_account_here(&ctx, db_of(&ctx)?, &place, &nets, &id, false).await?;
    if field(&first, "status").as_str() == Some("disconnected") {
        return Ok(kept(&ctx, ad_account_out(&nets, &first)));
    }
    let network = nets.get(&value_string(field(&first, "network"))).cloned();
    let token = match field(&first, "token_secret_id").as_str() {
        None => None,
        Some(held) => secrets::get(db_of(&ctx)?, held, AD_TOKEN).await?,
    };
    if let (Some(token), Some(network)) = (token, network) {
        outside(&ctx, again(OutsideAgain::ChecksFirst), move || async move { network.call("revoke", vec![json!(token)]).await.map_err(Error::from) }).await?;
    }
    let db = db_of(&ctx)?;
    let account = ad_account_here(&ctx, db, &place, &nets, &id, true).await?;
    if field(&account, "status").as_str() == Some("disconnected") {
        return Ok(kept(&ctx, ad_account_out(&nets, &account)));
    }
    let secret_id = field(&account, "token_secret_id").as_str().map(str::to_owned);
    change_row(&ctx, db, &place, &AD_ACCOUNT, &account, &obj(vec![("status", json!("disconnected")), ("status_reason", Value::Null)]), false).await?;
    let account_id = id_of(&account);
    let after = db
        .query(
            "UPDATE ad_accounts SET token_secret_id = NULL WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(account_id.as_str())],
        )
        .await?
        .first()
        .map(row_of);
    if let Some(secret_id) = secret_id {
        secrets::delete(db, &secret_id).await?;
    }
    cancel_events(db, &format!("{AD_SYNC_TOOL}:{account_id}")).await?;
    ctx.activity.event(BusinessEventInput::new("marketing.ad-account.disconnected", obj(vec![("adAccountId", json!(account_id)), ("attentionResolved", json!(reconnect_key(&account_id)))])));
    Ok(ad_account_out(&nets, after.as_ref().unwrap_or(&account)))
}

async fn ad_accounts_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let id = text(&input["id"]);
    let mut before = ad_account_here(&ctx, db_of(&ctx)?, &place, &nets, &id, true).await?;
    if let Some(dataset) = input.get("datasetRef").and_then(Value::as_str)
        && field(&before, "dataset_ref").as_str() != Some(dataset)
    {
        let name = value_string(field(&before, "network"));
        let network = nets.get(&name).filter(|n| n.has("datasets")).cloned();
        let Some(network) = network else {
            let label = nets.get(&name).map_or(name.clone(), Net::label);
            return Err(invalid("datasetRef", format!("{label} takes no choice of dataset: its conversions go where the network sends them.")).into());
        };
        let link = connection(Some(&ctx), db_of(&ctx)?, &nets, &before, false).await?;
        let net = network.clone();
        let answer = outside(&ctx, again(OutsideAgain::Reads), move || async move { net.call("datasets", vec![json!(link.token), json!(link.ref_)]).await.map_err(Error::from) }).await?;
        if answer["ok"].as_bool() != Some(true) {
            return Err(invalid("datasetRef", format!("{} could not list its datasets just now, so none can be picked: {}", network.label(), value_string(&answer["reason"]))).into());
        }
        let datasets = answer["datasets"].as_array().cloned().unwrap_or_default();
        if !datasets.iter().any(|d| d["ref"].as_str() == Some(dataset)) {
            let held: Vec<String> = datasets.iter().map(|d| format!("{} ({})", value_string(&d["name"]), value_string(&d["ref"]))).collect();
            let held = if held.is_empty() { "none".to_owned() } else { held.join(", ") };
            return Err(invalid("datasetRef", format!("{} holds no dataset \"{dataset}\" for this ad account. It holds: {held}.", network.label())).into());
        }
        before = ad_account_here(&ctx, db_of(&ctx)?, &place, &nets, &id, true).await?;
    }
    let db = db_of(&ctx)?;
    let mut values = obj(vec![]);
    if let Some(page) = input.get("defaultPageRef") {
        let pages = field(&before, "pages").as_array().cloned().unwrap_or_default();
        if !page.is_null() && !pages.iter().any(|p| &p["ref"] == page) {
            let refs: Vec<String> = pages.iter().map(|p| value_string(&p["ref"])).collect();
            let refs = if refs.is_empty() { "none".to_owned() } else { refs.join(", ") };
            return Err(invalid("defaultPageRef", format!("That page is not one this ad account's sign-in offered: {refs}.")).into());
        }
        values.insert("default_page_ref".into(), page.clone());
    }
    if let Some(sync) = input.get("syncCampaigns") {
        values.insert("sync_campaigns".into(), sync.clone());
    }
    if let Some(dataset) = input.get("datasetRef") {
        values.insert("dataset_ref".into(), dataset.clone());
    }
    let (row, changed) = change_row(&ctx, db, &place, &AD_ACCOUNT, &before, &values, false).await?;
    if input.get("syncCampaigns").and_then(Value::as_bool) == Some(true) && field(&before, "sync_campaigns").as_bool() == Some(false) {
        read_whole_next(db, &place, &id_of(&row)).await?;
    }
    Ok(if changed { ad_account_out(&nets, &row) } else { kept(&ctx, ad_account_out(&nets, &row)) })
}

async fn ad_accounts_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let found = rows_of(
        &db_of(&ctx)?
            .query(
                "SELECT * FROM ad_accounts WHERE sub_account_id = $1 AND account_id = $2 AND ($3::text IS NULL OR status = $3) ORDER BY connected_at, id",
                &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from_value(input.get("status").unwrap_or(&Value::Null))],
            )
            .await?,
    );
    let open: Vec<Value> = found.iter().filter(|r| !closed_to_caller(&ctx, &nets, r)).map(|r| ad_account_out(&nets, r)).collect();
    Ok(json!({ "adAccounts": open }))
}

async fn ad_accounts_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let nets = ad_networks_of(&ctx).await?;
    let row = ad_account_here(&ctx, db_of(&ctx)?, &place_of(&ctx.tenant)?, &nets, &text(&input["id"]), false).await?;
    Ok(ad_account_out(&nets, &row))
}

fn copied(value: &Value) -> Value {
    if value.is_array() { value.clone() } else { json!([]) }
}

fn or_one(value: &Value) -> Value {
    match value {
        Value::Null => json!({ "min": 1, "max": 1 }),
        other => other.clone(),
    }
}

async fn ad_accounts_networks(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let nets = ad_networks_of(&ctx).await?;
    let out: Vec<Value> = nets
        .all
        .iter()
        .map(|n| {
            let r = n.fact("rules");
            json!({
                "name": n.name(),
                "label": n.label(),
                "signIn": n.has("signIn.authorize"),
                "closedToOutsideAgents": n.fact("closedToOutsideAgents"),
                "rules": {
                    "createsPaused": r["createsPaused"].as_bool() == Some(true),
                    "placements": copied(&r["placements"]),
                    "objectives": copied(&r["objectives"]),
                    "leadObjectives": copied(&r["leadObjectives"]),
                    "maxHeadline": r["maxHeadline"],
                    "maxText": r["maxText"],
                    "minDailyBudgetMicros": r["minDailyBudgetMicros"],
                    "minAudience": r["minAudience"],
                    "targeting": copied(&r["targeting"]),
                    "needsCountries": r["needsCountries"].as_bool() == Some(true),
                    "headlines": or_one(&r["headlines"]),
                    "texts": or_one(&r["texts"]),
                    "needsLink": r["needsLink"].as_bool() == Some(true),
                    "callsToAction": if r.get("callsToAction").is_none() { Value::Null } else { copied(&r["callsToAction"]) },
                    "budgetLevels": if r["budgetLevels"].is_array() { r["budgetLevels"].clone() } else { json!(["campaign"]) },
                    "specialAdCategories": copied(&r["specialAdCategories"]),
                    "conversionLocations": copied(&r["conversionLocations"]),
                    "placementChoices": copied(&r["placementChoices"]),
                    "descriptions": r.get("descriptions").cloned().unwrap_or(Value::Null),
                    "carousel": r.get("carousel").cloned().unwrap_or(Value::Null),
                    "instagram": r["instagram"].as_bool() == Some(true),
                },
            })
        })
        .collect();
    Ok(json!({ "networks": out }))
}

async fn ad_accounts_datasets(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let db = db_of(&ctx)?;
    let account = ad_account_here(&ctx, db, &place, &nets, &text(&input["id"]), false).await?;
    let Some(network) = nets.get(&value_string(field(&account, "network"))).filter(|n| n.has("datasets")).cloned() else {
        return Ok(json!({ "datasets": [] }));
    };
    let link = connection(Some(&ctx), db, &nets, &account, false).await?;
    let net = network.clone();
    let answer = outside(&ctx, again(OutsideAgain::Reads), move || async move { net.call("datasets", vec![json!(link.token), json!(link.ref_)]).await.map_err(Error::from) }).await?;
    if answer["ok"].as_bool() != Some(true) {
        return Err(invalid("id", format!("{} could not list its datasets just now: {}", network.label(), value_string(&answer["reason"]))).into());
    }
    let out: Vec<Value> = answer["datasets"].as_array().cloned().unwrap_or_default().iter().map(|d| json!({ "ref": d["ref"], "name": d["name"], "kind": d["kind"] })).collect();
    Ok(json!({ "datasets": out }))
}

pub fn ad_account_tools() -> Vec<Tool> {
    vec![
        // ad-accounts.connect
        record_tool(Tool {
            name: "ad-accounts.connect",
            title: "Connect ad accounts",
            description: "Connects ad accounts through the ad network's own sign-in. Without code it answers the sign-in link for a person to finish, and connects nothing; with the code the sign-in handed back (and its state, where the link carried one) it connects the ad accounts the person chose (the sign-in must grant ad rights), each with its currency, time zone and the pages its ads can run as. An ad account already here signs in afresh. Tokens are never shown. An agent's connect needs a person's approval, since it stores a key.",
            input: z::object([("network", z::string().min(1).max(63)), ("code", z::string().min(1).max(4000).optional()), ("metaAdAccountId", z::string().regex("^\\d{1,32}$", None).optional().describe("Connect only this numeric Meta ad account ID among the accounts Facebook grants.")), ("ownCredentials", z::boolean().optional().describe("The business signed in with its own developer credentials for this network, which opens its ad tools to outside agents.")), ("state", z::string().min(1).max(2000).optional().describe("The state the network's sign-in handed back with the code, for a network whose link carries one."))]),
            output: z::object([("adAccounts", z::array(z::object([("id", ID.clone()), ("network", z::string()), ("networkLabel", z::string()), ("name", z::string()), ("currency", z::string()), ("timeZone", z::string()), ("pages", z::array(z::object([("ref", z::string()), ("name", z::string())]))), ("defaultPageRef", z::string().nullable()), ("status", z::enumeration(&["connected", "needs-reconnect", "disconnected"])), ("statusReason", z::string().nullable()), ("makesAds", z::enumeration(&["yes", "unverified", "no"]).describe("What its sign-in may do at the network, as the network said: make ads (yes); read its ads and figures only (no), where publishing or changing an ad is refused before the network is asked; or read them, making ads not shown either way (unverified) until an ad published there shows it.")), ("ownCredentials", z::boolean()), ("syncCampaigns", z::boolean().describe("Campaigns made in the network's own ad manager are brought in.")), ("datasetRef", z::string().nullable().describe("The dataset its conversions go to (ad-accounts.datasets); the network's first when null.")), ("connectedAt", instant()), ("syncedAt", instant().nullable())]))), ("adAccount", z::object([("id", ID.clone()), ("network", z::string()), ("networkLabel", z::string()), ("name", z::string()), ("currency", z::string()), ("timeZone", z::string()), ("pages", z::array(z::object([("ref", z::string()), ("name", z::string())]))), ("defaultPageRef", z::string().nullable()), ("status", z::enumeration(&["connected", "needs-reconnect", "disconnected"])), ("statusReason", z::string().nullable()), ("makesAds", z::enumeration(&["yes", "unverified", "no"]).describe("What its sign-in may do at the network, as the network said: make ads (yes); read its ads and figures only (no), where publishing or changing an ad is refused before the network is asked; or read them, making ads not shown either way (unverified) until an ad published there shows it.")), ("ownCredentials", z::boolean()), ("syncCampaigns", z::boolean().describe("Campaigns made in the network's own ad manager are brought in.")), ("datasetRef", z::string().nullable().describe("The dataset its conversions go to (ad-accounts.datasets); the network's first when null.")), ("connectedAt", instant()), ("syncedAt", instant().nullable())]).nullable().describe("The first ad account connected.")), ("signInUrl", z::string().nullable())]),
            tables: vec!["ad_accounts"],
            action_class: ActionClass::Compensatable,
            undo: UndoRule::none("Disconnect it with ad-accounts.disconnect: the token goes back to the network and is deleted."),
            sensitive: Some(Sensitivity { applies_to: Some(Arc::new(|input: &Value| input.get("code").is_some())), ..Sensitivity::always(SensitiveKind::KeysPermissionsPayments) }),
            permission: Permission { module: "marketing", action: RoleAction::ManageSettings },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A connection holds a key of one Sub-account.") },
            examples: vec![json!({ "network": "fake-ads", "code": "ads-code" }), json!({ "network": "fake-ads" })],
            handler: handler(ad_accounts_connect),
            ..Tool::default()
        }),
        // ad-accounts.disconnect
        record_tool(Tool {
            name: "ad-accounts.disconnect",
            title: "Disconnect an ad account",
            description: "Disconnects an ad account: its token goes back to the network and is deleted, and its ads stay on the calendar but stop updating. Its ads keep running at the network as they are.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("network", z::string()), ("networkLabel", z::string()), ("name", z::string()), ("currency", z::string()), ("timeZone", z::string()), ("pages", z::array(z::object([("ref", z::string()), ("name", z::string())]))), ("defaultPageRef", z::string().nullable()), ("status", z::enumeration(&["connected", "needs-reconnect", "disconnected"])), ("statusReason", z::string().nullable()), ("makesAds", z::enumeration(&["yes", "unverified", "no"]).describe("What its sign-in may do at the network, as the network said: make ads (yes); read its ads and figures only (no), where publishing or changing an ad is refused before the network is asked; or read them, making ads not shown either way (unverified) until an ad published there shows it.")), ("ownCredentials", z::boolean()), ("syncCampaigns", z::boolean().describe("Campaigns made in the network's own ad manager are brought in.")), ("datasetRef", z::string().nullable().describe("The dataset its conversions go to (ad-accounts.datasets); the network's first when null.")), ("connectedAt", instant()), ("syncedAt", instant().nullable())]),
            tables: vec!["ad_accounts"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("The token went back to the network; connect the ad account again with ad-accounts.connect."),
            permission: Permission { module: "marketing", action: RoleAction::ManageSettings },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A connection holds a key of one Sub-account.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(ad_accounts_disconnect),
            ..Tool::default()
        }),
        // ad-accounts.update
        record_tool(Tool {
            name: "ad-accounts.update",
            title: "Change an ad account's settings",
            description: "Changes the page an ad account's ads run as by default (one of the pages its sign-in offered), whether campaigns made in the network's own ad manager are brought in (syncCampaigns, on by default; off, only those made here are read, with their figures), and the dataset its conversions go to (one the network holds, from ad-accounts.datasets). Undo puts the earlier settings back.",
            input: z::object([("id", ID.clone()), ("defaultPageRef", z::string().min(1).max(500).nullable().optional()), ("syncCampaigns", z::boolean().optional()), ("datasetRef", z::string().min(1).max(200).nullable().optional().describe("The dataset its conversions go to (ad-accounts.datasets); null for the network's first."))]),
            output: z::object([("id", ID.clone()), ("network", z::string()), ("networkLabel", z::string()), ("name", z::string()), ("currency", z::string()), ("timeZone", z::string()), ("pages", z::array(z::object([("ref", z::string()), ("name", z::string())]))), ("defaultPageRef", z::string().nullable()), ("status", z::enumeration(&["connected", "needs-reconnect", "disconnected"])), ("statusReason", z::string().nullable()), ("makesAds", z::enumeration(&["yes", "unverified", "no"]).describe("What its sign-in may do at the network, as the network said: make ads (yes); read its ads and figures only (no), where publishing or changing an ad is refused before the network is asked; or read them, making ads not shown either way (unverified) until an ad published there shows it.")), ("ownCredentials", z::boolean()), ("syncCampaigns", z::boolean().describe("Campaigns made in the network's own ad manager are brought in.")), ("datasetRef", z::string().nullable().describe("The dataset its conversions go to (ad-accounts.datasets); the network's first when null.")), ("connectedAt", instant()), ("syncedAt", instant().nullable())]),
            tables: vec!["ad_accounts"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::ManageSettings },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A connection holds a key of one Sub-account.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "defaultPageRef": null })],
            handler: handler(ad_accounts_update),
            ..Tool::default()
        }),
        // ad-accounts.list
        record_tool(Tool {
            name: "ad-accounts.list",
            title: "List ad accounts",
            description: "The Sub-account's ad accounts with each one's network, currency, time zone, default page and status. An outside agent is not shown those of networks closed to it.",
            input: z::object([("status", z::enumeration(&["connected", "needs-reconnect", "disconnected"]).optional())]),
            output: z::object([("adAccounts", z::array(z::object([("id", ID.clone()), ("network", z::string()), ("networkLabel", z::string()), ("name", z::string()), ("currency", z::string()), ("timeZone", z::string()), ("pages", z::array(z::object([("ref", z::string()), ("name", z::string())]))), ("defaultPageRef", z::string().nullable()), ("status", z::enumeration(&["connected", "needs-reconnect", "disconnected"])), ("statusReason", z::string().nullable()), ("makesAds", z::enumeration(&["yes", "unverified", "no"]).describe("What its sign-in may do at the network, as the network said: make ads (yes); read its ads and figures only (no), where publishing or changing an ad is refused before the network is asked; or read them, making ads not shown either way (unverified) until an ad published there shows it.")), ("ownCredentials", z::boolean()), ("syncCampaigns", z::boolean().describe("Campaigns made in the network's own ad manager are brought in.")), ("datasetRef", z::string().nullable().describe("The dataset its conversions go to (ad-accounts.datasets); the network's first when null.")), ("connectedAt", instant()), ("syncedAt", instant().nullable())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A connection holds a key of one Sub-account.") },
            examples: vec![json!({  }), json!({ "status": "connected" })],
            handler: handler(ad_accounts_list),
            ..Tool::default()
        }),
        // ad-accounts.get
        record_tool(Tool {
            name: "ad-accounts.get",
            title: "Read an ad account",
            description: "One ad account: its network, currency, time zone, pages and status.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("network", z::string()), ("networkLabel", z::string()), ("name", z::string()), ("currency", z::string()), ("timeZone", z::string()), ("pages", z::array(z::object([("ref", z::string()), ("name", z::string())]))), ("defaultPageRef", z::string().nullable()), ("status", z::enumeration(&["connected", "needs-reconnect", "disconnected"])), ("statusReason", z::string().nullable()), ("makesAds", z::enumeration(&["yes", "unverified", "no"]).describe("What its sign-in may do at the network, as the network said: make ads (yes); read its ads and figures only (no), where publishing or changing an ad is refused before the network is asked; or read them, making ads not shown either way (unverified) until an ad published there shows it.")), ("ownCredentials", z::boolean()), ("syncCampaigns", z::boolean().describe("Campaigns made in the network's own ad manager are brought in.")), ("datasetRef", z::string().nullable().describe("The dataset its conversions go to (ad-accounts.datasets); the network's first when null.")), ("connectedAt", instant()), ("syncedAt", instant().nullable())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A connection holds a key of one Sub-account.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(ad_accounts_get),
            ..Tool::default()
        }),
        // ad-accounts.networks
        record_tool(Tool {
            name: "ad-accounts.networks",
            title: "List the ad networks you can connect",
            description: "The ad networks this install can connect, each with its name (what ad-accounts.connect takes), label, whether its sign-in hands the code back to the app by itself (signIn; otherwise it shows a code to give connect), whether its terms close its ad tools to outside agents, and its rules for an ad (placements, objectives and those that need a lead form, headline and text lengths, the least daily budget in micros, the least audience size, the targeting an Ad set takes, how many headlines and texts a creative needs, whether it needs a link, and its calls to action), so an ad's form offers only what it takes.",
            input: z::object([]),
            output: z::object([("networks", z::array(z::object([("name", z::string()), ("label", z::string()), ("signIn", z::boolean()), ("closedToOutsideAgents", z::boolean()), ("rules", z::object([("createsPaused", z::boolean().optional()), ("placements", z::array(z::string())), ("objectives", z::array(z::string())), ("leadObjectives", z::array(z::string())), ("maxHeadline", z::number().int()), ("maxText", z::number().int()), ("minDailyBudgetMicros", z::number().int()), ("minAudience", z::number().int()), ("targeting", z::array(z::enumeration(&["countries", "age", "keywords", "genders", "languages", "places", "interests"])).describe("The targeting an Ad set takes there (places, languages and interests by the ids ad-targeting.search finds).")), ("budgetLevels", z::array(z::enumeration(&["campaign", "ad-set"])).describe("Where the budget may sit.")), ("specialAdCategories", z::array(z::string())), ("conversionLocations", z::array(z::string())), ("placementChoices", z::array(z::string()).describe("Placements an Ad set may pick by hand; none: automatic only.")), ("descriptions", z::object([("min", z::number().int()), ("max", z::number().int()), ("maxLength", z::number().int())]).nullable()), ("carousel", z::object([("min", z::number().int()), ("max", z::number().int())]).nullable()), ("instagram", z::boolean()), ("needsCountries", z::boolean()), ("headlines", z::object([("min", z::number().int()), ("max", z::number().int())]).describe("How many headlines a creative needs and takes in all.")), ("texts", z::object([("min", z::number().int()), ("max", z::number().int())])), ("needsLink", z::boolean()), ("callsToAction", z::array(z::string()).nullable().describe("The calls to action a creative may name; any when null."))]))])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("What the install offers, not configuration of a Sub-account.") },
            examples: vec![json!({  })],
            handler: handler(ad_accounts_networks),
            ..Tool::default()
        }),
        // ad-accounts.datasets
        record_tool(Tool {
            name: "ad-accounts.datasets",
            title: "List an ad account's datasets",
            description: "The datasets an ad account's conversions may go to at its network (Meta's pixels, Google's conversion actions), each with its ref, name and kind, to choose one with ad-accounts.update's datasetRef. Asks the network each time.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("datasets", z::array(z::object([("ref", z::string()), ("name", z::string()), ("kind", z::string().nullable())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A connection holds a key of one Sub-account.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(ad_accounts_datasets),
            ..Tool::default()
        }),
    ]
}
