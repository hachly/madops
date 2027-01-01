// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use madops_base::context::{BusinessEventInput, ChangeLine, Ctx, OutsideAgain, OutsideOptions, kept};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::event_jobs::event_job_input;
use madops_base::ids::new_id;
use madops_base::js::date_parse;
use madops_base::json::{iso_ms, stringify};
use madops_base::kit::not_a_guess;
use madops_base::record::hooks::{OwnConnection, OwnConnections};
use madops_base::record::util::{contact_display_name, forbidden};
use madops_base::record::{Place, RecordUndoTarget, Restored, acting_user, db_of, invalid, json_object, not_found, place_of, rows, text};
use madops_base::seams::calendar_providers::{ConnectSign, Connected, OutsideCalendar, OutsideError, OutsideMethod, OutsideProvider, Place as OutsidePlace, outside_provider_title};
use madops_base::seams::engine::{ReleaseLater, release_later};
use madops_base::seams::networks::SignInPlace;
use madops_base::seams::relay::{RelayError, handle_of};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::booking::{booked_contacts, load_bookings};
use crate::defs;
use madops_base::shared::wall_clock::known_time_zone;
use crate::schemas::{clash, connection, id, instant, local_when};
use crate::store::{Find, LOCK, Obj, find_object, get_object, insert_object, kinds, list_objects, log_object, same_value, save_object, save_object_at};
use crate::sync::{clash_id, clashes_now, freed_busy, kind_name, sign_in, unpark, unpark_uncopied, without_link};
use crate::tools::common::{pass_on, start_of};
use crate::tools::elsewhere::recheck_elsewhere;

pub const CONNECTION_CHOICES: &str = "calendar-connection-choices";

const FIXES: [&str; 3] = ["reschedule", "cancel", "keep-both"];
const DELETED_FIXES: [&str; 2] = ["cancel", "keep-both"];

