// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use crate::gateway::{OWN_KEY_KIND, OWN_KEY_PURPOSE, OwnKeyRow, own_key_attention_key, slow};
use crate::models::{ListedModel, TEXT_LEVELS};
use crate::shapes::obj;
use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::context::{BusinessEventInput, CallResult, ChangeLine, kept};
use madops_base::db::{Db, Row};
use madops_base::error::Error;
use madops_base::error::ToolError;
use madops_base::kit::not_a_guess;
use madops_base::params;
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::{Place, acting_user, db_of, invalid, one, place_of};
use madops_base::seams::declared::account::{SwitchSetBy, ai_switches};
use madops_base::secrets::{PutSecret, secrets};
use madops_base::shared::ai::{AI_FEATURES, ai_feature_name, is_ai_feature};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolScope, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

pub const OWN_KEY_WORDING_VERSION: &str = "2026-11-07";

pub fn own_key_wording_text() -> String {
    [
        "Using your own provider key is an advanced setting. Before you connect it:",
        "- An AI model we have not tested may behave differently from ours.",
        "- Our protections, retries in other regions and fallbacks don't apply to calls on your key.",
        "- Your provider's terms cover the data sent to it, and its bill covers what you use; we charge nothing for those calls.",
        "You accept responsibility for that provider account, its compliance and its costs.",
        "You can keep using our models instead, which need no setup.",
    ]
    .join("\n")
}

fn own_key_wording() -> Value {
    json!({ "version": OWN_KEY_WORDING_VERSION, "text": own_key_wording_text() })
}

const SWITCH_TOOL: &str = "clients.features.set";
const REFRESH_LIMIT: Duration = Duration::from_secs(5);
const KEY_COLUMNS: &str = "provider, key_secret_id::text, last4, connected_by, connected_at, wording_version, status, failure, version::text, text_model, thinking, models, (models_at IS NULL OR models_at < now() - interval '1 hour') AS stale";

async fn key_row(db: &Db, place: &Place, lock: bool) -> Result<Option<Row>, Error> {
    one(
        db,
        &format!(
            "SELECT {KEY_COLUMNS} FROM ai_own_keys WHERE sub_account_id = $1 AND account_id = $2{}",
            if lock { " FOR UPDATE" } else { "" }
        ),
        params![&place.sub_account_id, &place.account_id],
    )
    .await
}

fn version_of(row: &Row) -> i64 {
    row.str("version").and_then(|v| v.parse().ok()).unwrap_or(0)
}

fn state_of(r: &Row) -> serde_json::Map<String, Value> {
    obj(json!({
        "provider": r.str("provider"),
        "keySecretId": r.str("key_secret_id"),
        "last4": r.str("last4"),
        "connectedBy": r.str("connected_by"),
        "connectedAt": r.str("connected_at"),
        "wordingVersion": r.str("wording_version"),
        "status": r.str("status"),
        "textModel": r.str("text_model"),
        "thinking": r.str("thinking"),
        "models": r.value("models"),
    }))
}

fn own_of(r: &Row) -> OwnKeyRow {
    OwnKeyRow {
        provider: r.string("provider"),
        key_secret_id: r.string("key_secret_id"),
        status: r.string("status"),
        version: r.string("version"),
        text_model: r.str("text_model"),
        thinking: r.str("thinking"),
        models: r.value("models"),
    }
}

async fn running(ctx: &Ctx, own: &OwnKeyRow) -> Result<(String, Vec<String>), Error> {
    let model = crate::state::ai_of(ctx)?.gateway.text_model(ctx, Some(own), None).await?;
    let levels = own.model(&model).map(|m| m.levels).unwrap_or_default();
    Ok((model, levels))
}

async fn key_out(ctx: &Ctx, r: &Row) -> Result<Value, Error> {
    let own = own_of(r);
    let (text_model, levels) = running(ctx, &own).await?;
    let ai = crate::state::ai_of(ctx)?;
    let recommended = ai.gateway.options.own_models.get(&own.provider).and_then(|m| m.get("text")).cloned().unwrap_or_default();
    Ok(json!({
        "provider": own.provider,
        "last4": r.str("last4"),
        "connectedBy": r.str("connected_by"),
        "connectedAt": r.str("connected_at"),
        "wordingVersion": r.str("wording_version"),
        "status": own.status,
        "models": own.text_models().iter().map(ListedModel::to_value).collect::<Vec<_>>(),
        "textModel": own.text_model.unwrap_or(text_model),
        "recommendedModel": recommended,
        "thinking": own.thinking.filter(|level| levels.contains(level)),
    }))
}

