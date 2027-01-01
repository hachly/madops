// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use base64::Engine;
use madops_base::context::{BusinessEventInput, CallResult, Ctx, OutsideAgain, OutsideOptions, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, same_value};
use madops_base::kit::{
    ConnectionGate, NewProviderConnection, NewPublicToken, ProviderConnection,
    add_provider_connection, add_public_token, find_provider_connection, fix_page,
    not_a_guess, revoke_provider_connection, rotate_provider_secrets, secrets_with,
};
use madops_base::record::state::{RecordUndoTarget, Restored, UndoItem};
use madops_base::record::util::{EXAMPLE_ID, PRINCIPALS};
use madops_base::record::{Place, db_of, invalid, iso, iso_of, not_found, place_of, record_tool};
use madops_base::seams::declared::Done;
use madops_base::seams::declared::conversations::{
    ChannelPlace, ChannelProvider, ChannelSignInPlace, ConnectOptions, ConnectedAccount, SignedIn, whatsapp_pin,
};
use madops_base::seams::engine::{ReleaseLater, release_later};
use madops_base::seams::relay::handle_of;
use madops_base::secrets::{PutSecret, secrets};
use madops_base::tenant::{PrincipalKind, acting_user_of};
use madops_base::tool::{
    ActionClass, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, UndoRule, handler, WhenPaused};
use madops_base::visibility::RecordVisibility;
use madops_base::z;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::calls::{WHATSAPP_CALLS, call_tool, take_whatsapp_calls};
use crate::catalogue::{BUILT_IN, ChannelRules, app_channel, rules_of};
use crate::deps::{Deps, deps_of};
use crate::objects::{
    CHANNEL_ACCOUNT, CHANNEL_PROVIDER, ObjectUndo, change_object, describe_object, load_object,
    log_object, restore_object,
};
use crate::providers::webhook_provider;
use crate::schemas::{
    channel_account, channel_account_detail, channel_info, channel_kind, id, linked_offer,
};
use crate::store::MODULE;
use crate::tools::same_account;
use crate::util::{Row, arr, get, id_of, jp, ms, one_of, p, rows_of, s, str_of, strings, text};
use crate::widget::widget_of;
pub use madops_base::json::object_of as json_map;

fn connections() -> ConnectionGate {
    ConnectionGate {
        add: "public.conversations_connection_add".to_owned(),
        change: "public.conversations_connection_change".to_owned(),
    }
}

pub const SIGNING_SECRET_PURPOSE: &str = "conversations.channel-provider-signing";
pub const APP_CHANNEL_PREFIX: &str = "provider:";
pub const WIDGET_TOKEN: &str = "conversations.chat-widget";

fn keys() -> Option<Sensitivity> {
    Some(Sensitivity {
        kind: SensitiveKind::KeysPermissionsPayments,
        applies_to: None,
        agents_only: false,
        agents_at_run_time: false,
    })
}

pub const PHONE_CHANNELS: [&str; 3] = ["sms", "mms", "call"];

fn message_of(error: &Error) -> String {
    error.to_string()
}

fn standing_of(row: &Row) -> Option<Value> {
    let kept = get(row, "standing");
    if kept.is_null() {
        return None;
    }
    let pick = |key: &str| kept.get(key).cloned().unwrap_or(Value::Null);
    Some(
        json!({ "nameStatus": pick("nameStatus"), "nameRejection": pick("nameRejection"), "businessVerification": pick("businessVerification"), "checkedAt": pick("checkedAt"), "pinSet": kept.get("pinSet") == Some(&Value::Bool(true)) }),
    )
}

fn standing_after(row: &Row, told: &Map<String, Value>, now: i64) -> Option<Value> {
    let mut before = standing_of(row).unwrap_or_else(|| json!({ "nameStatus": null, "nameRejection": null, "businessVerification": null, "checkedAt": null, "pinSet": false }));
    before["restrictedUntil"] = get(row, "standing").get("restrictedUntil").cloned().unwrap_or(Value::Null);
    let mut next = before.as_object().cloned().unwrap_or_default();
    for (k, v) in told {
        next.insert(k.clone(), v.clone());
    }
    let mut a = next.clone();
    a.insert("checkedAt".into(), Value::Null);
    let mut b = before.as_object().cloned().unwrap_or_default();
    b.insert("checkedAt".into(), Value::Null);
    if same_value(&Value::Object(a), &Value::Object(b)) {
        return None;
    }
    next.insert("checkedAt".into(), Value::String(iso_ms(now)));
    Some(Value::Object(next))
}

pub fn restriction_over(account: &Row, now: i64) -> bool {
    s(account, "status") == "failing" && get(account, "standing").get("restrictedUntil").and_then(Value::as_str).is_some_and(|until| until <= iso_ms(now).as_str())
}

fn iso_or_null(row: &Row, column: &str) -> Value {
    iso(get(row, column)).map_or(Value::Null, Value::String)
}

pub fn channel_account_out(row: &Row) -> Result<Value, Error> {
    let quality = get(row, "quality");
    let quality = if madops_base::js::truthy(quality) {
        json!({
            "rating": quality.get("rating").cloned().unwrap_or(Value::Null),
            "messagingLimit": quality.get("messagingLimit").cloned().unwrap_or(Value::Null),
            "changedAt": quality.get("changedAt").cloned().unwrap_or(Value::Null),
        })
    } else {
        Value::Null
    };
    let mut o = Map::new();
    o.insert("id".into(), get(row, "id").clone());
    o.insert("channel".into(), Value::String(s(row, "channel")));
    o.insert("name".into(), Value::String(s(row, "name")));
    o.insert("address".into(), get(row, "address").clone());
    o.insert("status".into(), get(row, "status").clone());
    o.insert("connection".into(), json!(connection_state(&s(row, "status"))));
    o.insert("statusReason".into(), get(row, "status_reason").clone());
    o.insert(
        "abilities".into(),
        if get(row, "abilities").is_null() {
            json!([])
        } else {
            get(row, "abilities").clone()
        },
    );
    o.insert("displayName".into(), get(row, "display_name").clone());
    o.insert("quality".into(), quality);
    o.insert("standing".into(), standing_of(row).unwrap_or(Value::Null));
    o.insert(
        "connectedAt".into(),
        Value::String(iso_of(get(row, "connected_at"), "connected_at")?),
    );
    o.insert("disconnectedAt".into(), iso_or_null(row, "disconnected_at"));
    o.insert(
        "refusedSendAt".into(),
        if s(row, "status") == "disconnected" {
            iso_or_null(row, "refused_send_at")
        } else {
            Value::Null
        },
    );
    Ok(Value::Object(o))
}

pub fn channel_account_detail_out(row: &Row, now: i64) -> Result<Value, Error> {
    let until = ms(row, "waiting_until");
    let waiting = match until {
        Some(until) if until > now && madops_base::js::truthy(get(row, "waiting_reason")) => {
            json!({ "reason": s(row, "waiting_reason"), "until": iso_ms(until) })
        }
        _ => Value::Null,
    };
    let Value::Object(mut out) = channel_account_out(row)? else {
        return Err(Error::other("a Channel account out is an object"));
    };
    out.insert(
        "businessApp".into(),
        Value::Bool(get(row, "business_app") == &Value::Bool(true)),
    );
    out.insert("waiting".into(), waiting);
    out.insert(
        "widget".into(),
        if s(row, "channel") == "live-chat" {
            widget_of(row)
        } else {
            Value::Null
        },
    );
    Ok(Value::Object(out))
}

pub async fn channel_account_row(
    db: &Db,
    place: &Place,
    id: &str,
    lock: bool,
) -> Result<Row, Error> {
    let row = load_object(db, place, &CHANNEL_ACCOUNT, id, lock).await?;
    match row {
        Some(row) if get(&row, "deleted_at").is_null() => Ok(row),
        Some(row) => same_account::merged_into(db, place, &row, lock).await?.ok_or_else(|| not_found().into()),
        None => Err(not_found().into()),
    }
}

pub const ACCOUNT_KEY_PURPOSE: &str = "conversations.channel-account-key";

fn credentials_rotated(ctx: &Ctx, row: &Row) {
    let id = id_of(row);
    ctx.activity.event(BusinessEventInput {
        record_kind: Some(CHANNEL_ACCOUNT.kind.to_owned()),
        record_id: Some(id.clone()),
        ..BusinessEventInput::new(
            "channel-accounts.credentials.rotated",
            json_map(json!({ "channelAccountId": id })),
        )
    });
}

async fn keep_key(db: &Db, place: &Place, row: &Row, key: &str) -> Result<(), Error> {
    let before = text(row, "key_secret_id");
    let secret_id = secrets::put(
        db,
        PutSecret {
            purpose: ACCOUNT_KEY_PURPOSE.to_owned(),
            value: key.to_owned(),
            sub_account_id: None,
        },
    )
    .await?;
    db.execute(
        "UPDATE channel_accounts SET key_secret_id = $4, webhook_fields = NULL WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(row)), p(secret_id)],
    )
    .await?;
    if let Some(before) = before {
        secrets::delete(db, &before).await?;
    }
    Ok(())
}

pub async fn account_key(db: &Db, row: &Row) -> Result<Option<String>, Error> {
    match text(row, "key_secret_id") {
        None => Ok(None),
        Some(id) => secrets::get(db, &id, ACCOUNT_KEY_PURPOSE).await,
    }
}

const NO_ACCOUNT: &str = "00000000-0000-0000-0000-000000000000";