fn s<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn calendars_of(data: &Value) -> Vec<Value> {
    data.get("calendars").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn truthy(v: Option<&Value>) -> bool {
    v.is_some_and(madops_base::js::truthy)
}

fn connection_out(obj: &Obj) -> Value {
    let d = &obj.data;
    let calendars = calendars_of(d);
    let refused = if truthy(d.get("writeRefused")) {
        calendars.iter().find(|c| truthy(c.get("receivesBookings"))).and_then(|c| c.get("name").cloned()).filter(|n| !n.is_null()).unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    json!({
        "id": obj.id,
        "userId": d.get("userId").cloned().unwrap_or(Value::Null),
        "provider": d.get("provider").cloned().unwrap_or(Value::Null),
        "kind": d.get("kind").cloned().unwrap_or(Value::Null),
        "status": d.get("status").cloned().unwrap_or(Value::Null),
        "calendars": calendars,
        "refusedCalendar": refused,
        "lastSyncedAt": d.get("lastSyncedAt").cloned().unwrap_or(Value::Null),
        "withoutLink": [],
    })
}

fn choices(data: &Value) -> Value {
    let calendars: Vec<Value> = calendars_of(data)
        .iter()
        .map(|c| json!({ "id": c.get("id").cloned().unwrap_or(Value::Null), "blocks": c.get("blocks").cloned().unwrap_or(Value::Null), "receivesBookings": c.get("receivesBookings").cloned().unwrap_or(Value::Null) }))
        .collect();
    json!({ "calendars": calendars })
}

fn receives(data: &Value) -> Option<Value> {
    calendars_of(data).into_iter().find(|c| truthy(c.get("receivesBookings"))).and_then(|c| c.get("id").cloned()).filter(|id| !id.is_null())
}

fn set_choices(data: &Value, requested: &[Value]) -> Value {
    let calendars: Vec<Value> = calendars_of(data)
        .into_iter()
        .map(|calendar| match requested.iter().find(|choice| choice.get("id") == calendar.get("id")) {
            Some(given) => {
                let mut next = calendar.as_object().cloned().unwrap_or_default();
                next.insert("blocks".into(), given.get("blocks").cloned().unwrap_or(Value::Null));
                next.insert("receivesBookings".into(), given.get("receivesBookings").cloned().unwrap_or(Value::Null));
                Value::Object(next)
            }
            None => calendar,
        })
        .collect();
    let mut next = data.as_object().cloned().unwrap_or_default();
    next.insert("calendars".into(), Value::Array(calendars));
    let mut next = Value::Object(next);
    if receives(&next) != receives(data) {
        if let Some(map) = next.as_object_mut() {
            map.shift_remove("writeRefused");
        }
    }
    next
}

fn with(data: &Value, pairs: Vec<(&str, Value)>) -> Value {
    let mut next = data.as_object().cloned().unwrap_or_default();
    for (key, value) in pairs {
        next.insert(key.into(), value);
    }
    Value::Object(next)
}

async fn save_connection(db: &Db, place: &Place, current: &Obj, next: &Value) -> Result<Obj, Error> {
    save_object(db, place, current, &with(next, vec![("choicesVersion", json!(current.version + 1))])).await
}

pub struct ConnectionChoicesUndo;

#[async_trait]
impl RecordUndoTarget for ConnectionChoicesUndo {
    fn history_kinds(&self) -> Option<Vec<String>> {
        Some(vec![kinds::CONNECTION.to_owned()])
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let current = find_object(db, place, kinds::CONNECTION, record_id, LOCK).await?;
        Ok(current.and_then(|c| c.data.get("choicesVersion").and_then(Value::as_i64)))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let current = get_object(db, place, kinds::CONNECTION, record_id, LOCK).await?;
        let requested = state.get("calendars").and_then(Value::as_array).cloned().unwrap_or_default();
        let next = set_choices(&current.data, &requested);
        let saved = save_connection(db, place, &current, &next).await?;
        if receives(&next) != receives(&current.data) {
            unpark_uncopied(db, &place.sub_account_id, s(&current.data, "userId").unwrap_or("")).await?;
        }
        Ok(Restored { version: saved.version, also_changed: None, put: None })
    }
}

async fn open_clashes(db: &Db, place: &Place, user_id: &str, stored: &[Obj], now: i64) -> Result<Vec<Value>, Error> {
    let kept: HashSet<String> = stored.iter().filter(|c| s(&c.data, "fix") == Some("keep-both")).map(|c| clash_id(&c.data)).collect();
    Ok(clashes_now(db, place, user_id, now).await?.into_iter().filter(|c| !kept.contains(&clash_id(c))).collect())
}

fn clash_out(id: &str, d: &Value, named: Option<&str>) -> Value {
    let deleted = s(d, "kind") == Some("deleted");
    let message = match (deleted, named, s(d, "calendar"), s(d, "when")) {
        (true, Some(named), Some(calendar), Some(when)) => json!(format!("Your {calendar} event for {named} {when} was deleted; the appointment still stands.")),
        _ => d.get("message").cloned().unwrap_or(Value::Null),
    };
    json!({
        "id": id,
        "userId": d.get("userId").cloned().unwrap_or(Value::Null),
        "bookingId": d.get("bookingId").cloned().unwrap_or(Value::Null),
        "outsideEventId": d.get("outsideEventId").cloned().unwrap_or(Value::Null),
        "message": message,
        "fixes": if deleted { json!(DELETED_FIXES) } else { json!(FIXES) },
        "status": d.get("status").cloned().unwrap_or(Value::Null),
    })
}

fn me(ctx: &Ctx) -> Result<String, Error> {
    acting_user(&ctx.tenant).ok_or_else(|| forbidden("Only a User, or an agent acting for one, connects their own outside accounts.", None).into())
}

async fn own_connection(ctx: &Ctx, id: &str) -> Result<Obj, Error> {
    let db = db_of(ctx)?;
    let conn = get_object(db, &place_of(&ctx.tenant)?, kinds::CONNECTION, id, LOCK).await?;
    if s(&conn.data, "userId") != Some(me(ctx)?.as_str()) {
        return Err(forbidden("Only the User who connected an outside account changes it.", None).into());
    }
    Ok(conn)
}

fn ids_of(calendars: &[OutsideCalendar]) -> Vec<String> {
    calendars.iter().map(|c| c.id.clone()).collect()
}

fn same_account(data: &Value, answer: &Connected) -> bool {
    let account = s(data, "account");
    if account == Some(answer.account.as_str()) {
        return true;
    }
    if handle_of(account).is_none() || handle_of(Some(&answer.account)).is_none() {
        return false;
    }
    let held_list: Vec<String> = calendars_of(data).iter().filter_map(|c| s(c, "id").map(str::to_owned)).collect();
    let given_list = ids_of(&answer.calendars);
    if let Some(own) = held_list.first() {
        if Some(own) == given_list.first() {
            return true;
        }
    }
    let held: HashSet<&String> = held_list.iter().collect();
    let given: HashSet<&String> = given_list.iter().collect();
    if held.is_empty() || given.is_empty() {
        return false;
    }
    held.iter().all(|id| given.contains(id)) || given.iter().all(|id| held.contains(id))
}

fn used_elsewhere(held: &[Obj], conn: &Obj) -> bool {
    held.iter().any(|c| c.id != conn.id && s(&c.data, "provider") == s(&conn.data, "provider") && s(&c.data, "account") == s(&conn.data, "account") && s(&c.data, "status") != Some("disconnected"))
}

#[derive(Clone)]
struct Released {
    account: String,
    told: bool,
}

async fn released(provider: &Arc<dyn OutsideProvider>, account: &str) -> Option<Released> {
    let told = provider.release(account).await?.is_ok();
    Some(Released { account: account.to_owned(), told })
}

async fn release_untold(ctx: &Ctx, provider: &str, given: Option<&Released>) -> Result<(), Error> {
    let handle = given.filter(|g| !g.told).and_then(|g| handle_of(Some(&g.account)));
    if let Some(handle) = handle {
        release_later(db_of(ctx)?, &ReleaseLater { handle, name: Some(provider.to_owned()), tries: None, now: ctx.now(), after_ms: None }).await?;
    }
    Ok(())
}

fn released_json(given: &Option<Released>) -> Value {
    match given {
        Some(r) => json!({ "account": r.account, "told": r.told }),
        None => Value::Null,
    }
}

fn released_of(v: &Value) -> Option<Released> {
    Some(Released { account: s(v, "account")?.to_owned(), told: v.get("told").and_then(Value::as_bool).unwrap_or(false) })
}

fn direction_recorded(ctx: &Ctx, connection_id: &str, provider: &str, direction: &madops_base::seams::calendar_providers::Direction, by: &str) {
    ctx.activity.event(BusinessEventInput::new(
        "calendars.connection.direction.recorded",
        json_object(&json!({ "connectionId": connection_id, "provider": provider, "version": direction.version, "givenAt": direction.given_at, "by": by })),
    ));
}

fn checks_first() -> Option<OutsideOptions> {
    Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::ChecksFirst) })
}

