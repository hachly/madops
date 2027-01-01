// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::error::{Error, ErrorCode};
use madops_base::kit::{UsageWhere, record_usage};
use madops_base::record::db_of;
use madops_base::seams::engine::{EnqueueSend, dispatch_prepared, dispatch_ref, dispatch_settlement, enqueue_send};
use madops_base::shared::phone::{display_phones, is_e164};
use madops_base::shared::text_segments::{TEXT_ITEM, text_charge, text_item};
use madops_base::shared::wallet_refusal::wallet_not_sent;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, HeldReservation, Permission, ReserveRequest, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::store::{FindOptions, NewObject, create, find, save};
use crate::util::{EXAMPLE_ID, defaults, js_trim, platform_tool};

pub const TEXT_KIND: &str = "notification-text";
const MODULE: &str = "notifications";
const PURPOSE: &str = "informational:notification";

pub fn text_outcome() -> z::Schema {
    z::object([("status", z::enumeration(&["queued", "off", "no-phone", "no-number", "blocked"])), ("detail", z::string().nullable())])
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextOutcome {
    pub status: &'static str,
    pub detail: Option<String>,
}

impl TextOutcome {
    pub fn to_json(&self) -> Value {
        json!({ "status": self.status, "detail": self.detail })
    }
}

struct Sender {
    from: String,
    account: String,
    stop: Option<String>,
    own_account: bool,
}

const SMS_ESTIMATE: &str = "phone.sms.estimate";

const CONFIRMED_MOBILES: &str = "users.phone-settings.mobiles";

pub const TEXTING_READS: [&str; 3] = [SMS_ESTIMATE, "channel-accounts.list", CONFIRMED_MOBILES];

const NO_NUMBER: &str = "No number or sender name of this Sub-account texts their phone; buy or connect one that does.";

fn field<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    value.and_then(|v| v.get(key))
}

async fn sender_for(ctx: &Ctx, to: &str) -> Result<Option<Sender>, Error> {
    let picked = ctx.tools().call(SMS_ESTIMATE, json!({ "body": "", "to": to })).await?;
    match picked.into_result() {
        Ok(data) => {
            let from = data.get("from");
            let (Some(Value::String(number)), Some(Value::String(channel_account_id))) = (field(from, "number"), field(from, "channelAccountId")) else { return Ok(None) };
            let account = if is_e164(number) { number.clone() } else { format!("sender-name:{channel_account_id}") };
            let own_account = field(from, "ownAccount") == Some(&Value::Bool(true));
            let checked = ctx.tools().call(SMS_ESTIMATE, json!({ "body": "", "to": to, "channelAccountId": channel_account_id })).await?;
            let stop = match checked.into_result() {
                Err(error) => Some(error.message),
                Ok(verdict) => match (field(verdict.get("stop"), "reason"), verdict.get("refuse")) {
                    (Some(Value::String(reason)), _) => Some(reason.clone()),
                    (_, Some(Value::String(refuse))) => Some(refuse.clone()),
                    _ => None,
                },
            };
            Ok(Some(Sender { from: number.clone(), account, stop, own_account }))
        }
        Err(error) => {
            if error.code != ErrorCode::UnknownTool {
                return Ok(None);
            }
            let accounts = ctx.tools().call("channel-accounts.list", json!({ "channel": "sms" })).await?;
            let Ok(data) = accounts.into_result() else { return Ok(None) };
            let listed = data.get("channelAccounts").and_then(Value::as_array).cloned().unwrap_or_default();
            let healthy = listed.iter().find(|a| {
                let address = a.get("address").and_then(Value::as_str);
                let sms = match a.get("abilities") {
                    Some(Value::Array(abilities)) => abilities.iter().any(|x| x.as_str() == Some("sms")),
                    _ => true,
                };
                a.get("status").and_then(Value::as_str) == Some("healthy") && address.is_some_and(is_e164) && sms
            });
            Ok(healthy.and_then(|a| a.get("address").and_then(Value::as_str)).filter(|a| !a.is_empty()).map(|address| Sender {
                from: address.to_owned(),
                account: address.to_owned(),
                stop: None,
                own_account: false,
            }))
        }
    }
}

async fn mobiles_of(ctx: &Ctx, user_ids: &[String]) -> Result<HashMap<String, String>, Error> {
    let mut out = crate::people::phones_of(db_of(ctx)?, user_ids).await?;
    let missing: Vec<&String> = user_ids.iter().filter(|id| !out.contains_key(*id)).collect();
    if missing.is_empty() {
        return Ok(out);
    }
    if let Ok(found) = ctx.tools().call(CONFIRMED_MOBILES, json!({ "userIds": missing })).await?.into_result() {
        for one in found.get("mobiles").and_then(Value::as_array).into_iter().flatten() {
            if let (Some(Value::String(user_id)), Some(Value::String(mobile))) = (one.get("userId"), one.get("mobile")) {
                out.insert(user_id.clone(), mobile.clone());
            }
        }
    }
    Ok(out)
}