async fn held_elsewhere(db: &Db, place: &Place, key: &str, except: &str) -> Result<bool, Error> {
    let others = rows_of(
        db,
        "SELECT * FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id <> $3 AND key_secret_id IS NOT NULL AND status <> 'disconnected' AND deleted_at IS NULL",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(except)],
    )
    .await?;
    for other in &others {
        if account_key(db, other).await?.as_deref() == Some(key) {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn drop_key(db: &Db, place: &Place, row: &Row) -> Result<(), Error> {
    let Some(before) = text(row, "key_secret_id") else {
        return Ok(());
    };
    db.execute(
        "UPDATE channel_accounts SET key_secret_id = NULL WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(row))],
    )
    .await?;
    secrets::delete(db, &before).await?;
    Ok(())
}

#[derive(Default)]
struct NewAccount {
    id: Option<String>,
    channel: String,
    name: String,
    address: Option<String>,
    external_id: Option<String>,
    display_name: Option<String>,
    abilities: Vec<String>,
    provider_id: Option<String>,
    business_app: Option<bool>,
    own_account: bool,
    quality: Option<Value>,
    standing: Option<Map<String, Value>>,
}

struct Made {
    row: Row,
    changed: bool,
    created: bool,
}

pub fn connection_state(status: &str) -> &'static str {
    match status {
        "healthy" => "connected",
        "disconnected" => "disconnected",
        _ => "needs-reconnecting",
    }
}

pub fn reconnect_page(channel: &str, id: &str) -> String {
    match channel {
        "sms" | "mms" | "call" => "settings/phone-numbers".to_owned(),
        "live-chat" => "settings/live-chat".to_owned(),
        "email" => "settings/email".to_owned(),
        _ => format!("settings/channels?reconnect={id}"),
    }
}

pub fn cut_off_key(id: &str) -> String {
    format!("channel-account-disconnected:channel-account:{id}")
}

pub fn reconnected(ctx: &Ctx, row: &Row) {
    let id = id_of(row);
    ctx.activity.event(BusinessEventInput {
        record_kind: Some(CHANNEL_ACCOUNT.kind.to_owned()),
        record_id: Some(id.clone()),
        ..BusinessEventInput::new(
            "channel-accounts.reconnected",
            json_map(json!({ "channelAccountId": id, "attentionResolved": cut_off_key(&id) })),
        )
    });
}

async fn same_account(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    channel: &str,
    external_id: &str,
    now: i64,
) -> Result<Option<Row>, Error> {
    if PHONE_CHANNELS.contains(&channel) {
        return one_of(
            db,
            "SELECT * FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND channel = $3 AND external_id = $4 AND deleted_at IS NULL AND status <> 'disconnected' FOR UPDATE",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(channel), p(external_id)],
        )
        .await;
    }
    let found = same_account::lock_same(db, place, channel, external_id).await?;
    if found.len() < 2 {
        return Ok(found.into_iter().next());
    }
    Ok(Some(same_account::merge_rows(ctx, db, place, found, now).await?))
}