fn provider_named(ctx: &Ctx, name: &str) -> Option<Arc<dyn OutsideProvider>> {
    madops_base::seams::calendar_providers::outside_provider_named(&ctx.services.seams(), name)
}

fn no_provider(kind: &str, name: &str) -> Error {
    invalid("provider", format!("This server has no {kind} provider called {name}.")).into()
}

fn sign_place(sub_account_id: &str, started_by: Option<&str>) -> SignInPlace {
    SignInPlace { sub_account_id: sub_account_id.to_owned(), user_id: None, started_by: started_by.map(str::to_owned) }
}

fn origin_of(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else { return "null".to_owned() };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("").to_lowercase();
    let scheme = scheme.to_lowercase();
    let host = match scheme.as_str() {
        "https" => host.strip_suffix(":443").map(str::to_owned).unwrap_or(host),
        "http" => host.strip_suffix(":80").map(str::to_owned).unwrap_or(host),
        _ => host,
    };
    format!("{scheme}://{host}")
}

async fn approval(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let user_id = me(&ctx)?;
    let name = s(&input, "provider").unwrap_or("");
    let kind = s(&input, "kind").unwrap_or("");
    let provider = provider_named(&ctx, name).filter(|p| kind_name(p.kind()) == kind).ok_or_else(|| no_provider(kind, name))?;
    let sign = sign_in(&ctx.services.seams())?;
    if !provider.offers(OutsideMethod::ApprovalUrl) {
        return Err(invalid("provider", format!("{name} has no approval screen set up on this server.")).into());
    }
    let found = rows(db_of(&ctx)?, "SELECT current_setting('mados.request_host', true) AS host", &[]).await?;
    let host = found.first().and_then(|r| r.str("host")).filter(|h| !h.is_empty());
    let place = place_of(&ctx.tenant)?;
    let state = sign.state(&sign_place(&place.sub_account_id, Some(&user_id)), name, host.map(|h| format!("https://{h}")).as_deref(), Some(&user_id));
    let redirect_uri = sign.redirect_uri(name);
    let at = OutsidePlace { account_id: place.account_id.clone(), sub_account_id: place.sub_account_id.clone() };
    let url = match provider.approval_url(&state, &redirect_uri, &user_id, Some(&at)).await {
        Some(Ok(url)) => url,
        Some(Err(error)) => return Err(Error::other(error.to_string())),
        None => return Err(Error::other("provider.approvalUrl is not a function")),
    };
    Ok(json!({ "provider": name, "url": url, "state": state, "callbackOrigin": origin_of(&redirect_uri) }))
}

#[derive(Clone, Copy)]
enum Given {
    Refused,
    Uncertain,
}

async fn store_connection(ctx: &Ctx, place: &Place, user_id: &str, name: &str, kind: &str, answer: &Connected) -> Result<(Obj, bool), Error> {
    let db = db_of(ctx)?;
    rows(db, "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))", &[text(&stringify(&json!([place.sub_account_id, user_id, name, answer.account])))]).await?;
    let found = list_objects(db, place, kinds::CONNECTION, Some(false), None).await?;
    let matches: Vec<&Obj> = found.iter().filter(|c| s(&c.data, "userId") == Some(user_id) && s(&c.data, "provider") == Some(name)).collect();
    if let Some(active) = matches.iter().find(|c| s(&c.data, "status") == Some("connected") && s(&c.data, "account") == Some(answer.account.as_str())) {
        return Ok(((*active).clone(), false));
    }
    let known = matches
        .iter()
        .filter(|c| matches!(s(&c.data, "status"), Some("broken" | "disconnected")) && same_account(&c.data, answer))
        .min_by_key(|c| s(&c.data, "status") != Some("broken"));
    let row = if let Some(known) = known {
        let before = get_object(db, place, kinds::CONNECTION, &known.id, LOCK).await?;
        let next = with(&before.data, vec![("account", json!(answer.account)), ("status", json!("connected"))]);
        let row = save_connection(db, place, &before, &next).await?;
        log_object(ctx, Some(&before), &row);
        unpark(db, &place.sub_account_id, user_id).await?;
        row
    } else {
        let calendars: Vec<Value> = answer.calendars.iter().enumerate().map(|(i, c)| json!({ "id": c.id, "name": c.name, "blocks": c.own, "receivesBookings": i == 0 })).collect();
        let data = json!({ "userId": user_id, "provider": name, "kind": kind, "account": answer.account, "status": "connected", "calendars": calendars, "lastSyncedAt": null });
        let row = insert_object(db, place, kinds::CONNECTION, &new_id(), &data, None).await?;
        log_object(ctx, None, &row);
        row
    };
    if let Some(direction) = &answer.direction {
        direction_recorded(ctx, &row.id, name, direction, user_id);
    }
    Ok((row, true))
}