async fn own_key_out(ctx: &Ctx, row: Option<&Row>) -> Result<Value, Error> {
    match row {
        Some(row) => key_out(ctx, row).await,
        None => Ok(Value::Null),
    }
}

async fn refresh_models(ctx: &Ctx, place: &Place, own: &OwnKeyRow) -> Result<(), Error> {
    let ai = crate::state::ai_of(ctx)?;
    let Some(port) = ai.gateway.options.own_providers.get(&own.provider).cloned() else { return Ok(()) };
    let (tenant, place, secret_id) = (ctx.tenant.clone(), place.clone(), own.key_secret_id.clone());
    slow(ctx, false, move || async move {
        let database = &ai.platform.database;
        let key = database
            .with_side_tenant(&tenant, |db| {
                let (place, secret_id) = (place.clone(), secret_id.clone());
                async move {
                    let claimed = db
                        .query_opt(
                            "UPDATE ai_own_keys SET models_at = now() - interval '55 minutes'
                              WHERE (sub_account_id, account_id) IN (
                                SELECT sub_account_id, account_id FROM ai_own_keys
                                 WHERE sub_account_id = $1 AND account_id = $2 AND key_secret_id = $3
                                   AND (models_at IS NULL OR models_at < now() - interval '1 hour')
                                   FOR UPDATE SKIP LOCKED)
                            RETURNING provider",
                            params![&place.sub_account_id, &place.account_id, &secret_id],
                        )
                        .await?;
                    match claimed {
                        Some(_) => secrets::get(&db, &secret_id, OWN_KEY_PURPOSE).await,
                        None => Ok(None),
                    }
                }
            })
            .await?;
        let Some(key) = key else { return Ok(()) };
        let Ok(Ok(Ok(models))) = tokio::time::timeout(REFRESH_LIMIT, port.list_models(&key)).await else { return Ok(()) };
        database
            .with_side_tenant(&tenant, |db| async move {
                db.query(
                    "UPDATE ai_own_keys SET models = $4, models_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND key_secret_id = $3",
                    params![&place.sub_account_id, &place.account_id, &secret_id, &models],
                )
                .await?;
                Ok(())
            })
            .await
    })
    .await
}

fn feature_states(switches: &BTreeMap<String, (bool, String)>) -> Value {
    Value::Array(
        AI_FEATURES
            .iter()
            .map(|feature| match switches.get(*feature) {
                None => json!({ "feature": feature, "on": true, "setBy": "default", "subAccountMayChange": true }),
                Some((on, set_by)) => {
                    let set_by = if set_by == "account" {
                        "account"
                    } else if set_by == "default" {
                        "default"
                    } else {
                        "sub-account"
                    };
                    json!({ "feature": feature, "on": on, "setBy": set_by, "subAccountMayChange": set_by != "account" })
                }
            })
            .collect(),
    )
}

async fn switches_of(ctx: &Ctx, place: &Place) -> Result<BTreeMap<String, (bool, String)>, Error> {
    let Some(switches) = ai_switches(&ctx.services.seams()) else { return Ok(BTreeMap::new()) };
    Ok(switches
        .of(&place.account_id, &place.sub_account_id)
        .await?
        .into_iter()
        .map(|(feature, set)| (feature, (set.on, if set.set_by == SwitchSetBy::Account { "account".to_owned() } else { "sub-account".to_owned() })))
        .collect())
}

async fn read(ctx: &Ctx) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let switches = switches_of(ctx, &place).await?;
    let row = key_row(db, &place, false).await?;
    Ok(json!({ "features": feature_states(&switches), "ownKey": own_key_out(ctx, row.as_ref()).await?, "ownKeyWording": own_key_wording() }))
}

async fn ai_settings_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let row = key_row(db_of(&ctx)?, &place, false).await?;
    if let Some(row) = row.filter(|r| r.bool("stale").unwrap_or(false) && r.str("status").as_deref() == Some("working")) {
        refresh_models(&ctx, &place, &own_of(&row)).await?;
    }
    read(&ctx).await
}