async fn insert_account(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    values: NewAccount,
    now: i64,
) -> Result<Made, Error> {
    let quality = values.quality.as_ref().map(|q| {
        let mut q = q.as_object().cloned().unwrap_or_default();
        q.insert("changedAt".into(), Value::String(iso_ms(now)));
        Value::Object(q)
    });
    if let Some(external_id) = &values.external_id {
        let same = same_account(ctx, db, place, &values.channel, external_id, now).await?;
        if let Some(same) = same {
            let was_app = get(&same, "business_app") == &Value::Bool(true);
            let business_app = values.business_app.unwrap_or(was_app);
            let standing = values
                .standing
                .as_ref()
                .and_then(|told| standing_after(&same, told, now));
            let kept_quality = get(&same, "quality");
            let new_quality = quality.as_ref().filter(|q| {
                let pick = |v: &Value, k: &str| v.get(k).cloned().unwrap_or(Value::Null);
                !same_value(
                    &json!({ "rating": pick(kept_quality, "rating"), "limit": pick(kept_quality, "messagingLimit") }),
                    &json!({ "rating": pick(q, "rating"), "limit": pick(q, "messagingLimit") }),
                )
            });
            let was = s(&same, "status");
            let address = values.address.clone().filter(|a| get(&same, "address") != &Value::String(a.clone()));
            if was == "healthy"
                && get(&same, "name") == &Value::String(values.name.clone())
                && was_app == business_app
                && standing.is_none()
                && new_quality.is_none()
                && address.is_none()
            {
                return Ok(Made {
                    row: same,
                    changed: false,
                    created: false,
                });
            }
            if was_app != business_app {
                db.execute(
                    "UPDATE channel_accounts SET business_app = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                    &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(&same)), p(business_app)],
                )
                .await?;
            }
            let mut set = Map::new();
            set.insert("status".into(), json!("healthy"));
            set.insert("status_reason".into(), Value::Null);
            set.insert("name".into(), Value::String(values.name.clone()));
            if let Some(address) = address {
                set.insert("address".into(), Value::String(address));
            }
            if was == "disconnected" {
                set.insert("disconnected_at".into(), Value::Null);
                db.execute(
                    "UPDATE channel_accounts SET refused_send_at = NULL, display_name = coalesce($4, display_name) WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                    &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(&same)), p(values.display_name.clone())],
                )
                .await?;
            }
            if let Some(standing) = standing {
                set.insert("standing".into(), standing);
            }
            if let Some(q) = new_quality {
                set.insert("quality".into(), q.clone());
            }
            let mut after = change_object(ctx, db, place, &CHANNEL_ACCOUNT, &same, &set).await?;
            after.insert("business_app".into(), Value::Bool(business_app));
            if was != "healthy" {
                reconnected(ctx, &after);
            }
            return Ok(Made {
                row: after,
                changed: true,
                created: false,
            });
        }
    }
    db.execute(
        "UPDATE channel_accounts SET refused_send_at = NULL WHERE sub_account_id = $1 AND account_id = $2 AND channel = $3 AND status = 'disconnected'
       AND refused_send_at IS NOT NULL AND (name = $4 OR external_id = $5)",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(values.channel.as_str()), p(values.name.as_str()), p(values.external_id.clone())],
    )
    .await?;
    let standing = values.standing.as_ref().map(|told| {
        let mut out = told.clone();
        out.insert("checkedAt".into(), Value::String(iso_ms(now)));
        Value::Object(out)
    });
    let row = one_of(
        db,
        "INSERT INTO channel_accounts (sub_account_id, account_id, id, channel, name, address, external_id, display_name, abilities, provider_id, business_app, own_account, quality, standing)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9::text[], $10, $11, $12, $13::jsonb, $14::jsonb) RETURNING *",
        &[
            p(place.sub_account_id.as_str()),
            p(place.account_id.as_str()),
            p(values.id.clone().unwrap_or_else(new_id)),
            p(values.channel.as_str()),
            p(values.name.as_str()),
            p(values.address.clone()),
            p(values.external_id.clone()),
            p(values.display_name.clone()),
            arr(&values.abilities),
            p(values.provider_id.clone()),
            p(values.business_app == Some(true)),
            p(values.own_account),
            quality.as_ref().map_or(Param::Null, jp),
            standing.as_ref().map_or(Param::Null, jp),
        ],
    )
    .await?
    .ok_or_else(|| Error::other("a new Channel account came back empty"))?;
    log_object(ctx, &CHANNEL_ACCOUNT, None, &row);
    Ok(Made {
        row,
        changed: true,
        created: true,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Again {
    Yes,
    No,
    IfTaken,
}

fn is_here(connection: &ProviderConnection, place: &Place) -> bool {
    connection.sub_account_id.as_deref() == Some(place.sub_account_id.as_str())
        && connection.account_id == place.account_id
}

async fn keep_connection(
    db: &Db,
    place: &Place,
    account: &Row,
    secret: Option<&str>,
    again: Again,
) -> Result<bool, Error> {
    let Some(provider) = webhook_provider(&s(account, "channel")) else {
        return Ok(false);
    };
    let Some(reference) = text(account, "external_id") else {
        return Ok(false);
    };
    let Some(secret) = secret.filter(|s| !s.is_empty()) else {
        return Ok(false);
    };
    let gate = connections();
    if let Some(live) = find_provider_connection(db, provider, &reference).await? {
        if !is_here(&live, place) {
            return Err(invalid("credentials", "This account is already connected in another Sub-account; disconnect it there first.").into());
        }
        if live.secrets.first().map(String::as_str) != Some(secret) {
            return rotate_provider_secrets(db, &live.id, &secrets_with(secret, &live.secrets), Some(&gate)).await;
        }
        return Ok(false);
    }
    let with_id = NewProviderConnection {
        id: Some(id_of(account)),
        provider: provider.to_owned(),
        reference: reference.clone(),
        secrets: vec![secret.to_owned()],
    };
    let without_id = NewProviderConnection {
        id: None,
        ..with_id.clone()
    };
    match again {
        Again::Yes => {
            add_provider_connection(db, &without_id, Some(&gate)).await?;
        }
        Again::No => {
            add_provider_connection(db, &with_id, Some(&gate)).await?;
        }
        Again::IfTaken => {
            db.execute("SAVEPOINT keep_connection", &[]).await?;
            match add_provider_connection(db, &with_id, Some(&gate)).await {
                Ok(_) => {
                    db.execute("RELEASE SAVEPOINT keep_connection", &[]).await?;
                }
                Err(error) => {
                    db.execute("ROLLBACK TO SAVEPOINT keep_connection", &[])
                        .await?;
                    if !message_of(&error).contains("cannot be added") {
                        return Err(error);
                    }
                    add_provider_connection(db, &without_id, Some(&gate)).await?;
                }
            }
        }
    }
    Ok(true)
}

async fn connection_of(db: &Db, row: &Row) -> Result<Option<ProviderConnection>, Error> {
    let Some(provider) = webhook_provider(&s(row, "channel")) else {
        return Ok(None);
    };
    let Some(reference) = text(row, "external_id") else {
        return Ok(None);
    };
    find_provider_connection(db, provider, &reference).await
}

pub fn given_up_ref(reference: &str) -> String {
    format!("given-up:{reference}")
}

async fn keep_given_up(
    db: &Db,
    place: &Place,
    row: &Row,
    kept_secrets: &[String],
) -> Result<(), Error> {
    let Some(provider) = webhook_provider(&s(row, "channel")) else {
        return Ok(());
    };
    let Some(reference) = text(row, "external_id") else {
        return Ok(());
    };
    if kept_secrets.is_empty() {
        return Ok(());
    }
    let gate = connections();
    if let Some(kept) = find_provider_connection(db, provider, &given_up_ref(&reference)).await? {
        if is_here(&kept, place) && kept.secrets.first() != kept_secrets.first() {
            rotate_provider_secrets(db, &kept.id, kept_secrets, Some(&gate)).await?;
        }
        return Ok(());
    }
    db.execute("SAVEPOINT keep_given_up", &[]).await?;
    let added = add_provider_connection(
        db,
        &NewProviderConnection {
            id: None,
            provider: provider.to_owned(),
            reference: given_up_ref(&reference),
            secrets: kept_secrets.to_vec(),
        },
        Some(&gate),
    )
    .await;
    match added {
        Ok(_) => {
            db.execute("RELEASE SAVEPOINT keep_given_up", &[]).await?;
        }
        Err(error) => {
            db.execute("ROLLBACK TO SAVEPOINT keep_given_up", &[])
                .await?;
            if !(message_of(&error).contains("cannot be added") || error.pg_code() == Some("42501"))
            {
                return Err(error);
            }
        }
    }
    Ok(())
}

fn is_live(row: &Row) -> bool {
    get(row, "deleted_at").is_null() && s(row, "status") != "disconnected"
}

async fn match_connection(
    deps: &Deps,
    db: &Db,
    place: &Place,
    row: &Row,
    use_numbers: bool,
    cut_off: bool,
) -> Result<(), Error> {
    let live = connection_of(db, row).await?;
    if !is_live(row) {
        if let Some(live) = live.filter(|l| is_here(l, place)) {
            if let Some(provider) = deps
                .provider_for(&s(row, "channel"), &place.sub_account_id)
                .await?
            {
                if let Some(key) = account_key(db, row).await?.filter(|k| !k.is_empty()) {
                    if let Some(Err(error)) = provider.webhook(&key, &id_of(row), None).await
                    {
                        if !cut_off {
                            return Err(invalid("id", message_of(&error)).into());
                        }
                    }
                }
            }
            revoke_provider_connection(db, &live.id, Some(&connections())).await?;
            keep_given_up(db, place, row, &live.secrets).await?;
        }
        return Ok(());
    }
    if webhook_provider(&s(row, "channel")).is_none()
        || get(row, "external_id").is_null()
        || live.as_ref().is_some_and(|l| is_here(l, place))
    {
        return Ok(());
    }
    let secret =
        if live.is_some() || s(row, "channel") != "sms" || !use_numbers || !deps.has_numbers() {
            None
        } else {
            deps.number_secret(&s(row, "external_id")).await?
        };
    if let Some(secret) = secret.filter(|s| !s.is_empty()) {
        keep_connection(db, place, row, Some(&secret), Again::Yes).await?;
        return Ok(());
    }
    let name = s(row, "name");
    Err(invalid(
        "entryId",
        if live.is_some() {
            format!("{name} is connected in another Sub-account now; disconnect it there first.")
        } else {
            format!("{name} gave up its provider's access when it was disconnected; connect it again through channel-accounts.connect.")
        },
    )
    .into())
}

pub struct ChannelAccountUndo;

#[async_trait]
impl RecordUndoTarget for ChannelAccountUndo {
    async fn lock_version(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
    ) -> Result<Option<i64>, Error> {
        ObjectUndo {
            spec: &CHANNEL_ACCOUNT,
        }
        .lock_version(db, place, record_id)
        .await
    }

    async fn restore(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
        state: &Value,
        was: Option<&Value>,
        _ctx: Option<&Ctx>,
    ) -> Result<Restored, Error> {
        restore_object(&CHANNEL_ACCOUNT, db, place, record_id, state, was).await
    }

    async fn describe(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
        _visibility: &RecordVisibility,
    ) -> Result<Option<String>, Error> {
        describe_object(&CHANNEL_ACCOUNT, db, place, record_id).await
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let db = db_of(ctx)?;
        let deps = deps_of(ctx)?;
        for item in items {
            if let Some(row) =
                load_object(db, place, &CHANNEL_ACCOUNT, &item.record_id, false).await?
            {
                match_connection(&deps, db, place, &row, true, false).await?;
            }
        }
        Ok(())
    }
}

static E164: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\+[1-9][0-9]{6,14}$").expect("e164 pattern"));

struct NumberAsk {
    number: String,
    number_id: Option<String>,
    name: Option<String>,
    abilities: Vec<String>,
    own_account: bool,
}

async fn connect_number(deps: &Deps, ctx: &Ctx, input: NumberAsk) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let again = match &input.number_id {
        None => None,
        Some(id) => load_object(db, &place, &CHANNEL_ACCOUNT, id, true).await?,
    };
    let secret = if ctx.tenant.principal.kind == PrincipalKind::Provider || !deps.has_numbers() {
        None
    } else {
        deps.number_secret(&input.number).await?
    };
    let abilities_value = json!(input.abilities);
    let ability_change = again.as_ref().is_some_and(|a| {
        get(a, "own_account") == &Value::Bool(true)
            && input.own_account
            && get(a, "external_id") == &Value::String(input.number.clone())
            && !same_value(get(a, "abilities"), &abilities_value)
    });
    let updated = again
        .as_ref()
        .is_some_and(|a| get(a, "deleted_at").is_null() && s(a, "status") != "disconnected")
        && ability_change;
    if updated {
        if let Some(again) = &again {
            change_object(
                ctx,
                db,
                &place,
                &CHANNEL_ACCOUNT,
                again,
                &[("abilities".to_owned(), abilities_value.clone())]
                    .into_iter()
                    .collect(),
            )
            .await?;
        }
    }
    if let Some(again) = again.as_ref().filter(|a| {
        (!get(a, "deleted_at").is_null() || s(a, "status") == "disconnected")
            && get(a, "external_id") == &Value::String(input.number.clone())
    }) {
        let mut set = Map::new();
        set.insert("deleted_at".into(), Value::Null);
        set.insert("status".into(), json!("healthy"));
        set.insert("status_reason".into(), Value::Null);
        set.insert("disconnected_at".into(), Value::Null);
        set.insert(
            "name".into(),
            Value::String(input.name.clone().unwrap_or_else(|| input.number.clone())),
        );
        if ability_change {
            set.insert("abilities".into(), abilities_value.clone());
        }
        let row = change_object(ctx, db, &place, &CHANNEL_ACCOUNT, again, &set).await?;
        keep_connection(db, &place, &row, secret.as_deref(), Again::Yes).await?;
        reconnected(ctx, &row);
        return channel_account_out(&row);
    }
    let made = insert_account(
        ctx,
        db,
        &place,
        NewAccount {
            id: input.number_id.clone(),
            channel: "sms".to_owned(),
            name: input.name.clone().unwrap_or_else(|| input.number.clone()),
            address: Some(input.number.clone()),
            external_id: Some(input.number.clone()),
            abilities: input.abilities.clone(),
            own_account: input.own_account,
            ..NewAccount::default()
        },
        deps.now(),
    )
    .await?;
    let secret_changed = keep_connection(
        db,
        &place,
        &made.row,
        secret.as_deref(),
        if input.number_id.is_some() {
            Again::IfTaken
        } else {
            Again::No
        },
    )
    .await?;
    if !made.created && secret_changed {
        credentials_rotated(ctx, &made.row);
    }
    let out = channel_account_out(&made.row)?;
    Ok(if ctx.activity.recorded() { out } else { kept(ctx, out) })
}

const HELD_NUMBERS: &str = "phone-numbers.list";
const HELD_SENDER_NAME: &str = "sender-names.get";

pub fn sender_name_ref(id: &str) -> String {
    format!("sender-name:{id}")
}

fn is_zod_uuid(text: &str) -> bool {
    z::uuid().parse(&Value::String(text.to_owned())).is_ok()
}

async fn connect_sender_name(
    deps: &Deps,
    ctx: &Ctx,
    sender_id: &str,
    name: &str,
) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    if !is_zod_uuid(sender_id) {
        return Err(invalid(
            "credentials",
            "senderNameId must be the id the phone module gave the sender name.",
        )
        .into());
    }
    let listed = call_tool(ctx, HELD_SENDER_NAME, json!({}), None).await?;
    let held = listed
        .data()
        .and_then(|d| d.get("senderName"))
        .cloned()
        .unwrap_or(Value::Null);
    if held.is_null()
        || held.get("id").and_then(Value::as_str) != Some(sender_id)
        || held.get("name").and_then(Value::as_str) != Some(name)
    {
        return Err(invalid("credentials", "This Sub-account has no such sender name. Set it in Phone (sender-names.set): that connects it.").into());
    }
    let reference = sender_name_ref(sender_id);
    let secret = if deps.has_numbers() {
        deps.number_secret(&reference).await?
    } else {
        None
    };
    let again = load_object(db, &place, &CHANNEL_ACCOUNT, sender_id, true).await?;
    if let Some(again) = again.filter(|a| {
        get(a, "deleted_at").is_null() && get(a, "external_id") == &Value::String(reference.clone())
    }) {
        if s(&again, "status") == "healthy"
            && get(&again, "name") == &json!(name)
            && get(&again, "address") == &json!(name)
        {
            return Ok(kept(ctx, channel_account_out(&again)?));
        }
        let mut set = Map::new();
        set.insert("status".into(), json!("healthy"));
        set.insert("status_reason".into(), Value::Null);
        set.insert("disconnected_at".into(), Value::Null);
        set.insert("name".into(), json!(name));
        set.insert("address".into(), json!(name));
        let row = change_object(ctx, db, &place, &CHANNEL_ACCOUNT, &again, &set).await?;
        keep_connection(db, &place, &row, secret.as_deref(), Again::Yes).await?;
        if s(&again, "status") != "healthy" {
            reconnected(ctx, &row);
        }
        return channel_account_out(&row);
    }
    let made = insert_account(
        ctx,
        db,
        &place,
        NewAccount {
            id: Some(sender_id.to_owned()),
            channel: "sms".to_owned(),
            name: name.to_owned(),
            address: Some(name.to_owned()),
            external_id: Some(reference),
            abilities: vec!["sms".to_owned()],
            ..NewAccount::default()
        },
        deps.now(),
    )
    .await?;
    keep_connection(db, &place, &made.row, secret.as_deref(), Again::No).await?;
    channel_account_out(&made.row)
}

async fn require_held(ctx: &Ctx, number: &str, number_id: Option<&str>) -> Result<Value, Error> {
    let listed = call_tool(ctx, HELD_NUMBERS, json!({ "number": number }), None).await?;
    let held = listed
        .data()
        .and_then(|d| d.get("numbers"))
        .and_then(Value::as_array)
        .and_then(|numbers| {
            numbers
                .iter()
                .find(|n| {
                    n.get("number").and_then(Value::as_str) == Some(number)
                        && number_id
                            .is_none_or(|id| n.get("id").and_then(Value::as_str) == Some(id))
                })
                .cloned()
        });
    held.ok_or_else(|| invalid("credentials", "This Sub-account does not hold that number. Buy it, port it in or add it from your own carrier account in Phone first: that connects it.").into())
}

fn signed_by(ctx: &Ctx, place: &Place) -> ChannelSignInPlace {
    ChannelSignInPlace {
        account_id: place.account_id.clone(),
        sub_account_id: place.sub_account_id.clone(),
        user_id: acting_user_of(&ctx.tenant.principal).map(str::to_owned),
    }
}

fn checks_first() -> Option<OutsideOptions> {
    Some(OutsideOptions {
        limit_seconds: None,
        again: Ok(OutsideAgain::ChecksFirst),
    })
}

async fn spend_refused(
    deps: &Deps,
    ctx: &Ctx,
    channel: &str,
    provider: &Arc<dyn ChannelProvider>,
    code: Option<&String>,
) -> Result<(), Error> {
    let Some(code) = code.filter(|c| !c.is_empty()).cloned() else {
        return Ok(());
    };
    if !deps.can(channel, "spend").await? {
        return Ok(());
    }
    let provider = provider.clone();
    ctx.services
        .outside(
            Box::new(move |_| {
                Box::pin(async move {
                    if let Some(spent) = provider.spend(&code).await {
                        spent?;
                    }
                    Ok(Value::Null)
                })
            }),
            checks_first(),
        )
        .await?;
    Ok(())
}

fn credentials_of(input: &Value) -> BTreeMap<String, String> {
    input
        .get("credentials")
        .and_then(Value::as_object)
        .map_or_else(BTreeMap::new, |m| {
            m.iter().map(|(k, v)| (k.clone(), str_of(v))).collect()
        })
}

fn credentials_in_order(input: &Value) -> Vec<(String, String)> {
    input
        .get("credentials")
        .and_then(Value::as_object)
        .map_or_else(Vec::new, |m| {
            m.iter().map(|(k, v)| (k.clone(), str_of(v))).collect()
        })
}

async fn connect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let channel = s(input.as_object().unwrap_or(&Map::new()), "channel");
    let credentials: HashMap<String, String> = credentials_in_order(&input).into_iter().collect();
    let name = input.get("name").and_then(Value::as_str).map(str::to_owned);
    let include_linked = input
        .get("includeLinked")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if channel.starts_with("provider:") {
        return Err(invalid("channel", "An App's Channel connects through channel-providers.register, which makes its account.").into());
    }
    if PHONE_CHANNELS.contains(&channel.as_str()) {
        if let Some(sender_id) = credentials.get("senderNameId") {
            if channel != "sms" {
                return Err(
                    invalid("channel", "A sender name connects on the sms Channel.").into(),
                );
            }
            let sender_name = credentials.get("senderName").cloned().unwrap_or_default();
            return Ok(
                json!({ "connected": [connect_sender_name(&deps, &ctx, sender_id, &sender_name).await?], "offered": [] }),
            );
        }
        let number = credentials
            .get("number")
            .filter(|n| !n.is_empty() && E164.is_match(n))
            .cloned();
        let Some(number) = number else {
            return Err(invalid("credentials", "A number connects with { numberId, number }, the number in E.164, as the phone module bought it.").into());
        };
        let number_id = credentials.get("numberId").cloned();
        if number_id.as_deref().is_some_and(|id| !is_zod_uuid(id)) {
            return Err(invalid(
                "credentials",
                "numberId must be the id the phone module gave the number.",
            )
            .into());
        }
        let held = require_held(&ctx, &number, number_id.as_deref()).await?;
        let source = held.get("source").and_then(Value::as_str);
        let held_abilities = held.get("abilities").filter(|a| !a.is_null());
        let abilities: Vec<String> = match (source, held_abilities) {
            (Some("own-provider"), Some(a)) => strings(a),
            _ => credentials
                .get("abilities")
                .map_or("sms,mms,voice", String::as_str)
                .split(',')
                .map(|a| madops_base::shared::js::trim(a).to_owned())
                .filter(|a| !a.is_empty())
                .collect(),
        };
        let own_account = source == Some("own-provider")
            || (held.get("source").is_none()
                && credentials.get("ownAccount").map(String::as_str) == Some("true"));
        let out = connect_number(
            &deps,
            &ctx,
            NumberAsk {
                number,
                number_id,
                name,
                abilities,
                own_account,
            },
        )
        .await?;
        return Ok(json!({ "connected": [out], "offered": [] }));
    }
    if channel == "live-chat" {
        let mut bytes = [0u8; 12];
        rand::fill(&mut bytes[..]);
        let key = format!(
            "wdg_{}",
            bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
        );
        let made = insert_account(
            &ctx,
            db,
            &place,
            NewAccount {
                channel: "live-chat".to_owned(),
                name: name.clone().unwrap_or_else(|| "Chat widget".to_owned()),
                address: Some(key.clone()),
                external_id: Some(key.clone()),
                abilities: vec!["messages".to_owned()],
                ..NewAccount::default()
            },
            deps.now(),
        )
        .await?;
        add_public_token(
            db,
            &NewPublicToken {
                kind: WIDGET_TOKEN.to_owned(),
                value: Some(key),
                expires_at: None,
                plain: true,
            },
        )
        .await?;
        return Ok(json!({ "connected": [channel_account_out(&made.row)?], "offered": [] }));
    }
    if channel == "email" {
        let reference = format!("email:{}", place.sub_account_id);
        let live = one_of(
            db,
            "SELECT * FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND channel = 'email' AND external_id = $3 AND deleted_at IS NULL ORDER BY created_at, id LIMIT 1",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(reference.as_str())],
        )
        .await?;
        let account_name = name.clone().unwrap_or_else(|| {
            live.as_ref()
                .map_or_else(|| "Email".to_owned(), |l| s(l, "name"))
        });
        let made = insert_account(
            &ctx,
            db,
            &place,
            NewAccount {
                channel: "email".to_owned(),
                name: account_name,
                external_id: Some(reference),
                abilities: rules_of("email").map_or_else(Vec::new, |r| r.abilities.clone()),
                ..NewAccount::default()
            },
            deps.now(),
        )
        .await?;
        let out = json!({ "connected": [channel_account_out(&made.row)?], "offered": [] });
        return Ok(if made.changed { out } else { kept(&ctx, out) });
    }
    let no_provider = || {
        invalid(
            "credentials",
            format!("{channel} cannot be connected here: no provider for it is set up."),
        )
    };
    let Some(provider) = deps.provider_for(&channel, &place.sub_account_id).await? else {
        return Err(no_provider().into());
    };
    if !deps.can(&channel, "connect").await? {
        return Err(no_provider().into());
    }
    if let Some(sign_in) = provider.sign_in() {
        let refused = match credentials.get("state") {
            None => sign_in.required(),
            Some(state) => !sign_in.check_state(state, &signed_by(&ctx, &place)).await,
        };
        if refused {
            spend_refused(&deps, &ctx, &channel, &provider, credentials.get("code")).await?;
            let channel_name =
                rules_of(&channel).map_or_else(|| channel.clone(), |r| r.name.clone());
            return Err(invalid("credentials", format!("The {channel_name} sign-in's state is missing, expired or not from this sign-in; start connecting again from its link.")).into());
        }
    }
    let options = ConnectOptions {
        name: name.clone(),
        include_linked,
        place: Some(ChannelPlace {
            account_id: place.account_id.clone(),
            sub_account_id: place.sub_account_id.clone(),
        }),
    };
    let Some(result) = provider.connect(&credentials_of(&input), &options).await else {
        return Err(no_provider().into());
    };
    let connected = match result? {
        Done::Ok(connected) => connected,
        Done::Not(refused) => {
            let reason = refused.reason;
            if let Some(name) = name.clone() {
                let place = place.clone();
                let channel = channel.clone();
                let reason = reason.clone();
                ctx.keep(Box::new(move |kept_db: Db| {
                    Box::pin(async move {
                        kept_db
                            .execute(
                                "UPDATE channel_accounts SET status_reason = $5 WHERE sub_account_id = $1 AND account_id = $2 AND channel = $3 AND name = $4 AND deleted_at IS NULL AND status NOT IN ('healthy', 'disconnected')",
                                &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(channel.as_str()), p(name.as_str()), p(reason.as_str())],
                            )
                            .await?;
                        Ok(())
                    })
                }));
            }
            let place_words = rules_of(&channel).and_then(|r| r.where_unavailable.clone());
            return Err(invalid(
                "credentials",
                format!(
                    "The provider refused: {reason}{}",
                    place_words.map_or_else(String::new, |w| format!(" {w}"))
                ),
            )
            .into());
        }
    };
    let accounts: Vec<ConnectedAccount> = connected
        .accounts
        .iter()
        .enumerate()
        .filter(|(index, account)| include_linked || *index == 0 || account.channel == channel)
        .map(|(_, a)| a.clone())
        .collect();
    if accounts.is_empty() {
        return Err(invalid("credentials", "The provider gave no account to connect.").into());
    }
    let releases = deps.can(&channel, "release").await?;
    let mut made: Vec<Made> = Vec::new();
    let mut replaced: Vec<String> = Vec::new();
    for (index, account) in accounts.iter().enumerate() {
        let got = insert_account(
            &ctx,
            db,
            &place,
            NewAccount {
                channel: account.channel.clone(),
                name: if index == 0 { name.clone().unwrap_or_else(|| account.name.clone()) } else { account.name.clone() },
                address: account.address.clone(),
                external_id: Some(account.external_id.clone()),
                display_name: account.display_name.clone(),
                abilities: account.abilities.clone(),
                business_app: account.business_app,
                quality: account.quality.as_ref().map(|q| json!({ "rating": q.rating, "messagingLimit": q.messaging_limit.map(madops_base::json::num) })),
                standing: account.standing.as_ref().map(|st| {
                    let mut told = json_map(json!({ "nameStatus": st.name_status, "nameRejection": st.name_rejection, "businessVerification": st.business_verification }));
                    if st.pin_set == Some(true) && handle_of(account.key.as_deref()).is_none() {
                        told.insert("pinSet".into(), json!(true));
                    }
                    told
                }),
                ..NewAccount::default()
            },
            deps.now(),
        )
        .await?;
        let secret_changed = keep_connection(
            db,
            &place,
            &got.row,
            account.webhook_secret.as_deref(),
            if got.created { Again::No } else { Again::IfTaken },
        )
        .await?;
        let key = account.key.as_deref()
            .or_else(|| if index == 0 { credentials.get("token").map(String::as_str) } else { None })
            .filter(|k| !k.is_empty());
        let before = if releases || key.is_some() {
            account_key(db, &got.row).await?
        } else {
            None
        };
        let new_key = key.filter(|k| Some(*k) != before.as_deref());
        if let Some(key) = new_key {
            keep_key(db, &place, &got.row, key).await?;
        }
        if !got.created && (secret_changed || new_key.is_some()) {
            credentials_rotated(&ctx, &got.row);
        }
        if let (Some(key), Some(secret)) = (
            key,
            account.webhook_secret.as_deref().filter(|s| !s.is_empty()),
        ) {
            if let Some(Err(error)) = provider
                .webhook(key, &id_of(&got.row), Some(secret))
                .await
            {
                return Err(invalid("credentials", message_of(&error)).into());
            }
        }
        if let Some(before) = before.filter(|_| releases) {
            if !replaced.contains(&before) {
                replaced.push(before);
            }
        }
        if let Some(direction) = &account.direction {
            let row_id = id_of(&got.row);
            ctx.activity.event(BusinessEventInput {
                record_kind: Some(CHANNEL_ACCOUNT.kind.to_owned()),
                record_id: Some(row_id.clone()),
                ..BusinessEventInput::new(
                    "channel-accounts.direction.recorded",
                    json_map(json!({ "channelAccountId": row_id, "version": madops_base::json::num(direction.version), "givenAt": direction.given_at, "by": ctx.tenant.principal.id })),
                )
            });
        }
        if got.changed && account.channel == "whatsapp" {
            if let Some(address) = account
                .address
                .as_deref()
                .filter(|a| madops_base::shared::phone::is_e164(a))
            {
                take_whatsapp_calls(&ctx, &id_of(&got.row), address, &s(&got.row, "name")).await?;
            }
        }
        made.push(got);
    }
    for old in &replaced {
        if held_elsewhere(db, &place, old, NO_ACCOUNT).await? {
            continue;
        }
        let Some(told) = provider.release(old).await else {
            continue;
        };
        if told.is_err() {
            if let Some(handle) = handle_of(Some(old)) {
                release_later(
                    db,
                    &ReleaseLater {
                        handle,
                        name: made.first().map(|m| s(&m.row, "name")),
                        tries: None,
                        now: deps.now(),
                        after_ms: None,
                    },
                )
                .await?;
            }
        }
    }
    if let Some(signed) = connected.signed_in.as_ref() {
        share_sign_in(&ctx, db, &channel, signed).await?;
    }
    let taken: HashSet<&str> = accounts.iter().map(|a| a.external_id.as_str()).collect();
    let connected_out: Vec<Value> = made
        .iter()
        .map(|m| channel_account_out(&m.row))
        .collect::<Result<_, _>>()?;
    let offered: Vec<Value> = if include_linked {
        Vec::new()
    } else {
        connected
            .offered
            .iter()
            .filter(|o| !taken.contains(o.external_id.as_str()))
            .map(|o| json!({ "channel": o.channel, "name": o.name, "externalId": o.external_id }))
            .collect()
    };
    let out = json!({ "connected": connected_out, "offered": offered });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

