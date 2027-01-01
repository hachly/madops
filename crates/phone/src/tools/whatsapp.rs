// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{CallResult, Ctx};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode};
use madops_base::event_jobs::event_job_input;
use madops_base::json::JsonObject;
use madops_base::record::{EXAMPLE_ID, Place};
use madops_base::seams::declared::Done;
use madops_base::seams::declared::phone::CarrierResult;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Tool, ToolScope, handler, WhenPaused};
use madops_base::z;
use serde_json::{Value, json};

use crate::carrier::{country_of, number_type_of};
use crate::common::{Deps, Here, SETTINGS, call_data, call_tool, event, here, invalid, now_iso, phone_tool};
use crate::numbers::{NUMBER, answer, default_recording, is_whats_app};
use crate::schemas;
use crate::store::{InsertOptions, LoadOptions, Obj, SaveOptions, Where, by_key, insert, list, load, save};
use crate::tools::numbers::from_carrier_account;
use crate::common::kept_ok as kept;

pub const WHATSAPP_ADD: &str = "phone.whatsapp-numbers.add";

pub async fn whats_app_line(ctx: &Ctx, db: &Db, where_: &Where, named: Option<&str>) -> Result<Obj, Error> {
    let line = match named {
        Some(named) => {
            let Some(line) = load(db, where_, NUMBER, named, LoadOptions::default()).await? else {
                let other = call_tool(ctx, "channel-accounts.get", json!({ "id": named }), None).await?;
                if !other.ok() {
                    return Err(invalid("channelAccountId", "There is no such Channel account here.").into());
                }
                return Err(invalid("channelAccountId", "That Channel account is not a WhatsApp account; WhatsApp calls go from a WhatsApp account.").into());
            };
            if !is_whats_app(&line.data) {
                return Err(invalid("channelAccountId", format!("{} is a number, not a WhatsApp account; call with channel \"call\" from it.", line.str("name").unwrap_or(""))).into());
            }
            line
        }
        None => match list(db, where_, NUMBER, false).await?.into_iter().find(|n| is_whats_app(&n.data) && n.str("status") == Some("active")) {
            Some(line) => line,
            None => return Err(invalid("channelAccountId", "This Sub-account has no WhatsApp account to call from: connect one in Channels.").into()),
        },
    };
    if line.str("status") != Some("active") || !connected(ctx, &line.id).await? {
        return Err(invalid("channelAccountId", format!("{} is not connected: reconnect it in Channels to call on WhatsApp.", line.str("name").unwrap_or(""))).into());
    }
    Ok(line)
}

pub async fn connected(ctx: &Ctx, channel_account_id: &str) -> Result<bool, Error> {
    match call_tool(ctx, "channel-accounts.get", json!({ "id": channel_account_id }), None).await? {
        CallResult::Err(error) => Ok(error.code == ErrorCode::UnknownTool),
        CallResult::Ok { data, .. } => {
            let status = data.get("status").and_then(Value::as_str);
            Ok(status != Some("disconnected") && status != Some("revoked"))
        }
    }
}

const WHATSAPP_ADDED: &str = "phone.whatsapp-number.added";

async fn staff_of(db: &Db, place: &Place) -> Result<Vec<String>, Error> {
    let rows = db
        .query(
            "SELECT u.id FROM users u
      WHERE u.account_id = $2 AND u.deactivated_at IS NULL
        AND (u.reach = 'all' OR EXISTS (SELECT 1 FROM user_reach r WHERE r.sub_account_id = $1 AND r.account_id = u.account_id AND r.user_id = u.id))
      ORDER BY u.id LIMIT 100",
            madops_base::params![place.sub_account_id.as_str(), place.account_id.as_str()],
        )
        .await?;
    Ok(rows.iter().map(|r| r.string("id")).collect())
}