async fn connect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let user_id = me(&ctx)?;
    if s(&input, "userId").is_some_and(|u| u != user_id) {
        return Err(forbidden("Only that User can connect their own outside account.", None).into());
    }
    let name = s(&input, "provider").unwrap_or("").to_owned();
    let kind = s(&input, "kind").unwrap_or("").to_owned();
    let provider = provider_named(&ctx, &name).filter(|p| kind_name(p.kind()) == kind).ok_or_else(|| no_provider(&kind, &name))?;
    let mailbox_id = s(&input, "googleMailboxId").map(str::to_owned);
    let code = s(&input, "code").map(str::to_owned);
    let state = s(&input, "state").map(str::to_owned);
    let mailbox = mailbox_id.is_some();
    let blank = |v: &Option<String>| v.as_deref().is_none_or(str::is_empty);
    if if mailbox { code.is_some() || state.is_some() } else { blank(&code) || blank(&state) } {
        return Err(invalid("state", "Supply either a Google mailbox or an approval code and state.").into());
    }
    let principal = &ctx.tenant.principal;
    if mailbox && (principal.kind != PrincipalKind::User || principal.on_behalf_of.is_some() || !provider.offers(OutsideMethod::ConnectMailbox)) {
        return Err(forbidden("Only the mailbox owner can link their Google services.", None).into());
    }
    let signing = if mailbox { None } else { Some(sign_in(&ctx.services.seams())?) };
    if let Some(signing) = &signing {
        if !signing.check(state.as_deref().unwrap_or(""), &sign_place(&place.sub_account_id, None), &name, Some(&user_id)) {
            if let Some(code) = code.clone().filter(|c| !c.is_empty() && provider.offers(OutsideMethod::Spend)) {
                let spender = provider.clone();
                ctx.services
                    .outside(
                        Box::new(move |_caller| {
                            Box::pin(async move {
                                match spender.spend(&code).await {
                                    Some(Err(error)) => Err(Error::other(error.to_string())),
                                    _ => Ok(Value::Null),
                                }
                            })
                        }),
                        checks_first(),
                    )
                    .await?;
            }
            return Err(invalid("state", "This approval was not started here for this account, or it expired. Start connecting again from Calendar sync.").into());
        }
    }
    let sign = match (&signing, &state) {
        (Some(signing), Some(state)) if !mailbox && !state.is_empty() => Some(ConnectSign {
            state: state.clone(),
            redirect_uri: signing.redirect_uri(&name),
            place: OutsidePlace { account_id: place.account_id.clone(), sub_account_id: place.sub_account_id.clone() },
        }),
        _ => None,
    };
    let held = list_objects(db_of(&ctx)?, &place, kinds::CONNECTION, Some(false), None).await?;
    let given_kind: Arc<Mutex<Option<Given>>> = Arc::new(Mutex::new(None));
    let outcome = {
        let provider = provider.clone();
        let held = held.clone();
        let user_id = user_id.clone();
        let name = name.clone();
        let place = place.clone();
        let slot = given_kind.clone();
        ctx.services
            .outside(
                Box::new(move |_caller| {
                    Box::pin(async move {
                        let answered: Result<Connected, OutsideError> = match &mailbox_id {
                            Some(mailbox_id) => {
                                let at = OutsidePlace { account_id: place.account_id.clone(), sub_account_id: place.sub_account_id.clone() };
                                match provider.connect_mailbox(mailbox_id, &user_id, &at).await {
                                    None => Err(OutsideError::Other(Error::other("Google Workspace connections are unavailable."))),
                                    Some(found) => found.map(|m| Connected { meet_account: None, account: m.account, calendars: m.calendars, direction: None }),
                                }
                            }
                            None => match code.as_deref().filter(|c| !c.is_empty()) {
                                None => Err(OutsideError::Other(invalid("code", "An approval code is required.").into())),
                                Some(code) => provider.connect(code, &user_id, sign.as_ref()).await,
                            },
                        };
                        let answer = match answered {
                            Ok(answer) => answer,
                            Err(error) => {
                                let mut held = slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                                *held = match &error {
                                    OutsideError::Relay(RelayError::Refusal { .. }) => Some(Given::Refused),
                                    OutsideError::Relay(RelayError::Uncertain { .. }) => Some(Given::Uncertain),
                                    _ => None,
                                };
                                return Err(Error::other(error.to_string()));
                            }
                        };
                        let again = held.iter().find(|c| s(&c.data, "userId") == Some(user_id.as_str()) && s(&c.data, "provider") == Some(name.as_str()) && s(&c.data, "status") == Some("broken") && same_account(&c.data, &answer));
                        let mut given = None;
                        if let Some(again) = again {
                            if s(&again.data, "account") != Some(answer.account.as_str()) && !used_elsewhere(&held, again) {
                                given = released(&provider, s(&again.data, "account").unwrap_or("")).await;
                            }
                        }
                        Ok(json!({ "answer": serde_json::to_value(&answer).map_err(|e| Error::other(e.to_string()))?, "given": released_json(&given) }))
                    })
                }),
                checks_first(),
            )
            .await
    };
    let done = match outcome {
        Ok(done) => done,
        Err(error) => {
            let given = *given_kind.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            return Err(match given {
                Some(Given::Refused) => invalid("code", format!("The relay refused this sign-in: {error}")),
                Some(Given::Uncertain) => invalid("code", "The relay did not answer, so nothing was connected; try connecting again."),
                None if mailbox => invalid("googleMailboxId", "Could not link this service. Check the permissions granted to this Google mailbox and try again."),
                None => invalid("code", "The provider did not accept this sign-in code. Sign in with it again."),
            }
            .into());
        }
    };
    let account: Connected = serde_json::from_value(done.get("answer").cloned().unwrap_or(Value::Null)).map_err(|e| Error::other(e.to_string()))?;
    let given = done.get("given").and_then(released_of);
    release_untold(&ctx, &name, given.as_ref()).await?;
    let (main, main_changed) = store_connection(&ctx, &place, &user_id, &name, &kind, &account).await?;
    let video_changed = match account.meet_account.as_ref().filter(|m| !m.is_empty() && name == "google") {
        Some(meet) => store_connection(&ctx, &place, &user_id, "google-meet", "video", &Connected { meet_account: None, account: meet.clone(), calendars: Vec::new(), direction: None }).await?.1,
        None => false,
    };
    let result = connection_out(&main);
    Ok(if main_changed || video_changed { result } else { kept(&ctx, result) })
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let current = own_connection(&ctx, s(&input, "id").unwrap_or("")).await?;
    let requested = input.get("calendars").and_then(Value::as_array).cloned().unwrap_or_default();
    let next = set_choices(&current.data, &requested);
    let many = |list: &[Value]| list.iter().filter(|c| truthy(c.get("receivesBookings"))).count() > 1;
    if many(&requested) || many(&calendars_of(&next)) {
        return Err(invalid("calendars", "Only one outside calendar can receive bookings.").into());
    }
    let have = calendars_of(&current.data);
    for (i, c) in requested.iter().enumerate() {
        if !have.iter().any(|x| x.get("id") == c.get("id")) {
            return Err(invalid(format!("calendars.{i}.id"), "No such calendar in this account.").into());
        }
    }
    if same_value(&next, &current.data) {
        return Ok(kept(&ctx, connection_out(&current)));
    }
    let saved = save_connection(db, &place, &current, &next).await?;
    if receives(&next) != receives(&current.data) {
        unpark_uncopied(db, &place.sub_account_id, s(&current.data, "userId").unwrap_or("")).await?;
    }
    let version_before = current.data.get("choicesVersion").and_then(Value::as_i64).unwrap_or(current.version);
    ctx.activity.change(ChangeLine::new(CONNECTION_CHOICES, current.id.clone(), Some(json_object(&choices(&current.data))), Some(json_object(&choices(&saved.data))), Some(version_before), saved.version));
    Ok(connection_out(&saved))
}