pub const SHARED_SIGN_IN: &str = "platform.shared-sign-in";
pub const SIGNED_IN: &str = "channel-accounts.signed-in";

async fn share_sign_in(ctx: &Ctx, db: &Db, channel: &str, signed: &SignedIn) -> Result<(), Error> {
    let value = json!({ "provider": signed.provider, "app": signed.app, "token": signed.token }).to_string();
    let id = secrets::put(db, PutSecret { purpose: SHARED_SIGN_IN.to_owned(), value, sub_account_id: None }).await?;
    ctx.activity.event(BusinessEventInput {
        record_kind: Some("sign-in".to_owned()),
        record_id: Some(id.clone()),
        ..BusinessEventInput::new(SIGNED_IN, json_map(json!({ "provider": signed.provider, "channel": channel, "signInId": id })))
    });
    Ok(())
}

async fn signed_in_elsewhere(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = |ctx: &Ctx| Ok(kept(ctx, json!({ "connected": [] })));
    let Some(id) = input.get("recordId").and_then(Value::as_str).map(str::to_owned) else { return nothing(&ctx) };
    let Some(value) = secrets::get(db, &id, SHARED_SIGN_IN).await? else { return nothing(&ctx) };
    secrets::delete(db, &id).await?;
    let shared: Value = serde_json::from_str(&value).unwrap_or(Value::Null);
    let (Some("meta"), Some(token), Some(app)) = (shared["provider"].as_str(), shared["token"].as_str(), shared["app"].as_str()) else { return nothing(&ctx) };
    let cut = rows_of(
        db,
        "SELECT * FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND channel IN ('facebook', 'instagram') AND deleted_at IS NULL AND status IN ('revoked', 'failing') AND external_id IS NOT NULL ORDER BY created_at, id",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str())],
    )
    .await?;
    if cut.is_empty() {
        return nothing(&ctx);
    }
    let Some(provider) = deps.provider_for("facebook", &place.sub_account_id).await? else { return nothing(&ctx) };
    let wanted: Vec<String> = cut.iter().map(|r| s(r, "external_id")).collect();
    let credentials: BTreeMap<String, String> = [("userToken", token.to_owned()), ("app", app.to_owned()), ("only", wanted.join(","))].into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
    let options = ConnectOptions { name: None, include_linked: true, place: Some(ChannelPlace { account_id: place.account_id.clone(), sub_account_id: place.sub_account_id.clone() }) };
    let Some(Ok(Done::Ok(connected))) = provider.connect(&credentials, &options).await else { return nothing(&ctx) };
    let mut out = Vec::new();
    for account in &connected.accounts {
        let Some(row) = cut.iter().find(|r| s(r, "channel") == account.channel && text(r, "external_id").as_deref() == Some(account.external_id.as_str())) else { continue };
        let got = insert_account(
            &ctx,
            db,
            &place,
            NewAccount {
                channel: account.channel.clone(),
                name: s(row, "name"),
                address: account.address.clone(),
                external_id: Some(account.external_id.clone()),
                display_name: account.display_name.clone(),
                abilities: account.abilities.clone(),
                ..NewAccount::default()
            },
            deps.now(),
        )
        .await?;
        let rotated = keep_connection(db, &place, &got.row, account.webhook_secret.as_deref(), Again::IfTaken).await?;
        let key = account.key.as_deref().filter(|k| !k.is_empty());
        let fresh = match key {
            Some(key) if account_key(db, &got.row).await?.as_deref() != Some(key) => {
                keep_key(db, &place, &got.row, key).await?;
                true
            }
            _ => false,
        };
        if rotated || fresh {
            credentials_rotated(&ctx, &got.row);
        }
        out.push(channel_account_out(&got.row)?);
    }
    let out = json!({ "connected": out });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