fn text_of(title: &str, body: &str) -> String {
    [js_trim(title), js_trim(body)].into_iter().filter(|part| !part.is_empty()).map(display_phones).collect::<Vec<String>>().join("\n")
}

pub struct TextSend {
    pub user_id: String,
    pub notification_id: String,
    pub wants: bool,
}

pub async fn text_users(ctx: &Ctx, sends: &[TextSend], title: &str, body: &str) -> Result<HashMap<String, TextOutcome>, Error> {
    let mut out = HashMap::new();
    let wanted: Vec<&TextSend> = sends.iter().filter(|s| s.wants).collect();
    for s in sends.iter().filter(|s| !s.wants) {
        out.insert(s.user_id.clone(), TextOutcome { status: "off", detail: Some("They turned texts off for this kind of Notification.".into()) });
    }
    if wanted.is_empty() {
        return Ok(out);
    }
    let ids: Vec<String> = wanted.iter().map(|s| s.user_id.clone()).collect();
    let phones = mobiles_of(ctx, &ids).await?;
    let with_phone: Vec<&&TextSend> = wanted.iter().filter(|s| phones.contains_key(&s.user_id)).collect();
    for s in wanted.iter().filter(|s| !phones.contains_key(&s.user_id)) {
        out.insert(s.user_id.clone(), TextOutcome { status: "no-phone", detail: Some("No phone in their profile and no mobile they confirmed.".into()) });
    }
    if with_phone.is_empty() {
        return Ok(out);
    }
    let text = text_of(title, body);
    for s in with_phone {
        let to = phones.get(&s.user_id).cloned().unwrap_or_default();
        let Some(sender) = sender_for(ctx, &to).await? else {
            out.insert(s.user_id.clone(), TextOutcome { status: "no-number", detail: Some(NO_NUMBER.into()) });
            continue;
        };
        let charge = text_charge(&text, Some(&to), Some(&sender.from));
        let held = if sender.stop.is_none() && !sender.own_account {
            ctx.services.reserve(ReserveRequest { item: charge.item.clone(), units: charge.units as f64, sub_account_id: None, hold_days: None }).await?
        } else {
            None
        };
        let refused = match &held {
            Some(HeldReservation::Refused { reason, .. }) => Some(reason.clone()),
            _ => None,
        };
        let status = if sender.stop.is_some() || refused.is_some() { "blocked" } else { "queued" };
        let detail = sender.stop.clone().or_else(|| refused.as_deref().map(|reason| wallet_not_sent(reason, None)));
        let reservation_id = match &held {
            Some(HeldReservation::Reserved { id, .. }) => Some(id.clone()),
            _ => None,
        };
        let mut data = Map::new();
        data.insert("notificationId".into(), json!(s.notification_id));
        data.insert("userId".into(), json!(s.user_id));
        data.insert("to".into(), json!(to));
        data.insert("from".into(), json!(sender.from));
        data.insert("account".into(), json!(sender.account));
        data.insert("body".into(), json!(text));
        data.insert("status".into(), json!(status));
        data.insert("detail".into(), json!(detail));
        data.insert("providerId".into(), Value::Null);
        data.insert("reservationId".into(), json!(reservation_id));
        data.insert("units".into(), json!(charge.units));
        if sender.own_account {
            data.insert("ownAccount".into(), Value::Bool(true));
        }
        let made = create(ctx, NewObject::new(TEXT_KIND, Value::Object(data)).of_user(s.user_id.clone())).await?;
        if status == "queued" {
            enqueue_send(
                db_of(ctx)?,
                &EnqueueSend {
                    id: made.id.clone(),
                    module: MODULE.into(),
                    channel: "sms".into(),
                    purpose: PURPOSE.into(),
                    after_seconds: None,
                    reservation_id: reservation_id.clone(),
                    sender: None,
                    contact_id: None,
                },
            )
            .await?;
        }
        out.insert(s.user_id.clone(), TextOutcome { status: if status == "queued" { "queued" } else { "blocked" }, detail });
    }
    Ok(out)
}

fn units_of(data: &Value) -> Value {
    match data.get("units") {
        Some(units) if !units.is_null() => units.clone(),
        _ => {
            let text = |key: &str| data.get(key).and_then(Value::as_str);
            json!(text_charge(text("body").unwrap_or(""), text("to"), text("from")).units)
        }
    }
}

async fn prepare(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = input.get("id").and_then(Value::as_str).unwrap_or("");
    let text = find(db_of(&ctx)?, TEXT_KIND, id, FindOptions::default()).await?;
    let Some(text) = text.filter(|t| t.deleted_at.is_none()) else { return Ok(json!({ "dispatch": { "gone": { "reason": "The text is gone." } } })) };
    if text.text("status") != Some("queued") {
        return Ok(json!({ "dispatch": { "gone": { "reason": format!("The text is {}.", super::js_string(text.get("status"))) } } }));
    }
    let get = |key: &str| text.get(key).cloned().unwrap_or(Value::Null);
    let send = json!({ "channel": "sms", "to": get("to"), "body": get("body"), "from": get("from"), "account": get("account") });
    let charge = if text.get("ownAccount") == Some(&Value::Bool(true)) {
        json!({ "none": "sent over the Sub-account's own carrier account" })
    } else {
        json!({ "item": text_item(text.text("to"), TEXT_ITEM), "units": units_of(&text.data) })
    };
    Ok(json!({ "dispatch": { "send": send, "consent": { "none": "a Notification's text to the Sub-account's own User, about their work" }, "charge": charge } }))
}