async fn ai_settings_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let wanted = input["features"].as_object().cloned().unwrap_or_default();
    if wanted.is_empty() {
        return Err(invalid("features", format!("Choose at least one AI feature to switch: {}.", AI_FEATURES.join(", "))).into());
    }
    for name in madops_base::js::js_keys(&wanted) {
        if !is_ai_feature(Some(name)) {
            return Err(invalid(format!("features.{name}"), format!("There is no AI feature \"{name}\". The features are {}.", AI_FEATURES.join(", "))).into());
        }
    }
    let place = place_of(&ctx.tenant)?;
    let switches = switches_of(&ctx, &place).await?;
    let mut changes = serde_json::Map::new();
    for feature in madops_base::js::js_keys(&wanted) {
        let on = wanted[feature].as_bool().unwrap_or(false);
        let set = switches.get(feature.as_str());
        if set.map_or(true, |(on, _)| *on) == on && (set.is_some() || on) {
            continue;
        }
        if let Some((set_on, set_by)) = set.filter(|(_, by)| by == "account") {
            let _ = set_by;
            let name = ai_feature_name(feature).unwrap_or_default();
            return Err(ToolError::forbidden(format!("The Account switched {name} {} for this Sub-account, so only the Account can change it.", if *set_on { "on" } else { "off" })).into());
        }
        changes.insert(format!("ai.{feature}"), Value::Bool(on));
    }
    if changes.is_empty() {
        return Ok(kept(&ctx, read(&ctx).await?));
    }
    let switched = match ctx.tools().call(SWITCH_TOOL, json!({ "target": { "subAccountId": place.sub_account_id }, "features": changes })).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) => return Err(error.into()),
    };
    let mut now = BTreeMap::new();
    for f in switched["features"].as_array().into_iter().flatten() {
        let module = f["module"].as_str().unwrap_or_default();
        if !module.starts_with("ai.") {
            continue;
        }
        let set_by = f["setBy"].as_str().unwrap_or_default();
        if set_by == "default" {
            continue;
        }
        now.insert(module[3..].to_owned(), (f["on"].as_bool().unwrap_or(false), set_by.to_owned()));
    }
    let row = key_row(db_of(&ctx)?, &place, false).await?;
    Ok(json!({ "features": feature_states(&now), "ownKey": own_key_out(&ctx, row.as_ref()).await?, "ownKeyWording": own_key_wording() }))
}

async fn ai_own_keys_connect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ai = crate::state::ai_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let provider = input["provider"].as_str().unwrap_or_default();
    let api_key = input["apiKey"].as_str().unwrap_or_default();
    let Some(port) = ai.gateway.options.own_providers.get(provider) else {
        let names: Vec<&str> = ai.gateway.options.own_providers.keys().map(String::as_str).collect();
        return Err(invalid("provider", format!("Own keys work for these providers: {}.", names.join(", "))).into());
    };
    let models = match port.list_models(api_key).await? {
        Ok(models) => models,
        Err(reason) => return Err(invalid("apiKey", format!("{provider} refused the key: {reason}")).into()),
    };
    let before = key_row(db, &place, true).await?;
    let mut picked = before.as_ref().map(own_of).filter(|own| own.provider == provider).map(|own| OwnKeyRow { models: models.clone(), ..own });
    if let Some(own) = &mut picked {
        let (model, levels) = running(&ctx, own).await?;
        own.text_model = own.text_model.take().filter(|m| *m == model);
        own.thinking = own.thinking.take().filter(|level| levels.contains(level));
    }
    let (text_model, thinking) = picked.map_or((None, None), |own| (own.text_model, own.thinking));
    let secret_id = secrets::put(db, PutSecret { purpose: OWN_KEY_PURPOSE.into(), value: api_key.into(), sub_account_id: None }).await?;
    let by = acting_user(&ctx.tenant).unwrap_or_else(|| ctx.tenant.principal.id.clone());
    let tail = madops_base::shared::js::slice(api_key, -4, None);
    let pad = 4usize.saturating_sub(madops_base::shared::js::len16(&tail));
    let last4 = format!("{}{tail}", "*".repeat(pad));
    let saved = one(
        db,
        &format!(
            "INSERT INTO ai_own_keys (sub_account_id, account_id, provider, key_secret_id, last4, connected_by, wording_version, models, models_at, text_model, thinking)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now(), $9, $10)
         ON CONFLICT (sub_account_id, account_id) DO UPDATE
           SET provider = EXCLUDED.provider, key_secret_id = EXCLUDED.key_secret_id, last4 = EXCLUDED.last4, connected_by = EXCLUDED.connected_by,
               connected_at = now(), wording_version = EXCLUDED.wording_version, status = 'working', failure = NULL, version = ai_own_keys.version + 1,
               models = EXCLUDED.models, models_at = EXCLUDED.models_at, text_model = EXCLUDED.text_model, thinking = EXCLUDED.thinking
         RETURNING {KEY_COLUMNS}"
        ),
        params![&place.sub_account_id, &place.account_id, provider, &secret_id, &last4, &by, input["wordingVersion"].as_str().unwrap_or_default(), &models, text_model, thinking],
    )
    .await?
    .ok_or_else(|| Error::other("the own key just saved is missing"))?;
    ctx.activity.change(ChangeLine::new(OWN_KEY_KIND, &place.sub_account_id, before.as_ref().map(state_of), Some(state_of(&saved)), before.as_ref().map(version_of), version_of(&saved)));
    ctx.activity.event(BusinessEventInput::new("ai.own-key.connected", obj(json!({ "provider": provider, "attentionResolved": own_key_attention_key(&place.sub_account_id) }))));
    key_out(&ctx, &saved).await
}