async fn numbers_connect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let ask = NumberAsk {
        number: input["number"].as_str().unwrap_or_default().to_owned(),
        number_id: input
            .get("numberId")
            .and_then(Value::as_str)
            .map(str::to_owned),
        name: input.get("name").and_then(Value::as_str).map(str::to_owned),
        abilities: strings(&input["abilities"]),
        own_account: false,
    };
    connect_number(&deps, &ctx, ask).await
}

async fn close_account(ctx: &Ctx, id: &str, reason: &str) -> Result<Value, Error> {
    let deps = deps_of(ctx)?;
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut row = channel_account_row(db, &place, id, true).await?;
    if s(&row, "status") == "disconnected" {
        return Ok(kept(ctx, channel_account_out(&row)?));
    }
    let provider = deps
        .provider_for(&s(&row, "channel"), &place.sub_account_id)
        .await?;
    let cut_off = s(&row, "status") != "healthy";
    let releases = match &provider {
        Some(_) => deps.can(&s(&row, "channel"), "release").await?,
        None => false,
    };
    let key = if releases {
        account_key(db, &row).await?
    } else {
        None
    };
    if let (Some(provider), Some(key)) = (provider.filter(|_| releases), key) {
        if !held_elsewhere(db, &place, &key, id).await? {
            let releasing = key.clone();
            let told = ctx
                .services
                .outside(
                    Box::new(move |_| {
                        Box::pin(async move {
                            if let Some(released) = provider.release(&releasing).await {
                                released?;
                            }
                            Ok(Value::Null)
                        })
                    }),
                    checks_first(),
                )
                .await
                .is_ok();
            let db = db_of(ctx)?;
            match handle_of(Some(&key)).filter(|_| !told) {
                Some(handle) => {
                    release_later(
                        db,
                        &ReleaseLater {
                            handle,
                            name: Some(s(&row, "name")),
                            tries: None,
                            now: deps.now(),
                            after_ms: None,
                        },
                    )
                    .await?;
                }
                None if !told && !cut_off => {
                    return Err(invalid("id", "Its sign-in could not be given back just now, so the account stays connected. Try again in a moment.").into());
                }
                None => {}
            }
            row = channel_account_row(db, &place, id, true).await?;
            if s(&row, "status") == "disconnected" {
                return Ok(kept(ctx, channel_account_out(&row)?));
            }
        }
    }
    let db = db_of(ctx)?;
    let mut set = Map::new();
    set.insert("status".into(), json!("disconnected"));
    set.insert("status_reason".into(), json!(reason));
    set.insert("disconnected_at".into(), Value::String(iso_ms(deps.now())));
    let after = change_object(ctx, db, &place, &CHANNEL_ACCOUNT, &row, &set).await?;
    if ctx.tenant.principal.kind != PrincipalKind::Provider
        && ctx.tenant.principal.kind != PrincipalKind::System
    {
        match_connection(&deps, db, &place, &after, false, cut_off).await?;
    }
    drop_key(db, &place, &row).await?;
    let row_id = id_of(&row);
    ctx.activity.event(BusinessEventInput {
        record_kind: Some(CHANNEL_ACCOUNT.kind.to_owned()),
        record_id: Some(row_id.clone()),
        ..BusinessEventInput::new(
            "channel-accounts.disconnected",
            json_map(json!({ "channelAccountId": row_id, "reason": reason, "attentionResolved": cut_off_key(&row_id) })),
        )
    });
    channel_account_out(&after)
}

async fn numbers_close(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let reason = input
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or("The number was ported out to another carrier.")
        .to_owned();
    close_account(&ctx, input["id"].as_str().unwrap_or_default(), &reason).await
}