async fn add(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, place, where_ } = here(&ctx)?;
    let channel_account_id = input.get("channelAccountId").and_then(Value::as_str).unwrap_or("").to_owned();
    let number = input.get("number").and_then(Value::as_str).unwrap_or("").to_owned();
    let held = by_key(db, &where_, NUMBER, &number, true).await?;
    if let Some(held) = &held {
        let active = held.str("status") == Some("active");
        if held.id == channel_account_id && active {
            return kept(&ctx, answer(db, held, &deps).await?);
        }
        if !is_whats_app(&held.data) && active {
            event(&ctx, WHATSAPP_ADDED, json!({ "numberId": held.id, "number": number }), Some(&held.id));
            return answer(db, held, &deps).await;
        }
        let mut closed = held.data.clone();
        closed.insert("status".into(), json!("closed"));
        save(&ctx, db, held, &closed, SaveOptions { deleted_at: Some(Some(now_iso(&deps))), ..SaveOptions::default() }).await?;
    }
    let routing = match held.as_ref().filter(|held| is_whats_app(&held.data)).and_then(|held| held.data.get("routing")) {
        Some(routing) => routing.clone(),
        None => {
            let staff = staff_of(db, &place).await?;
            let ring = if staff.is_empty() { json!({ "kind": "voicemail" }) } else { json!({ "kind": "users", "userIds": staff, "mode": "all-at-once" }) };
            json!({ "ring": ring, "ringSeconds": 20, "unanswered": { "kind": "voicemail" }, "hours": null, "outsideHours": null })
        }
    };
    let mut data = JsonObject::new();
    data.insert("number".into(), json!(number));
    data.insert("name".into(), input.get("name").cloned().unwrap_or(Value::Null));
    data.insert("country".into(), json!(country_of(&number).unwrap_or("US")));
    data.insert("type".into(), json!(number_type_of(&number).as_str()));
    data.insert("abilities".into(), json!(["voice"]));
    data.insert("source".into(), json!("own-provider"));
    data.insert("ownProviderId".into(), Value::Null);
    data.insert("status".into(), json!("active"));
    data.insert("releasedAt".into(), Value::Null);
    data.insert("monthlyPriceMicros".into(), json!(0));
    data.insert("emergencyAddress".into(), Value::Null);
    data.insert("routing".into(), routing);
    data.insert("recording".into(), default_recording());
    data.insert("campaignId".into(), Value::Null);
    data.insert("displayName".into(), Value::Null);
    data.insert("userIds".into(), json!([]));
    data.insert("default".into(), json!(false));
    data.insert("region".into(), Value::Null);
    data.insert("bundleId".into(), Value::Null);
    data.insert("carrierRef".into(), json!(""));
    data.insert("tollFree".into(), Value::Null);
    data.insert("lastRang".into(), Value::Null);
    data.insert("channel".into(), json!("whatsapp"));
    let taken_number = number.clone();
    let made = insert(
        &ctx,
        db,
        &where_,
        NUMBER,
        &data,
        InsertOptions {
            id: Some(channel_account_id),
            key: Some(number.clone()),
            taken: Some(Box::new(move || invalid("number", format!("{taken_number} is already held by another number.")))),
            ..InsertOptions::default()
        },
    )
    .await?;
    event(&ctx, WHATSAPP_ADDED, json!({ "numberId": made.id, "number": number }), Some(&made.id));
    answer(db, &made, &deps).await
}

async fn take(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let number = match input.get("recordId").and_then(Value::as_str) {
        None => None,
        Some(id) => load(db, &where_, NUMBER, id, LoadOptions::default()).await?,
    };
    let Some(number) = number.filter(|n| n.str("status") == Some("active") && !(is_whats_app(&n.data) && n.str("carrierRef") != Some(""))) else {
        return kept(&ctx, json!({ "taken": false, "reason": "The number is gone, or its calls are taken already." }));
    };
    let carrier = deps.carrier.clone();
    let dialled = number.str("number").unwrap_or("").to_owned();
    let asked = dialled.clone();
    let taken = from_carrier_account(
        &ctx,
        &deps,
        move |account| async move {
            let taken = carrier.whats_app_number(&asked, &account).await?;
            serde_json::to_value(taken).map_err(|e| Error::other(e.to_string()))
        },
        None,
    )
    .await?;
    let taken: CarrierResult = serde_json::from_value(taken).map_err(|e| Error::other(e.to_string()))?;
    let now = load(db, &where_, NUMBER, &number.id, LoadOptions { lock: true, trash: false }).await?;
    if let (Done::Ok(got), Some(now)) = (&taken, &now)
        && is_whats_app(&now.data)
        && now.str("carrierRef") == Some("")
    {
        let mut data = now.data.clone();
        data.insert("carrierRef".into(), json!(got.reference));
        save(&ctx, db, now, &data, SaveOptions::default()).await?;
    }
    if !ctx.activity.recorded() {
        ctx.activity.keep();
    }
    Ok(match taken {
        Done::Ok(_) => json!({ "taken": true, "reason": null }),
        Done::Not(not) => json!({ "taken": false, "reason": format!("The carrier cannot take WhatsApp calls for {dialled}: {}", not.reason) }),
    })
}

pub fn tools() -> Vec<Tool> {
    vec![
        phone_tool(Tool {
            name: WHATSAPP_ADD,
            title: "Take a WhatsApp account's calls",
            description: "Adds a WhatsApp Channel account's number to the phone system, so WhatsApp calls to it ring the Sub-account's softphones and calls can go from it. Only channel-accounts.connect calls it, as part of connecting the account; its routing and recording change with phone-numbers.update.",
            input: z::object([("channelAccountId", schemas::id()), ("number", schemas::phone_number()), ("name", z::string().trim().min(1).max(200))]),
            output: schemas::phone_number_record(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            nested_in: Some(vec!["channel-accounts.connect"]),
            copy: call_data(),
            examples: vec![json!({ "channelAccountId": EXAMPLE_ID, "number": "+12025550102", "name": "Acme WhatsApp" })],
            handler: handler(add),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone.whatsapp-numbers.take",
            title: "Have the carrier take a WhatsApp number's calls",
            description: "The platform's own job: once a WhatsApp account's number is added (phone.whatsapp-numbers.add), the carrier takes its calls from the Sub-account's carrier account (opened then when it has none). A number gone or taken already is left as it is.",
            input: event_job_input(),
            output: z::object([("taken", z::boolean()), ("reason", z::string().nullable())]),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            principals: vec![PrincipalKind::System],
            on_events: vec![WHATSAPP_ADDED],
            when_paused: Some(WhenPaused::Hold),
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": WHATSAPP_ADDED, "recordKind": "whatsapp-number", "recordId": EXAMPLE_ID })],
            handler: handler(take),
            ..Tool::default()
        }),
    ]
}