async fn ai_own_keys_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(before) = key_row(db, &place, true).await? else {
        return Err(ToolError::not_found("This Sub-account has no AI key of its own. Connect one first.").into());
    };
    let was = own_of(&before);
    let mut now = was.clone();
    if let Some(asked) = input.get("textModel") {
        now.text_model = asked.as_str().map(str::to_owned);
        if let Some(id) = now.text_model.as_deref().filter(|id| !was.text_models().iter().any(|m| m.id == *id)) {
            return Err(invalid("textModel", format!("{} does not list \"{id}\" for this key. ai.settings.get lists the models it can run.", was.provider)).into());
        }
    }
    let (model, levels) = running(&ctx, &now).await?;
    now.thinking = match input.get("thinking") {
        Some(asked) => asked.as_str().map(str::to_owned),
        None => now.thinking.filter(|level| levels.contains(level)),
    };
    if let Some(level) = now.thinking.as_ref().filter(|level| !levels.contains(level)) {
        let can = if levels.is_empty() { "It has no thinking levels.".to_owned() } else { format!("It takes {}.", levels.join(", ")) };
        return Err(invalid("thinking", format!("{model} cannot think at the level \"{level}\". {can}")).into());
    }
    if now == was {
        return Ok(kept(&ctx, key_out(&ctx, &before).await?));
    }
    let saved = one(
        db,
        &format!("UPDATE ai_own_keys SET text_model = $3, thinking = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 RETURNING {KEY_COLUMNS}"),
        params![&place.sub_account_id, &place.account_id, now.text_model.clone(), now.thinking.clone()],
    )
    .await?
    .ok_or_else(|| Error::other("the own key just changed is missing"))?;
    ctx.activity.change(ChangeLine::new(OWN_KEY_KIND, &place.sub_account_id, Some(state_of(&before)), Some(state_of(&saved)), Some(version_of(&before)), version_of(&saved)));
    ctx.activity.event(BusinessEventInput::new("ai.own-key.updated", obj(json!({ "provider": now.provider, "textModel": now.text_model, "thinking": now.thinking }))));
    key_out(&ctx, &saved).await
}

async fn delete_keys(db: &Db, place: &Place) -> Result<(), Error> {
    let held =
        db.query("SELECT id::text FROM secrets.secrets WHERE sub_account_id = $1 AND account_id = $2 AND purpose = $3", params![&place.sub_account_id, &place.account_id, OWN_KEY_PURPOSE]).await?;
    for row in held {
        secrets::delete(db, &row.string("id")).await?;
    }
    Ok(())
}

async fn ai_own_keys_disconnect(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(before) = key_row(db, &place, true).await? else {
        return Ok(kept(&ctx, json!({ "provider": "", "keyDeleted": true })));
    };
    db.query("DELETE FROM ai_own_keys WHERE sub_account_id = $1 AND account_id = $2", params![&place.sub_account_id, &place.account_id]).await?;
    delete_keys(db, &place).await?;
    ctx.activity.change(ChangeLine::new(OWN_KEY_KIND, &place.sub_account_id, Some(state_of(&before)), None, Some(version_of(&before)), version_of(&before) + 1));
    let provider = before.string("provider");
    ctx.activity.event(BusinessEventInput::new("ai.own-key.disconnected", obj(json!({ "provider": provider, "attentionResolved": own_key_attention_key(&place.sub_account_id) }))));
    Ok(json!({ "provider": provider, "keyDeleted": true }))
}