async fn numbers_disconnect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    close_account(
        &ctx,
        input["id"].as_str().unwrap_or_default(),
        "The number was released for unpaid carrier fees.",
    )
    .await
}

async fn disconnect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    close_account(
        &ctx,
        input["id"].as_str().unwrap_or_default(),
        "Disconnected by a person.",
    )
    .await
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let found = rows_of(
        db,
        "SELECT * FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL
           AND ($3::text IS NULL OR channel = $3) AND ($4 OR status <> 'disconnected') ORDER BY created_at, id",
        &[
            p(place.sub_account_id.as_str()),
            p(place.account_id.as_str()),
            p(input.get("channel").and_then(Value::as_str)),
            p(input.get("includeDisconnected").and_then(Value::as_bool) == Some(true)),
        ],
    )
    .await?;
    let out: Vec<Value> = found
        .iter()
        .map(channel_account_out)
        .collect::<Result<_, _>>()?;
    let mut told = json!({ "channelAccounts": out });
    if input.get("channel").is_none_or(|channel| channel == "email")
        && let CallResult::Ok { data, .. } = ctx.tools().call("mailboxes.list", json!({})).await?
    {
        let open = data["mailboxes"].as_array().into_iter().flatten().filter(|mailbox| mailbox["disconnectedAt"].is_null());
        told["mailboxes"] = open.map(|m| json!({ "id": m["id"], "address": m["address"], "status": m["status"], "visibility": m["visibility"] })).collect();
    }
    Ok(told)
}

async fn get_account(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let row = channel_account_row(
        db_of(&ctx)?,
        &place_of(&ctx.tenant)?,
        input["id"].as_str().unwrap_or_default(),
        false,
    )
    .await?;
    channel_account_detail_out(&row, deps.now())
}

async fn pin_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let row = channel_account_row(db_of(&ctx)?, &place_of(&ctx.tenant)?, input["id"].as_str().unwrap_or_default(), false).await?;
    let set = s(&row, "channel") == "whatsapp" && standing_of(&row).is_some_and(|standing| standing["pinSet"] == true);
    let pin = if set { Some(whatsapp_pin(&deps.platform.key("whatsapp-pin")?, &s(&row, "external_id"))?) } else { None };
    Ok(json!({ "pin": pin }))
}

async fn channels_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let providers = deps_of(&ctx)?.providers().await?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let apps = rows_of(
        db,
        "SELECT id, name, abilities FROM channel_providers WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL ORDER BY created_at, id",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str())],
    )
    .await?;
    let mut all: Vec<ChannelRules> = BUILT_IN.clone();
    for a in &apps {
        all.push(app_channel(
            &format!("provider:{}", id_of(a)),
            &s(a, "name"),
            &strings(get(a, "abilities")),
        ));
    }
    let asked = input.get("channel").and_then(Value::as_str);
    let wanted: Vec<&ChannelRules> = all
        .iter()
        .filter(|c| asked.is_none_or(|a| c.channel == a))
        .collect();
    if let Some(asked) = asked {
        if wanted.is_empty() {
            let names: Vec<&str> = all.iter().map(|c| c.channel.as_str()).collect();
            return Err(invalid(
                "channel",
                format!(
                    "\"{asked}\" is not a Channel here. The Channels are {}.",
                    names.join(", ")
                ),
            )
            .into());
        }
    }
    let counts = rows_of(
        db,
        "SELECT CASE WHEN channel = 'mms' THEN 'sms' ELSE channel END AS channel, count(*) AS n FROM channel_accounts
          WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND status <> 'disconnected' GROUP BY 1",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str())],
    )
    .await?;
    let connected: HashMap<String, f64> = counts
        .iter()
        .map(|c| (s(c, "channel"), crate::util::num(c, "n")))
        .collect();
    let out: Vec<Value> = wanted
        .iter()
        .map(|c| {
            json!({
                "channel": c.channel,
                "name": c.name,
                "tier": c.tier,
                "available": matches!(webhook_provider(&c.channel), None | Some("twilio")) || providers.contains_key(&c.channel),
                "abilities": c.abilities,
                "replyWindowHours": c.reply_window_hours.map(madops_base::json::num),
                "personWritesFirst": c.person_writes_first,
                "unavailableIn": c.unavailable_in,
                "rules": c.rules,
                "connectedAccounts": madops_base::json::num(connected.get(&c.channel).copied().unwrap_or(0.0)),
            })
        })
        .collect();
    Ok(json!({ "channels": out }))
}

async fn register(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let webhook_url = input["webhookUrl"].as_str().unwrap_or_default().to_owned();
    let url = madops_base::front::start::whatwg_url(&webhook_url)
        .ok_or_else(|| Error::other(format!("Invalid URL: {webhook_url}")))?;
    if url.protocol != "https:" && url.hostname != "localhost" && url.hostname != "127.0.0.1" {
        return Err(invalid("webhookUrl", "The webhook URL must use https.").into());
    }
    let id = new_id();
    let channel = format!("provider:{id}");
    let name = input["name"].as_str().unwrap_or_default().to_owned();
    let abilities = strings(&input["abilities"]);
    let made = insert_account(
        &ctx,
        db,
        &place,
        NewAccount {
            channel: channel.clone(),
            name: name.clone(),
            abilities: abilities.clone(),
            provider_id: Some(id.clone()),
            ..NewAccount::default()
        },
        deps.now(),
    )
    .await?;
    let mut bytes = [0u8; 24];
    rand::fill(&mut bytes[..]);
    let secret = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
    let secret_id = secrets::put(
        db,
        PutSecret {
            purpose: SIGNING_SECRET_PURPOSE.to_owned(),
            value: secret.clone(),
            sub_account_id: None,
        },
    )
    .await?;
    let principal = &ctx.tenant.principal;
    let row = one_of(
        db,
        "INSERT INTO channel_providers (sub_account_id, account_id, id, name, webhook_url, abilities, app_id, channel_account_id, signing_secret_id)
         VALUES ($1, $2, $3, $4, $5, $6::text[], $7, $8, $9) RETURNING *",
        &[
            p(place.sub_account_id.as_str()),
            p(place.account_id.as_str()),
            p(id.as_str()),
            p(name.as_str()),
            p(webhook_url.as_str()),
            arr(&abilities),
            p(format!("{}:{}", principal.kind.as_str(), principal.id)),
            p(id_of(&made.row)),
            p(secret_id),
        ],
    )
    .await?
    .ok_or_else(|| Error::other("a new Channel provider came back empty"))?;
    log_object(&ctx, &CHANNEL_PROVIDER, None, &row);
    Ok(
        json!({ "id": id, "channel": channel, "name": name, "webhookUrl": webhook_url, "channelAccount": channel_account_out(&made.row)?, "signingSecret": secret }),
    )
}

async fn status_report(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = channel_account_row(
        db,
        &place,
        input["channelAccountId"].as_str().unwrap_or_default(),
        true,
    )
    .await?;
    if !reports_for(db, &place, &ctx, &row).await? {
        return Err(not_found().into());
    }
    let status = input["status"].as_str();
    if s(&row, "status") == "revoked" && status.is_some_and(|status| status != "revoked") && ctx.tenant.principal.kind == PrincipalKind::Provider {
        return channel_account_out(&row);
    }
    let warned = status == Some("healthy") && input["reason"].is_string();
    let over = input["standing"]["restrictedUntil"].as_str().is_some_and(|until| until <= iso_ms(deps.now()).as_str());
    if s(&row, "status") == "failing" && s(&row, "channel") == "whatsapp" && (warned || over) {
        return channel_account_out(&row);
    }
    apply_account_report(&ctx, deps.now(), &row, &input).await
}

async fn health_report(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let row = channel_account_row(
        db_of(&ctx)?,
        &place_of(&ctx.tenant)?,
        input["channelAccountId"].as_str().unwrap_or_default(),
        true,
    )
    .await?;
    apply_account_report(&ctx, deps.now(), &row, &input).await
}

async fn sign_in_link(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let channel = input["channel"].as_str().unwrap_or_default();
    let Some(sign_in) = deps.provider(channel).await?.and_then(|p| p.sign_in()) else {
        return Ok(json!({ "available": false, "url": null }));
    };
    let host = one_of(
        db,
        "SELECT current_setting('mados.request_host', true) AS host",
        &[],
    )
    .await?;
    let origin = host
        .as_ref()
        .and_then(|h| text(h, "host"))
        .filter(|h| !h.is_empty())
        .map(|h| format!("https://{h}"));
    let url = sign_in
        .authorize(&signed_by(&ctx, &place), origin.as_deref())
        .await?;
    Ok(json!({ "available": url.is_some(), "url": url }))
}

fn name_status() -> z::Schema {
    z::enumeration(&[
        "approved",
        "available-without-review",
        "pending-review",
        "declined",
        "expired",
        "none",
    ])
    .nullable()
}

fn business_verification() -> z::Schema {
    z::enumeration(&[
        "verified",
        "pending",
        "not-verified",
        "rejected",
        "expired",
        "revoked",
        "ineligible",
        "failed",
    ])
    .nullable()
}