async fn disconnect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let id = s(&input, "id").unwrap_or("").to_owned();
    let before = own_connection(&ctx, &id).await?;
    if s(&before.data, "status") == Some("disconnected") {
        return Ok(kept(&ctx, connection_out(&before)));
    }
    let provider_name = s(&before.data, "provider").unwrap_or("").to_owned();
    let provider = provider_named(&ctx, &provider_name);
    let held = list_objects(db_of(&ctx)?, &place, kinds::CONNECTION, Some(false), None).await?;
    if let Some(provider) = provider.filter(|p| p.offers(OutsideMethod::Release)) {
        if !used_elsewhere(&held, &before) {
            let account = s(&before.data, "account").unwrap_or("").to_owned();
            let given = ctx
                .services
                .outside(Box::new(move |_caller| Box::pin(async move { Ok(released_json(&released(&provider, &account).await)) })), checks_first())
                .await?;
            release_untold(&ctx, &provider_name, released_of(&given).as_ref()).await?;
        }
    }
    let current = own_connection(&ctx, &id).await?;
    if s(&current.data, "status") == Some("disconnected") {
        return Ok(kept(&ctx, connection_out(&current)));
    }
    let kept_account = s(&current.data, "account");
    let account = if handle_of(kept_account).is_none() { kept_account.map_or(Value::Null, |a| json!(a)) } else { json!("") };
    let saved = end_connection(&ctx, &place, &current, ("account", account)).await?;
    log_object(&ctx, Some(&current), &saved);
    Ok(connection_out(&saved))
}

async fn end_connection(ctx: &Ctx, place: &Place, current: &Obj, with_it: (&str, Value)) -> Result<Obj, Error> {
    let db = db_of(ctx)?;
    let saved = save_connection(db, place, current, &with(&current.data, vec![with_it, ("status", json!("disconnected"))])).await?;
    let user_id = s(&current.data, "userId").unwrap_or("").to_owned();
    unpark(db, &place.sub_account_id, &user_id).await?;
    if let Some((from, to)) = freed_busy(&current.data, ctx.now(), &[]) {
        recheck_elsewhere(db, &[user_id], from, to, false).await?;
    }
    Ok(saved)
}