struct OwnKeyUndo;

#[async_trait]
impl RecordUndoTarget for OwnKeyUndo {
    fn right(&self) -> Option<(String, RoleAction)> {
        Some(("ai".into(), RoleAction::ManageSettings))
    }

    async fn lock_version(&self, db: &Db, place: &Place, _id: &str) -> Result<Option<i64>, Error> {
        Ok(key_row(db, place, true).await?.as_ref().map(version_of))
    }

    async fn restore(&self, db: &Db, place: &Place, _id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let now = key_row(db, place, true).await?;
        let version = now.as_ref().map_or(0, version_of) + 1;
        if state.is_null() {
            db.query("DELETE FROM ai_own_keys WHERE sub_account_id = $1 AND account_id = $2", params![&place.sub_account_id, &place.account_id]).await?;
            return Ok(Restored { version, ..Restored::default() });
        }
        let s = |k: &str| state.get(k).cloned().unwrap_or(Value::Null);
        db.query(
            "INSERT INTO ai_own_keys (sub_account_id, account_id, provider, key_secret_id, last4, connected_by, connected_at, wording_version, status, version, text_model, thinking, models, models_at)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, now() - interval '1 day')
           ON CONFLICT (sub_account_id, account_id) DO UPDATE
             SET provider = EXCLUDED.provider, key_secret_id = EXCLUDED.key_secret_id, last4 = EXCLUDED.last4, connected_by = EXCLUDED.connected_by,
                 connected_at = EXCLUDED.connected_at, wording_version = EXCLUDED.wording_version, status = EXCLUDED.status, failure = NULL, version = EXCLUDED.version,
                 text_model = EXCLUDED.text_model, thinking = EXCLUDED.thinking, models = EXCLUDED.models, models_at = EXCLUDED.models_at",
            params![&place.sub_account_id, &place.account_id, s("provider"), s("keySecretId"), s("last4"), s("connectedBy"), s("connectedAt"), s("wordingVersion"), s("status"), version, s("textModel"), s("thinking"), s("models")],
        )
        .await?;
        Ok(Restored { version, ..Restored::default() })
    }
}

pub fn settings_undo_targets() -> Vec<(String, Arc<dyn RecordUndoTarget>)> {
    vec![(OWN_KEY_KIND.to_owned(), Arc::new(OwnKeyUndo) as Arc<dyn RecordUndoTarget>)]
}

fn own_key_shape() -> Schema {
    z::object([
        ("provider", z::string()),
        ("last4", z::string().length(4)),
        ("connectedBy", z::string()),
        ("connectedAt", z::string()),
        ("wordingVersion", z::string()),
        ("status", z::enumeration(&["working", "failing"])),
        ("models", z::array(z::object([("id", z::string()), ("name", z::string()), ("levels", z::array(z::enumeration(&TEXT_LEVELS)))]))),
        ("textModel", z::string()),
        ("recommendedModel", z::string()),
        ("thinking", z::enumeration(&TEXT_LEVELS).nullable()),
    ])
}

fn ai_settings_get_output_shape() -> Schema {
    z::object([
        (
            "features",
            z::array(z::object([
                ("feature", z::enumeration(&["assistant", "live-agents", "workflow-steps", "routines", "drafting", "call-summaries", "web-search"])),
                ("on", z::boolean()),
                ("setBy", z::enumeration(&["account", "sub-account", "default"])),
                ("subAccountMayChange", z::boolean()),
            ])),
        ),
        ("ownKey", own_key_shape().nullable()),
        ("ownKeyWording", z::object([("version", z::string()), ("text", z::string())])),
    ])
}

fn ai_settings_get_input() -> Schema {
    z::object([])
}

fn ai_settings_get_output() -> Schema {
    ai_settings_get_output_shape()
}

fn ai_settings_get_tool() -> Tool {
    Tool {
        name: "ai.settings.get",
        title: "Read AI settings",
        description: "Which AI features run in the Sub-account (the assistant, AI agents, workflow AI steps, Routines, drafting, call summaries, web search), who decided each, and its own model key if it connected one: only the key's last four characters.",
        input: ai_settings_get_input(),
        output: ai_settings_get_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({})],
        handler: handler(ai_settings_get),
        ..Tool::default()
    }
}

fn ai_settings_update_input() -> Schema {
    z::object([("features", z::record(z::string(), z::boolean()))])
}