pub fn tools() -> Vec<Tool> {
    let manage = Permission {
        module: MODULE,
        action: RoleAction::ManageSettings,
    };
    let connect_tool = record_tool(Tool {
        name: "channel-accounts.connect",
        title: "Connect a Channel account",
        description: "Connects a number, page, bot, account or chat widget for a Channel through the provider's own sign-in (credentials { code }) or key (a Telegram bot's { token }; a bot whose messages go to another tool is refused with that tool's address, and { token, replace: \"true\" } moves them here). A WhatsApp number that already has a two-step PIN connects with it as pin beside the code, and keeps it; one without gets a PIN (channel-accounts.pin.get). A Sub-account can hold several per Channel. A number the phone module bought connects with { numberId, number }, keeping the number's id (ownAccount \"true\" for one on the Sub-account's own carrier account, whose bill carries its texts); its sender name with { senderNameId, senderName }, an SMS account that sends only. The Sub-account's own email is its one email Channel account (credentials {}), which adding its first sending domain connects. includeLinked also connects the linked accounts the provider offers in the same sign-in, such as a page's Instagram account. An account already here (the same account at its provider), even one the provider cut off or a person disconnected, is not added again: it comes back as the same Channel account, with its conversations, and reads connected. A Meta sign-in for Messenger or Instagram also refreshes the Facebook Pages and Instagram accounts already connected for posting that it covers.",
        input: z::object([
            ("channel", channel_kind()),
            ("name", z::string().trim().min(1.0).max(200.0).optional()),
            ("credentials", not_a_guess(z::record(z::string(), z::string()))),
            ("includeLinked", z::boolean().default(json!(false))),
        ]),
        output: z::object([
            ("connected", z::array(channel_account()).min(1)),
            ("offered", z::array(linked_offer())),
        ]),
        tables: vec![
            "channel_accounts",
            "conversations",
            "messages",
            "message_attachments",
            "tickets",
            "conversation_drafts",
            "channel_handles",
            "whatsapp_templates",
        ],
        action_class: ActionClass::Reversible,
        permission: manage.clone(),
        sensitive: keys(),
        includes: vec![WHATSAPP_CALLS, HELD_NUMBERS, HELD_SENDER_NAME],
        examples: vec![
            json!({ "channel": "live-chat", "name": "Website chat", "credentials": {} }),
            json!({ "channel": "telegram", "name": "Support bot", "credentials": { "token": "123456:ABC" } }),
        ],
        handler: handler(connect),
        ..Tool::default()
    });
    let numbers = record_tool(Tool {
        name: "channel-accounts.numbers.connect",
        title: "Connect a ported number",
        description: "Connects a number the phone module now holds (a port that completed, as the carrier's signed event reports it) as a Channel account in its Sub-account, keeping the number's id. Only the phone module's signed carrier events call it; people connect numbers through channel-accounts.connect.",
        input: z::object([
            ("numberId", id()),
            (
                "number",
                z::string().regex(
                    r"^\+[1-9]\d{6,14}$",
                    Some("The number in E.164, such as +14155550100."),
                ),
            ),
            ("name", z::string().trim().min(1.0).max(200.0).optional()),
            (
                "abilities",
                z::array(z::enumeration(&["sms", "mms", "voice"]))
                    .min(1)
                    .default(json!(["sms", "mms", "voice"])),
            ),
        ]),
        output: channel_account(),
        tables: vec!["channel_accounts"],
        action_class: ActionClass::Reversible,
        permission: manage.clone(),
        principals: vec![PrincipalKind::Provider],
        examples: vec![json!({ "numberId": EXAMPLE_ID, "number": "+14155550100" })],
        handler: handler(numbers_connect),
        ..Tool::default()
    });
    let close = record_tool(Tool {
        name: "channel-accounts.numbers.close",
        title: "Close a ported-out number",
        description: "Closes the Channel account of a number another carrier took (a port out, as the carrier's signed event reports it): it is disconnected, its conversations stay readable, and nothing sends on it again. Only the phone module's signed carrier events call it; people disconnect accounts through channel-accounts.disconnect.",
        input: z::object([
            ("id", id()),
            ("reason", z::string().trim().min(1.0).max(500.0).optional()),
        ]),
        output: channel_account(),
        tables: vec!["channel_accounts"],
        action_class: ActionClass::Reversible,
        permission: manage.clone(),
        principals: vec![PrincipalKind::Provider],
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(numbers_close),
        ..Tool::default()
    });
    let released_number = record_tool(Tool {
        name: "channel-accounts.numbers.disconnect",
        title: "Disconnect a number released for unpaid fees",
        description: "Disconnects the Channel account of a number the phone module released because its Wallet owed its carrier fees: its conversations stay readable, and nothing sends on it until the number is restored. Only the platform's arrears check (phone.arrears.check) calls it; people disconnect accounts through channel-accounts.disconnect.",
        input: z::object([("id", id())]),
        output: channel_account(),
        tables: vec!["channel_accounts"],
        action_class: ActionClass::Reversible,
        permission: manage.clone(),
        principals: vec![PrincipalKind::System],
        settles: true,
        nested_in: Some(vec!["phone.arrears.check"]),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(numbers_disconnect),
        ..Tool::default()
    });
    let disconnect_tool = record_tool(Tool {
        name: "channel-accounts.disconnect",
        title: "Disconnect a Channel account",
        description: "Disconnects a Channel account a person no longer wants, or removes one that needs reconnecting (connection needs-reconnecting: the provider cut it off or a check failed, where reconnecting through channel-accounts.connect is the usual fix). Its conversations stay readable; new replies on it are refused, and the provider's events for it are refused from now on, so it can be connected in another Sub-account. Connecting it again later brings back the same account.",
        input: z::object([("id", id())]),
        output: channel_account(),
        tables: vec!["channel_accounts"],
        action_class: ActionClass::Reversible,
        permission: manage.clone(),
        sensitive: keys(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(disconnect),
        ..Tool::default()
    });
    let list_tool = record_tool(Tool {
        name: "channel-accounts.list",
        title: "List Channel accounts",
        description: "The Sub-account's Channel accounts with their health, optionally of one Channel. Disconnected ones only when asked. Email comes and goes through a mailbox instead: mailboxes names the connected ones, which mailboxes.list tells in full.",
        input: z::object([
            ("channel", channel_kind().optional()),
            ("includeDisconnected", z::query_boolean().optional()),
        ]),
        output: z::object([
            ("channelAccounts", z::array(channel_account())),
            ("mailboxes", z::array(z::object([("id", id()), ("address", z::string()), ("status", z::string()), ("visibility", z::string())])).optional()),
        ]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: Permission {
            module: MODULE,
            action: RoleAction::View,
        },
        examples: vec![json!({}), json!({ "channel": "sms" })],
        handler: handler(list),
        ..Tool::default()
    });
    let mut get_principals = PRINCIPALS.to_vec();
    get_principals.push(PrincipalKind::Provider);
    let get_tool = record_tool(Tool {
        name: "channel-accounts.get",
        title: "Get a Channel account",
        description: "One Channel account as its page shows it: its health, whether a WhatsApp number stays on the WhatsApp Business app (businessApp), and a wait the network imposes on it, such as its rate limit (waiting). Never its token, key or webhook secret.",
        input: z::object([("id", id())]),
        output: channel_account_detail(),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: Permission {
            module: MODULE,
            action: RoleAction::View,
        },
        principals: get_principals,
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(get_account),
        ..Tool::default()
    });
    let pin = record_tool(Tool {
        name: "channel-accounts.pin.get",
        title: "Read a WhatsApp number's two-step PIN",
        description: "The two-step PIN the WhatsApp number was registered with when it was connected here, which moving the number elsewhere needs. Null when it already had a PIN or was registered already, and for anyone but a person whose Role may manage settings in Conversations. A PIN changed at Meta since then reads as it was.",
        input: z::object([("id", id())]),
        output: z::object([("pin", z::string().nullable())]),
        action_class: ActionClass::Read,
        bearer: Some((vec!["pin"], RoleAction::ManageSettings)),
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(pin_get),
        ..Tool::default()
    });
    let channels = record_tool(Tool {
        name: "channels.list",
        title: "List the Channels",
        description: "Every Channel this Sub-account can use, built in or added by an App: what it can send, its reply window, whether the person must write first, where the network does not offer it, its rules in plain words (the same ones conversations.send refuses by), whether a provider for it is set up here, and how many Channel accounts are connected for it.",
        input: z::object([("channel", z::string().trim().min(1.0).optional())]),
        output: z::object([("channels", z::array(channel_info()))]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: Permission {
            module: MODULE,
            action: RoleAction::View,
        },
        examples: vec![json!({}), json!({ "channel": "whatsapp" })],
        handler: handler(channels_list),
        ..Tool::default()
    });
    let register_tool = record_tool(Tool {
        name: "channel-providers.register",
        title: "Register an App's Channel",
        description: "Adds a new Channel through the published provider interface: we send its outbound messages as signed webhooks to webhookUrl (headers webhook-id, the message id; webhook-timestamp, Unix seconds; webhook-signature, \"v1,\" and the base64 HMAC-SHA256 of '<id>.<timestamp>.<body>' with signingSecret), and it reports inbound messages and delivery states through conversations.inbound.add and conversations.status.report. Makes the Channel's first Channel account. signingSecret is shown once.",
        input: z::object([
            ("name", z::string().trim().min(1.0).max(200.0)),
            ("webhookUrl", z::url()),
            (
                "abilities",
                z::array(z::string()).default(json!(["messages"])),
            ),
        ]),
        output: z::object([
            ("id", id()),
            ("channel", channel_kind()),
            ("name", z::string()),
            ("webhookUrl", z::url()),
            ("channelAccount", channel_account()),
            ("signingSecret", z::string().min(16.0)),
        ]),
        shown_once: vec!["signingSecret"],
        tables: vec!["channel_providers", "channel_accounts"],
        action_class: ActionClass::Reversible,
        permission: manage.clone(),
        examples: vec![
            json!({ "name": "Acme pager", "webhookUrl": "https://pager.example.com/hooks/messages" }),
        ],
        handler: handler(register),
        ..Tool::default()
    });
    let reported = UndoRule::none(
        "An account's state is what its provider reported; a later report changes it.",
    );
    let report = record_tool(Tool {
        name: "channel-accounts.status.report",
        title: "Report a Channel account's state",
        description: "A provider's change to a Channel account, as its signed event or an App's Channel reports it: it revoked our access, a check failed or passed again, or (WhatsApp) its quality rating and messaging limit changed, or Meta reviewed its display name (standing). A revoke stops sends on the account with the provider's reason and raises a Needs attention item.",
        input: z::object([
            ("channelAccountId", id()),
            ("status", z::enumeration(&["healthy", "failing", "revoked"]).optional()),
            ("reason", z::string().trim().min(1.0).optional()),
            (
                "quality",
                z::object([
                    ("rating", z::enumeration(&["high", "medium", "low"])),
                    ("messagingLimit", z::number().int().nullable()),
                ])
                .optional(),
            ),
            (
                "standing",
                z::object([
                    ("nameStatus", name_status().optional()),
                    (
                        "nameRejection",
                        z::string().trim().min(1.0).nullable().optional(),
                    ),
                    ("businessVerification", business_verification().optional()),
                    ("restrictedUntil", z::bounded_instant().nullable().optional()),
                ])
                .optional(),
            ),
        ]),
        output: channel_account(),
        tables: vec!["channel_accounts"],
        action_class: ActionClass::Compensatable,
        undo: reported.clone(),
        permission: Permission {
            module: MODULE,
            action: RoleAction::Edit,
        },
        principals: vec![PrincipalKind::App, PrincipalKind::Provider],
        examples: vec![
            json!({ "channelAccountId": EXAMPLE_ID, "status": "revoked", "reason": "The page removed our access." }),
        ],
        handler: handler(status_report),
        ..Tool::default()
    });
    let health = record_tool(Tool {
        name: "channel-accounts.health.report",
        title: "Report an own number's health",
        description: "For the own provider's health check only: what the Account's own carrier answered for a number it connected here (healthy, or failing with its reason, such as a suspended account), so sends from it stop with that reason until it is healthy again.",
        input: z::object([
            ("channelAccountId", id()),
            ("status", z::enumeration(&["healthy", "failing"])),
            ("reason", z::string().trim().min(1.0).optional()),
        ]),
        output: channel_account(),
        tables: vec!["channel_accounts"],
        action_class: ActionClass::Compensatable,
        undo: reported,
        permission: Permission {
            module: MODULE,
            action: RoleAction::Edit,
        },
        nested_in: Some(vec![
            "own-providers.check",
            "own-providers.recheck",
            "own-providers.account-recheck",
        ]),
        examples: vec![
            json!({ "channelAccountId": EXAMPLE_ID, "status": "failing", "reason": "The account is suspended." }),
        ],
        handler: handler(health_report),
        ..Tool::default()
    });
    let sign_in = record_tool(Tool {
        name: "channel-accounts.sign-in-link",
        title: "Get a Channel's sign-in link",
        description: "The link a person opens to connect an account of a Channel whose provider signs in on a page of its own (WhatsApp, Facebook Messenger and Instagram through Meta's sign-in): signed for this Sub-account, the Channel and the page that asked, good for an hour. The page hands the code and its state back to that page, or shows them to copy; channel-accounts.connect takes them as credentials { code, state }. available is false, with no link, where the Channel's sign-in is not set up on this server.",
        input: z::object([("channel", channel_kind())]),
        output: z::object([("available", z::boolean()), ("url", z::string().nullable())]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: manage,
        examples: vec![json!({ "channel": "whatsapp" })],
        handler: handler(sign_in_link),
        ..Tool::default()
    });
    let elsewhere = record_tool(Tool {
        name: "channel-accounts.signed-in-elsewhere",
        title: "Reconnect the Channel accounts a Meta sign-in covers",
        description: "For the platform's event relay only: when a person signs in with Meta to connect Facebook Pages or Instagram accounts for posting, the same sign-in reconnects the Messenger and Instagram Channel accounts here that Meta cut off or that failed, where it covers them and allows messaging. Accounts a person disconnected stay so; none is added.",
        input: madops_base::event_jobs::event_job_input(),
        output: z::object([("connected", z::array(channel_account()))]),
        tables: vec![
            "channel_accounts",
            "conversations",
            "messages",
            "message_attachments",
            "tickets",
            "conversation_drafts",
            "channel_handles",
            "whatsapp_templates",
        ],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Disconnect an account with channel-accounts.disconnect."),
        permission: manage.clone(),
        principals: vec![PrincipalKind::System],
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "social-accounts.signed-in", "recordKind": "sign-in", "recordId": EXAMPLE_ID })],
        on_events: vec!["social-accounts.signed-in"],
        when_paused: Some(WhenPaused::Hold),
        handler: handler(signed_in_elsewhere),
        ..Tool::default()
    });
    vec![
        elsewhere,
        connect_tool,
        numbers,
        close,
        released_number,
        disconnect_tool,
        list_tool,
        get_tool,
        pin,
        channels,
        register_tool,
        report,
        health,
        sign_in,
    ]
}

const QUALITY_ITEM: &str = "whatsapp-quality";

pub async fn apply_account_report(
    ctx: &Ctx,
    now: i64,
    row: &Row,
    input: &Value,
) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let told = input["status"].as_str();
    let status = told.map_or_else(|| s(row, "status"), str::to_owned);
    let reason = match told {
        Some(_) => input.get("reason").and_then(Value::as_str).map(str::to_owned),
        None => text(row, "status_reason"),
    };
    let reason = reason.filter(|_| status != "healthy" || matches!(s(row, "channel").as_str(), "telegram" | "whatsapp"));
    if told.is_some() && status != "healthy" && reason.is_none() {
        return Err(invalid(
            "reason",
            format!("A {status} report needs the provider's reason."),
        )
        .into());
    }
    let name = s(row, "name");
    if s(row, "status") == "disconnected" {
        return Err(invalid(
            "status",
            format!("{name} is disconnected; the provider's report is not applied."),
        )
        .into());
    }
    let mut set = Map::new();
    set.insert("status".into(), json!(status));
    set.insert("status_reason".into(), json!(reason));
    let quality = input.get("quality").filter(|q| !q.is_null());
    if let Some(q) = quality {
        let mut q = q.as_object().cloned().unwrap_or_default();
        q.insert("changedAt".into(), Value::String(iso_ms(now)));
        set.insert("quality".into(), Value::Object(q));
    }
    let row_quality = get(row, "quality");
    let same_quality = quality.is_none_or(|q| {
        let mut was = Map::new();
        if let Some(r) = row_quality.get("rating") {
            was.insert("rating".into(), r.clone());
        }
        if let Some(l) = row_quality.get("messagingLimit") {
            was.insert("limit".into(), l.clone());
        }
        same_value(
            &Value::Object(was),
            &json!({ "rating": q.get("rating"), "limit": q.get("messagingLimit") }),
        )
    });
    let standing = match input.get("standing").and_then(Value::as_object) {
        Some(told) if s(row, "channel") == "whatsapp" => standing_after(row, told, now),
        _ => None,
    };
    if let Some(standing) = &standing {
        set.insert("standing".into(), standing.clone());
    }
    if get(row, "status") == &set["status"]
        && get(row, "status_reason") == &set["status_reason"]
        && same_quality
        && standing.is_none()
    {
        return channel_account_out(row);
    }
    let after = change_object(ctx, db, &place, &CHANNEL_ACCOUNT, row, &set).await?;
    let row_id = id_of(row);
    let sound = status == "healthy" && reason.is_none();
    if !sound && (s(row, "status") != status || (status == "healthy" && get(row, "status_reason") != &set["status_reason"])) {
        let detail = reason.as_deref().map_or("", |r| madops_base::shared::js::trim(r).trim_end_matches('.')).to_owned();
        ctx.activity.event(BusinessEventInput::new(
            "needs-attention.raised",
            json_map(json!({
                "kind": "channel-account-disconnected",
                "title": match (status.as_str(), s(row, "channel").as_str()) {
                    ("healthy", "whatsapp") => format!("WhatsApp is about to disable {name}"),
                    ("healthy", _) => format!("{name} gets no messages here"),
                    _ => format!("{name} needs to reconnect"),
                },
                "detail": detail,
                "about": { "kind": "channel-account", "id": row_id },
                "fix": { "label": if status == "healthy" && s(row, "channel") == "whatsapp" { "Open Channels".to_owned() } else { format!("Reconnect {name}") }, "tool": null, "input": { "channel": s(row, "channel"), "channelAccountId": row_id }, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), &reconnect_page(&s(row, "channel"), &row_id)) },
                "right": { "module": MODULE, "action": "manage-settings" },
            })),
        ));
    }
    if let Some(q) = quality {
        if !same_quality {
            quality_attention(ctx, row, q);
        }
    }
    let mut data = json_map(json!({ "channelAccountId": row_id, "status": status, "reason": reason, "quality": quality.cloned().unwrap_or(Value::Null) }));
    if sound && (s(row, "status") != "healthy" || !get(row, "status_reason").is_null()) {
        data.insert("attentionResolved".into(), json!(cut_off_key(&row_id)));
    }
    ctx.activity.event(BusinessEventInput::new("channel-accounts.status", data));
    channel_account_out(&after)
}