async fn held(db: Db, account_id: String, user_id: String) -> Result<Vec<OwnConnection>, Error> {
    let found = rows(
        &db,
        "SELECT sub_account_id::text AS sub, data->>'provider' AS provider, data->>'status' = 'disconnected' AS ended FROM calendar_objects
          WHERE account_id = $1 AND sub_account_id = ANY ((SELECT tenancy.sub_account_ids())::uuid[]) AND tenancy.sub_account_live(account_id, sub_account_id)
            AND kind = $3 AND deleted_at IS NULL AND data->>'userId' = $2 AND (data->>'status' <> 'disconnected' OR data->'ownerLeft' = 'true'::jsonb) ORDER BY 2, id",
        &[text(&account_id), text(&user_id), text(kinds::CONNECTION)],
    )
    .await?;
    Ok(found
        .iter()
        .map(|r| OwnConnection { sub_account_id: r.string("sub"), name: outside_provider_title(&r.string("provider")).to_owned(), shared: false, ended: r.bool("ended") == Some(true) })
        .collect())
}

async fn follow_owner(ctx: Ctx, place: Place, user_id: String, works_here: bool) -> Result<(), Error> {
    let db = db_of(&ctx)?;
    for found in list_objects(db, &place, kinds::CONNECTION, Some(false), None).await?.iter().filter(|c| s(&c.data, "userId") == Some(user_id.as_str())) {
        let current = get_object(db, &place, kinds::CONNECTION, &found.id, LOCK).await?;
        let ended = s(&current.data, "status") == Some("disconnected");
        if works_here {
            if !ended || !truthy(current.data.get("ownerLeft")) {
                continue;
            }
            save_connection(db, &place, &current, &with(&current.data, vec![("ownerLeft", json!(false))])).await?;
            let title = format!("{} needs to reconnect", outside_provider_title(s(&current.data, "provider").unwrap_or("")));
            let notify = json!({ "userIds": [user_id], "title": title, "body": "It was disconnected when you left. Connect it again in Calendar sync.", "recordId": current.id, "recordKind": kinds::CONNECTION });
            connection_event(&ctx, "calendars.connection.owner-back", &current.id, json!({ "connectionId": current.id, "notify": notify }));
        } else if !ended {
            end_connection(&ctx, &place, &current, ("ownerLeft", json!(true))).await?;
            connection_event(&ctx, defs::OWNER_LEFT, &current.id, json!({ "connectionId": current.id }));
        }
    }
    Ok(())
}

fn connection_event(ctx: &Ctx, kind: &str, id: &str, data: Value) {
    ctx.activity.event(BusinessEventInput { record_kind: Some(kinds::CONNECTION.to_owned()), record_id: Some(id.to_owned()), ..BusinessEventInput::new(kind, json_object(&data)) });
}

pub fn own_connections() -> OwnConnections {
    OwnConnections {
        held: Arc::new(|db, account_id, user_id| Box::pin(held(db, account_id, user_id))),
        follow: Arc::new(|ctx, place, user_id, works_here| Box::pin(follow_owner(ctx, place, user_id, works_here))),
    }
}

async fn release(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let held = list_objects(db_of(&ctx)?, &place, kinds::CONNECTION, Some(false), None).await?;
    let conn = held.iter().find(|c| Some(c.id.as_str()) == s(&input, "recordId") && s(&c.data, "status") == Some("disconnected"));
    let account = conn.and_then(|c| s(&c.data, "account")).unwrap_or("").to_owned();
    let provider = conn.and_then(|c| provider_named(&ctx, s(&c.data, "provider").unwrap_or(""))).filter(|p| p.offers(OutsideMethod::Release));
    let (Some(conn), Some(provider)) = (conn.filter(|c| !account.is_empty() && !used_elsewhere(&held, c)), provider) else { return Ok(kept(&ctx, json!({ "released": false }))) };
    if let Some(Err(error)) = provider.release(&account).await {
        let Some(handle) = handle_of(Some(&account)) else { return Err(Error::other(error.to_string())) };
        release_later(db_of(&ctx)?, &ReleaseLater { handle, name: s(&conn.data, "provider").map(str::to_owned), tries: None, now: ctx.now(), after_ms: None }).await?;
    }
    connection_event(&ctx, "calendars.connection.released", &conn.id, json!({ "connectionId": conn.id }));
    Ok(json!({ "released": true }))
}