async fn settle(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = input.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
    let Some(text) = find(db_of(&ctx)?, TEXT_KIND, &id, FindOptions { lock: true, ..FindOptions::default() }).await? else { return Ok(json!({ "id": id, "status": "gone" })) };
    let outcome = input.get("outcome").and_then(Value::as_str).unwrap_or("");
    let status = match outcome {
        "sent" => "sent",
        "unknown" => "unknown",
        "stopped" if input.get("status").and_then(Value::as_str) == Some("blocked") => "blocked",
        _ => "failed",
    };
    let detail = if outcome == "sent" {
        Value::Null
    } else {
        match input.get("reason") {
            Some(reason) if !reason.is_null() => reason.clone(),
            _ => json!(if outcome == "unknown" { "We cannot tell whether it reached the carrier, so it is not sent again." } else { "Not sent: it could not be handed to the carrier." }),
        }
    };
    let mut data = text.data_map();
    data.insert("status".into(), json!(status));
    data.insert("detail".into(), detail);
    let provider_id = match input.get("providerId") {
        Some(given) if !given.is_null() => given.clone(),
        _ => text.get("providerId").cloned().unwrap_or(Value::Null),
    };
    data.insert("providerId".into(), provider_id);
    let saved = save(&ctx, &text, Value::Object(data)).await?;
    let sent = outcome == "sent";
    let reservation_id = input.get("reservationId").filter(|v| !v.is_null()).or_else(|| text.get("reservationId").filter(|v| !v.is_null())).cloned();
    if sent || (reservation_id.is_some() && outcome != "unknown") {
        let mut usage = Map::new();
        usage.insert("key".into(), json!(format!("notifications:text:{}", text.id)));
        usage.insert("item".into(), json!(text_item(text.text("to"), TEXT_ITEM)));
        usage.insert("quantity".into(), if sent { units_of(&text.data) } else { json!(0) });
        if let Some(reservation_id) = reservation_id {
            usage.insert("reservationId".into(), reservation_id);
        }
        if let Some(provider_id) = input.get("providerId").filter(|v| !v.is_null()) {
            usage.insert("providerRef".into(), provider_id.clone());
        }
        if text.get("ownAccount") == Some(&Value::Bool(true)) {
            usage.insert("ownAccount".into(), Value::Bool(true));
        }
        record_usage(&ctx.activity, &Value::Object(usage), UsageWhere::default())?;
    }
    if saved == text {
        ctx.activity.keep();
    }
    let mut event = Map::new();
    event.insert("textId".into(), json!(text.id));
    event.insert("notificationId".into(), text.get("notificationId").cloned().unwrap_or(Value::Null));
    event.insert("userId".into(), text.get("userId").cloned().unwrap_or(Value::Null));
    event.insert("status".into(), json!(status));
    ctx.activity.event(BusinessEventInput::new("notifications.text.status", event));
    Ok(json!({ "id": text.id, "status": status }))
}

pub fn text_dispatch_tools() -> Vec<Tool> {
    let prepare = platform_tool(Tool {
        name: "notifications.dispatch.prepare",
        title: "Prepare a Notification's text to go",
        description: "For the dispatcher only: a Notification's queued text to a User, as it leaves for the carrier. One no longer queued says so instead.",
        input: dispatch_ref(),
        output: dispatch_prepared(),
        tables: vec![],
        action_class: ActionClass::Read,
        scope: ToolScope::SubAccount,
        principals: vec![PrincipalKind::System],
        permission: Permission { module: "contacts", action: RoleAction::View },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(prepare),
        ..defaults()
    });
    let settle = platform_tool(Tool {
        name: "notifications.dispatch.settle",
        title: "Record what became of a Notification's text",
        description: "For the dispatcher only: what the carrier answered when a Notification's text was handed over (sent with its id, refused, failed, unknown or stopped), recorded on the text and charged to the Wallet once sent.",
        input: dispatch_settlement(),
        output: z::object([("id", z::uuid()), ("status", z::string())]),
        tables: vec!["platform_objects"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("What a carrier answered stays what it answered."),
        scope: ToolScope::SubAccount,
        principals: vec![PrincipalKind::System],
        permission: Permission { module: "contacts", action: RoleAction::View },
        examples: vec![json!({ "id": EXAMPLE_ID, "outcome": "sent", "providerId": "SM0001" })],
        handler: handler(settle),
        ..defaults()
    });
    vec![prepare, settle]
}