fn quality_attention(ctx: &Ctx, row: &Row, quality: &Value) {
    let row_id = id_of(row);
    let key = format!("{QUALITY_ITEM}:channel-account:{row_id}");
    let rating = quality["rating"].as_str().unwrap_or_default();
    if rating == "high" {
        ctx.activity.event(BusinessEventInput::new(
            "channel-accounts.quality-restored",
            json_map(json!({ "channelAccountId": row_id, "attentionResolved": key })),
        ));
        return;
    }
    let before = get(row, "quality");
    let rank = |r: &str| match r {
        "high" => 2,
        "medium" => 1,
        _ => 0,
    };
    let before_rating = before
        .get("rating")
        .and_then(Value::as_str)
        .unwrap_or("high");
    let limit = quality.get("messagingLimit").and_then(Value::as_f64);
    let before_limit = before.get("messagingLimit").and_then(Value::as_f64);
    let fell = rank(rating) < rank(before_rating)
        || matches!((limit, before_limit), (Some(now), Some(was)) if now < was);
    if !fell {
        return;
    }
    let name = s(row, "name");
    let limit_words = limit.map_or_else(String::new, |l| {
        format!(
            " It can now start conversations with {} people a day.",
            madops_base::json::js_number(l)
        )
    });
    ctx.activity.event(BusinessEventInput::new(
        "needs-attention.raised",
        json_map(json!({
            "kind": QUALITY_ITEM,
            "title": format!("{name}'s WhatsApp quality rating fell to {rating}"),
            "detail": format!("People blocked or reported its recent messages.{limit_words} Send only to people who asked to hear from you."),
            "about": { "kind": "channel-account", "id": row_id },
            "fix": { "label": "Review the templates", "tool": null, "input": null, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), "settings/channels") },
            "right": { "module": MODULE, "action": "view" },
        })),
    ));
}

pub async fn reports_for(db: &Db, place: &Place, ctx: &Ctx, row: &Row) -> Result<bool, Error> {
    let principal = &ctx.tenant.principal;
    let app = one_of(
        db,
        "SELECT app_id FROM channel_providers WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND deleted_at IS NULL",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(row))],
    )
    .await?;
    if let Some(app) = app {
        return Ok(s(&app, "app_id") == format!("{}:{}", principal.kind.as_str(), principal.id));
    }
    if principal.kind != PrincipalKind::Provider {
        return Ok(false);
    }
    Ok(connection_of(db, row)
        .await?
        .is_some_and(|c| c.id == principal.id))
}