async fn list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let user = acting_user(&ctx.tenant);
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let found = list_objects(db, &place, kinds::CONNECTION, Some(false), None).await?;
    let mut connections: Vec<Value> = found.iter().filter(|c| s(&c.data, "userId") == user.as_deref() && s(&c.data, "status") != Some("disconnected")).map(connection_out).collect();
    if let Some(user) = user.filter(|_| connections.iter().any(|c| s(c, "kind") == Some("video"))) {
        let without = without_link(db, &place, &user, ctx.now()).await?;
        for c in &mut connections {
            if let Some(missed) = s(c, "id").and_then(|id| without.get(id)) {
                c["withoutLink"] = json!(missed);
            }
        }
    }
    let signing = sign_in(&ctx.services.seams()).is_ok();
    let providers: Vec<Value> = madops_base::seams::calendar_providers::outside_providers_listed(&ctx.services.seams())
        .iter()
        .map(|(name, p)| {
            let mut out = Map::new();
            out.insert("name".into(), json!(name));
            out.insert("kind".into(), json!(kind_name(p.kind())));
            if p.includes_google_meet() == Some(true) {
                out.insert("includesGoogleMeet".into(), json!(true));
            }
            out.insert("approval".into(), json!(signing && p.offers(OutsideMethod::ApprovalUrl)));
            Value::Object(out)
        })
        .collect();
    Ok(json!({ "connections": connections, "providers": providers }))
}

async fn resolved_clashes(db: &Db, place: &Place, user_id: &str) -> Result<Vec<Obj>, Error> {
    let stored = list_objects(db, place, kinds::CLASH, Some(false), None).await?;
    Ok(stored.into_iter().filter(|c| s(&c.data, "userId") == Some(user_id) && s(&c.data, "status") == Some("resolved")).collect())
}

async fn clashes(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let status = s(&input, "status");
    let Some(user) = acting_user(&ctx.tenant) else { return Ok(json!({ "clashes": [] })) };
    let resolved = resolved_clashes(db, &place, &user).await?;
    let mut found: Vec<(String, Value)> = Vec::new();
    if status != Some("resolved") {
        found.extend(open_clashes(db, &place, &user, &resolved, ctx.now()).await?.into_iter().map(|c| (clash_id(&c), c)));
    }
    if status != Some("open") {
        let again: HashSet<String> = found.iter().map(|(id, _)| id.clone()).collect();
        found.extend(resolved.into_iter().filter(|c| !again.contains(&c.id)).map(|c| (c.id, c.data)));
    }
    let deleted: Vec<String> = found.iter().filter(|(_, c)| s(c, "kind") == Some("deleted")).filter_map(|(_, c)| s(c, "bookingId").map(str::to_owned)).collect();
    let names = booked_contacts(&ctx, db, &place, &load_bookings(db, &place, &deleted).await?).await?;
    let out: Vec<Value> = found
        .iter()
        .map(|(id, c)| {
            clash_out(id, c, s(c, "bookingId").and_then(|booking| names.get(booking)).map(contact_display_name).as_deref())
        })
        .collect();
    Ok(json!({ "clashes": out }))
}

fn occurrence_of(clash: &Value) -> Vec<(&'static str, Value)> {
    match clash.get("occurrenceDate").filter(|d| !d.is_null()) {
        Some(date) => vec![("occurrenceDate", date.clone()), ("scope", json!("this"))],
        None => Vec::new(),
    }
}

async fn moved_to(ctx: &Ctx, clash: &Value, input: &Value) -> Result<bool, Error> {
    if input.get("start").is_none() && input.get("local").is_none() {
        return Ok(false);
    }
    let mut ask = Map::new();
    ask.insert("id".into(), clash.get("bookingId").cloned().unwrap_or(Value::Null));
    if let Some(date) = clash.get("occurrenceDate").filter(|d| !d.is_null()) {
        ask.insert("occurrenceDate".into(), date.clone());
    }
    let read = ctx.tools().call("calendars.bookings.get", Value::Object(ask)).await?;
    if !read.ok() {
        return Ok(false);
    }
    let booking = read.data().cloned().unwrap_or(Value::Null);
    let zone = s(input, "timeZone").or_else(|| s(&booking, "timeZone")).unwrap_or("");
    Ok(Some(start_of(input, zone)?.at) == s(&booking, "start").and_then(date_parse))
}