fn ai_settings_update_output() -> Schema {
    ai_settings_get_output_shape()
}

fn ai_settings_update_tool() -> Tool {
    Tool {
        name: "ai.settings.update",
        title: "Switch AI features on or off",
        description: "Switches AI features on or off for the Sub-account, by name (assistant, live-agents, workflow-steps, routines, drafting, call-summaries, web-search), within what its Account allows: a feature the Account switched off stays off. A feature that is off refuses its tools for everyone and sends no data to a model. With AI agents off, the conversations they answer go to a person, a call one is on ends, and none can be published; the published ones stay so and answer new messages and calls again once they are on.",
        input: ai_settings_update_input(),
        output: ai_settings_update_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["client_settings"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "features": { "drafting": true } })],
        includes: vec!["clients.features.set"],
        handler: handler(ai_settings_update),
        ..Tool::default()
    }
}

fn ai_own_keys_connect_input() -> Schema {
    z::object([("provider", z::string().min(1).max(64)), ("apiKey", not_a_guess(z::string().min(1).max(4000))), ("wordingVersion", z::string().min(1).max(64).optional().describe("No longer needed."))])
}

fn ai_own_keys_connect_output() -> Schema {
    own_key_shape()
}

fn ai_own_keys_connect_tool() -> Tool {
    Tool {
        name: "ai.own-keys.connect",
        title: "Connect the Sub-account's own AI key",
        description: "An advanced setting: AI in the Sub-account calls the named provider (anthropic, openai) with its own key instead of our models, and we charge nothing for those calls. Who connected it, and when, is recorded. The provider checks the key first; it is sealed and never shown again, only its last four characters. Grants, approvals, caps and the Send limit still apply.",
        input: ai_own_keys_connect_input(),
        output: ai_own_keys_connect_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_own_keys"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        sensitive: Some(Sensitivity { kind: SensitiveKind::KeysPermissionsPayments, applies_to: None, agents_only: false, agents_at_run_time: false }),
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "provider": "openai", "apiKey": "sk-example-key-0000" })],
        handler: handler(ai_own_keys_connect),
        ..Tool::default()
    }
}

fn ai_own_keys_update_input() -> Schema {
    z::object([
        ("textModel", z::string().min(1).max(200).nullable().optional().describe("A model id from ai.settings.get; null follows the recommended model.")),
        ("thinking", z::enumeration(&TEXT_LEVELS).nullable().optional().describe("How long the model thinks before it answers; null leaves it to the model.")),
    ])
}

fn ai_own_keys_update_output() -> Schema {
    own_key_shape()
}

fn ai_own_keys_update_tool() -> Tool {
    Tool {
        name: "ai.own-keys.update",
        title: "Choose the model your own AI key runs",
        description: "Chooses which of its provider's text models the Sub-account's own AI key runs, and how long that model thinks before it answers. ai.settings.get lists the models the provider offers this key and the thinking levels each one takes.",
        input: ai_own_keys_update_input(),
        output: ai_own_keys_update_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_own_keys"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "textModel": "gpt-6.1-terra", "thinking": "high" })],
        handler: handler(ai_own_keys_update),
        ..Tool::default()
    }
}

fn ai_own_keys_disconnect_input() -> Schema {
    z::object([])
}

fn ai_own_keys_disconnect_output() -> Schema {
    z::object([("provider", z::string()), ("keyDeleted", z::literal(json!(true)))])
}

fn ai_own_keys_disconnect_tool() -> Tool {
    Tool {
        name: "ai.own-keys.disconnect",
        title: "Switch back to our AI models",
        description: "Switches the Sub-account back to our models at once and deletes its stored own key (and any it replaced). Nothing to switch back from is a no-op.",
        input: ai_own_keys_disconnect_input(),
        output: ai_own_keys_disconnect_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_own_keys"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("The key is deleted; connect it again to use it."),
        permission: Permission { module: "ai", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        sensitive: Some(Sensitivity { kind: SensitiveKind::KeysPermissionsPayments, applies_to: None, agents_only: false, agents_at_run_time: false }),
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({})],
        handler: handler(ai_own_keys_disconnect),
        ..Tool::default()
    }
}

pub fn settings_tools() -> Vec<Tool> {
    vec![ai_settings_get_tool(), ai_settings_update_tool(), ai_own_keys_connect_tool(), ai_own_keys_update_tool(), ai_own_keys_disconnect_tool()]
}