async fn resolve(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let (id, fix) = (s(&input, "id").unwrap_or(""), s(&input, "fix").unwrap_or(""));
    let Some(user) = acting_user(&ctx.tenant) else { return Err(not_found().into()) };
    rows(db, "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))", &[text(&stringify(&json!(["calendar-clashes", place.sub_account_id, user])))]).await?;
    let resolved = resolved_clashes(db, &place, &user).await?;
    let open = open_clashes(db, &place, &user, &resolved, ctx.now()).await?.into_iter().find(|c| clash_id(c) == id);
    let Some(current) = open else {
        let Some(done) = resolved.iter().find(|c| c.id == id) else { return Err(not_found().into()) };
        if s(&done.data, "fix") == Some(fix) && (fix != "reschedule" || moved_to(&ctx, &done.data, &input).await?) {
            return Ok(kept(&ctx, clash_out(id, &done.data, None)));
        }
        return Err(invalid("id", "This clash is already resolved.").into());
    };
    if fix == "reschedule" && s(&current, "kind") == Some("deleted") {
        return Err(invalid("fix", "Its copy outside was deleted, so it names no time to move to: keep the appointment (keep-both), cancel it, or move it as any appointment is moved.").into());
    }
    let booking_id = current.get("bookingId").cloned().unwrap_or(Value::Null);
    if fix == "reschedule" {
        let local = input.get("local").cloned();
        if input.get("start").is_none() && local.is_none() {
            return Err(invalid("start", "Give the new start.").into());
        }
        let at = match (s(&input, "start"), &local, s(&input, "timeZone")) {
            (None, Some(_), Some(zone)) => Some(iso_ms(start_of(&input, zone)?.at)),
            (start, _, _) => start.map(str::to_owned),
        };
        let mut ask = Map::new();
        ask.insert("id".into(), booking_id.clone());
        for (key, value) in occurrence_of(&current) {
            ask.insert(key.into(), value);
        }
        match (at, local) {
            (Some(at), _) => {
                ask.insert("start".into(), json!(at));
            }
            (None, Some(local)) => {
                ask.insert("local".into(), local);
            }
            (None, None) => {}
        }
        let moved = ctx.tools().call("calendars.bookings.reschedule", Value::Object(ask)).await?;
        if let Err(error) = moved.into_result() {
            return Err(pass_on(error));
        }
    }
    if fix == "cancel" {
        let mut ask = Map::new();
        ask.insert("id".into(), booking_id);
        for (key, value) in occurrence_of(&current) {
            ask.insert(key.into(), value);
        }
        ask.insert("reason".into(), json!("It clashed with an outside event."));
        let cancelled = ctx.tools().call("calendars.bookings.cancel", Value::Object(ask)).await?;
        if let Err(error) = cancelled.into_result() {
            return Err(pass_on(error));
        }
    }
    let data = with(&current, vec![("status", json!("resolved")), ("fix", json!(fix))]);
    let before = find_object(db, &place, kinds::CLASH, id, Find { lock: true, trash: true }).await?;
    let saved = match &before {
        Some(before) => save_object_at(db, &place, before, &data, None).await?,
        None => insert_object(db, &place, kinds::CLASH, id, &data, None).await?,
    };
    log_object(&ctx, before.as_ref(), &saved);
    Ok(clash_out(id, &saved.data, None))
}

fn kinds_enum() -> z::Schema {
    z::enumeration(&["calendar", "video"])
}

pub fn approval_tool() -> Tool {
    Tool {
        input: z::object([("provider", z::string().min(1).max(100)), ("kind", kinds_enum())]),
        output: z::object([("provider", z::string()), ("url", z::url()), ("state", z::string()), ("callbackOrigin", z::string())]),
        handler: handler(approval),
        ..defs::calendars_connections_approval()
    }
}

pub fn connect_tool() -> Tool {
    Tool {
        input: z::object([
            ("provider", z::string().min(1).max(100)),
            ("kind", kinds_enum()),
            ("userId", id().optional()),
            ("code", not_a_guess(z::string().min(1).max(2000)).optional()),
            ("state", z::string().min(1).max(2000).optional()),
            ("googleMailboxId", id().optional()),
        ]),
        output: connection(),
        handler: handler(connect),
        ..defs::calendars_connections_connect()
    }
}

pub fn update_tool() -> Tool {
    Tool {
        input: z::object([
            ("id", id()),
            ("calendars", z::array(z::object([("id", z::string().min(1).max(500)), ("blocks", z::boolean()), ("receivesBookings", z::boolean())])).max(100)),
        ]),
        output: connection(),
        handler: handler(update),
        ..defs::calendars_connections_update()
    }
}

pub fn disconnect_tool() -> Tool {
    Tool { input: z::object([("id", id())]), output: connection(), handler: handler(disconnect), ..defs::calendars_connections_disconnect() }
}

pub fn release_tool() -> Tool {
    Tool { input: event_job_input(), output: z::object([("released", z::boolean())]), handler: handler(release), ..defs::calendars_connections_release() }
}

pub fn list_tool() -> Tool {
    Tool {
        input: z::object([]),
        output: z::object([
            ("connections", z::array(connection())),
            ("providers", z::array(z::object([("name", z::string()), ("kind", kinds_enum()), ("approval", z::boolean()), ("includesGoogleMeet", z::boolean().optional())]))),
        ]),
        handler: handler(list),
        ..defs::calendars_connections_list()
    }
}

pub fn clashes_tool() -> Tool {
    Tool {
        input: z::object([("status", z::enumeration(&["open", "resolved"]).optional())]),
        output: z::object([("clashes", z::array(clash()))]),
        handler: handler(clashes),
        ..defs::calendars_clashes_list()
    }
}

pub fn resolve_tool() -> Tool {
    Tool {
        input: z::object([
            ("id", id()),
            ("fix", z::enumeration(&["reschedule", "cancel", "keep-both"])),
            ("start", instant().optional()),
            ("local", local_when().optional()),
            ("timeZone", known_time_zone().optional().describe("The zone `local` is in (the person's own, as their screen shows it); the booking's own zone when absent. The booking keeps its zone either way.")),
        ]),
        output: clash(),
        handler: handler(resolve),
        ..defs::calendars_clashes_resolve()
    }
}

pub fn tools() -> Vec<Tool> {
    vec![approval_tool(), connect_tool(), update_tool(), disconnect_tool(), release_tool(), list_tool(), clashes_tool(), resolve_tool()]
}
