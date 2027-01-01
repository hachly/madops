// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use madops_base::json::JsonObject;
use madops_base::seams::copying::{CUSTOM_VALUE_NAMES, Made, Placement, SetupCaller, SetupError, SetupKind, id_key, is_forbidden};
use madops_base::shared::address::{PostalAddress, address_lines};
use serde_json::{Value, json};

use crate::{
    Kind::Calendar,
    along::{self, ALONG},
    catalogue,
    fit::own_zone,
    shape::{Fields, error, fields, non_null, object, select},
};

const OPTIONS: &[&str] = &[
    "timeZone",
    "followsBusiness",
    "opensOnClosedDays",
    "preset",
    "durationMinutes",
    "durations",
    "slotIntervalMinutes",
    "seats",
    "resources",
    "hours",
    "bufferBeforeMinutes",
    "bufferAfterMinutes",
    "noticeMinutes",
    "windowDays",
    "payment",
    "rental",
    "locations",
    "selfServiceUntilHours",
    "fixedTimeZone",
    "form",
    "published",
    "description",
    "color",
    "outsideTitle",
    "allowGuests",
    "maxPerDay",
];

const KEPT: &[&str] = &["active", "notifyStaff", "reminderWindow", "hostUserBinding", CUSTOM_VALUE_NAMES, ALONG];

const MESSAGES: [&str; 4] = ["reminders", "confirmations", "cancellationMessages", "rescheduleMessages"];

const NO_PEOPLE: &str = "Choose who takes its bookings, then switch it on.";
const NO_ADDRESS: &str = "Give the address people meet at, then switch it on.";
const ADDRESS_BEHIND: &str = "Give the address people meet at.";
const NO_ACCOUNT: &str = "It takes payment, and no Payment account here is ready: connect one, then switch it on.";
const LEFT_ALONE: &str = "It takes payment, and no Payment account here is ready, so it was left as it was. Connect one, then load it again.";
const NOT_YOURS: &str = "It takes payment, and your Role can't set up Payments here: somebody who can should switch it on.";
const PRODUCT_NOT_YOURS: &str = "It sells a product, and your Role can't set up Payments here: somebody who can should choose the product, then switch it on.";
const KEPT_NOT_YOURS: &str = "It takes payment, and your Role can't set up Payments here, so it was left as it was. Somebody who can should load it again.";
const NO_ROOM: &str = "It books a room or vehicle that isn't here: choose one, then switch it on.";
const NO_PRODUCT: &str = "It sells a product, which stayed behind: choose one here, then switch it on.";
const PRODUCT_BEHIND: &str = "It sells a product, which stayed behind: choose one here.";
const KEPT_WITHOUT_PRODUCT: &str = "It sells a product, which stayed behind, so it was left as it was. Choose one for it here, then load it again.";
const OWN_TEMPLATE: &str = "Its WhatsApp messages use templates approved for the business it came from: write them again with this one's.";

const WORDS: &[&str] = &["minutesBefore", "channel", "confirm", "subject", "body"];

fn from_template(message: &Value) -> bool {
    message["templateId"].is_string() || message["template"] == true
}

fn words(list: &Value) -> Value {
    let said = |message: &Value| {
        let mut out = non_null(fields(message), WORDS);
        if from_template(message) {
            out.insert("template".into(), json!(true));
        }
        out
    };
    json!(list.as_array().into_iter().flatten().map(said).collect::<Vec<_>>())
}

fn at_address(place: &Value) -> bool {
    place["kind"] == "address"
}

fn ways(places: &[Value]) -> Vec<Value> {
    let mut out = vec![];
    for place in places {
        let way = json!(non_null(fields(place), &["kind", "provider"]));
        if !out.contains(&way) {
            out.push(way);
        }
    }
    out
}

async fn business_address(c: &SetupCaller) -> Result<Option<String>, SetupError> {
    let mut got = match c.call_value("clients.get", json!({"id": c.sub_account_id}), Some("business-address")).await {
        Err(SetupError::Failed(_)) => return Ok(None),
        got => got?,
    };
    let address = serde_json::from_value::<PostalAddress>(got["address"].take()).ok().filter(|address| !address.lines.is_empty());
    Ok(address.map(|address| address_lines(&address, |_| String::new()).join(", ")))
}

pub fn carried(d: &mut JsonObject) {
    let mut out = select(d, OPTIONS);
    out.extend(select(d, KEPT));
    out.retain(|key, _| d.contains_key(key));
    if d.field("locations").is_array() {
        out.insert("locations".into(), json!(ways(d.items("locations"))));
    }
    if let Some(people) = d.field("assignment").as_object() {
        out.insert("assignment".into(), Value::Object(select(people, &["mode", "bookerPicks"])));
    }
    if !d.field("assignment").items("userIds").is_empty() || !d.items("bookedUserIds").is_empty() {
        out.insert("hostUserBinding".into(), json!(true));
    }
    if let Some(payment) = d.field("payment").as_object() {
        let price = select(payment, &["price", "deposit", "holdSeconds", "refundFullHoursBefore", "chargeRestHoursBefore"]);
        out.insert("payment".into(), Value::Object(price));
    }
    if d.contains_key("product") {
        let product = d.field("product").as_object().map(|product| non_null(product, &["id", "name"]));
        out.insert("product".into(), json!(product));
    }
    for key in MESSAGES.into_iter().filter(|key| d.field(key).is_array()) {
        out.insert(key.into(), words(d.field(key)));
    }
    if let Some(after) = d.field("followUp").as_object() {
        out.insert("followUp".into(), json!({"minutesAfter": after.field("minutesAfter"), "messages": words(after.field("messages"))}));
    }
    *d = out;
}

pub fn untold(current: &JsonObject, wanted: &JsonObject) -> JsonObject {
    let mut out = select(current, &MESSAGES);
    out.extend(select(current, &["followUp"]));
    if Calendar.bindings_of(wanted).iter().any(|need| need.name == "user-to-book") {
        out.extend(select(current, &["assignment"]));
    }
    out
}

fn messages(list: &[Value]) -> Vec<JsonObject> {
    list.iter().filter(|message| !from_template(message)).map(|message| non_null(fields(message), WORDS)).collect()
}

fn lost_templates(d: &JsonObject) -> bool {
    MESSAGES.into_iter().flat_map(|key| d.items(key)).chain(d.field("followUp").items("messages")).any(from_template)
}

pub async fn lacks(c: &SetupCaller, d: &JsonObject) -> Result<Vec<String>, SetupError> {
    let mut out = vec![];
    if d.items("locations").iter().any(at_address) && business_address(c).await?.is_none() {
        out.push(NO_ADDRESS.to_owned());
    }
    if d.field("payment").is_object() {
        let account = catalogue::ready_account(c, None).await;
        if account.as_ref().is_err_and(is_forbidden) {
            out.push(not_yours(d).to_owned());
        } else if account?.is_none() {
            out.push(NO_ACCOUNT.to_owned());
        }
    }
    if lost_templates(d) {
        out.push(OWN_TEMPLATE.to_owned());
    }
    Ok(out)
}

fn not_yours(d: &JsonObject) -> &'static str {
    if d.field("product").text("id").is_some() && d.field("rental").is_null() { PRODUCT_NOT_YOURS } else { NOT_YOURS }
}

fn paid_into(now: &Value) -> Option<&str> {
    now["payment"].text("paymentAccountId")
}

fn without_payments(d: &JsonObject, now: &Value, input: &mut JsonObject, said: &mut Vec<String>) -> Result<(), SetupError> {
    if input.field("productId").is_string() {
        input.shift_remove("productId");
    }
    if !d.field("payment").is_object() {
        if now["product"].is_null() {
            said.push(PRODUCT_BEHIND.to_owned());
        }
        return Ok(());
    }
    if now["active"] == true || paid_into(now).is_some() {
        return Err(error(KEPT_NOT_YOURS.to_owned()));
    }
    input["payment"]["paymentAccountId"] = Value::Null;
    if let Some(active) = input.get_mut("active") {
        *active = json!(false);
    }
    said.retain(|line| line != NO_PRODUCT);
    said.push(not_yours(d).to_owned());
    Ok(())
}

pub async fn place(c: &SetupCaller, id: Option<&str>, name: &str, d: &JsonObject, at: &Placement, more: &JsonObject) -> Result<Made, SetupError> {
    let now = match id {
        Some(id) => c.call_value("calendars.get", json!({"id": id}), Some(&format!("now:{id}"))).await?,
        None => Value::Null,
    };
    let mut said = vec![];
    let mut input = object(json!({"name": name}));
    if d.field("timeZone").is_null() {
        input.insert("followsBusiness".into(), json!(true));
    }
    input.extend(select(d, OPTIONS));
    if let Some(hours) = input.get_mut("hours").and_then(Value::as_object_mut)
        && !hours.contains_key("timeZone")
    {
        hours.insert("timeZone".into(), json!(own_zone(c).await?.unwrap_or_else(|| "UTC".into())));
    }

    let user = at.bound.get("user-to-book");
    if let Some(user) = user {
        input.insert("assignment".into(), json!({"mode": "one", "userIds": [user]}));
    } else if id.is_none() && d.field("assignment").is_object() {
        let mut people = select(fields(d.field("assignment")), &["mode", "bookerPicks"]);
        people.insert("userIds".into(), json!([]));
        input.insert("assignment".into(), Value::Object(people));
    }
    if user.is_none() && now["assignment"].items("userIds").is_empty() && !Calendar.bindings_of(d).is_empty() {
        said.push(NO_PEOPLE.to_owned());
    }
    let on = now["active"] == true;
    let mut no_address = false;
    if d.field("locations").is_array() {
        let mut places = ways(d.items("locations"));
        if let Some(n) = places.iter().position(at_address) {
            let mut own: Vec<_> = now.items("locations").iter().filter(|place| at_address(place)).cloned().collect();
            if own.is_empty() {
                own.extend(business_address(c).await?.map(|address| json!({"kind": "address", "address": address})));
            }
            no_address = own.is_empty();
            places.splice(n..=n, own);
        }
        if on && (no_address || places.is_empty()) {
            input.shift_remove("locations");
        } else {
            input.insert("locations".into(), json!(places));
        }
    }
    if no_address && !on {
        said.push(NO_ADDRESS.to_owned());
    }
    let account = if d.field("payment").is_object() { catalogue::ready_account(c, now["payment"].text("paymentAccountId")).await } else { Ok(None) };
    let unseen = account.as_ref().is_err_and(is_forbidden);
    if unseen {
        without_payments(d, &now, &mut input, &mut said)?;
    } else if d.field("payment").is_object() {
        let account = account?;
        if account.is_none() {
            if on || paid_into(&now).is_some() {
                return Err(error(LEFT_ALONE.to_owned()));
            }
            said.push(NO_ACCOUNT.to_owned());
        }
        input["payment"]["paymentAccountId"] = json!(account);
    }
    let priced_by_it = d.field("payment").is_object() && d.field("rental").is_null() && now["product"].is_null();
    let mut behind = false;
    match d.field("product").text("id").map(|product| at.ids.get(&id_key("product", product))) {
        Some(_) if unseen => {}
        Some(None) if priced_by_it => {
            if on || now["payment"]["price"]["amountMicros"].as_f64().is_some_and(|price| price > 0.0) {
                return Err(error(KEPT_WITHOUT_PRODUCT.to_owned()));
            }
            said.push(NO_PRODUCT.to_owned());
        }
        Some(None) => behind = now["product"].is_null(),
        mine if d.contains_key("product") => drop(input.insert("productId".into(), json!(mine))),
        _ => {}
    }
    let mut parts = BTreeMap::new();
    if d.field("resources").is_object() {
        parts = along::rooms(c, name, d.field("resources"), at, more).await?;
        let ids: Vec<_> = d.field("resources").strings("resourceIds").filter_map(|id| parts.get(id)).collect();
        if ids.is_empty() {
            input.shift_remove("resources");
            said.push(NO_ROOM.to_owned());
        } else {
            input["resources"]["resourceIds"] = json!(ids);
        }
    }
    if id.is_none() || (user.is_some() && at.live != Some(false)) {
        input.insert("active".into(), json!(said.is_empty() && d.field("active") != false));
    }
    if no_address && on {
        said.push(ADDRESS_BEHIND.to_owned());
    }
    if behind {
        said.push(PRODUCT_BEHIND.to_owned());
    }
    if lost_templates(d) {
        said.push(OWN_TEMPLATE.to_owned());
    }

    let (tool, key) = match id {
        Some(id) => ("calendars.update", format!("update:{id}")),
        None => ("calendars.create", format!("create:{name}")),
    };
    if let Some(id) = id {
        input.insert("id".into(), json!(id));
    }
    let mut got = c.call_value(tool, Value::Object(input.clone()), Some(&key)).await;
    if (input.field("payment").is_object() || input.field("productId").is_string()) && got.as_ref().is_err_and(is_forbidden) {
        if without_payments(d, &now, &mut input, &mut said).is_ok() {
            got = c.call_value(tool, Value::Object(input), Some(&key)).await;
        }
    }
    let got = got?;
    let mine = got.text("id").unwrap_or_default();
    if d.field("reminders").is_array() {
        let input = json!({"calendarId": mine, "reminders": messages(d.items("reminders")), "window": d.field("reminderWindow")});
        c.call_value("calendars.reminders.set", input, Some(&format!("reminders:{mine}"))).await?;
    }
    if d.field("confirmations").is_array() {
        let or_usual = |key: &str| {
            let mine = messages(d.items(key));
            if d.field(key).is_array() && (d.items(key).is_empty() || !mine.is_empty()) { json!(mine) } else { Value::Null }
        };
        let after = messages(d.field("followUp").items("messages"));
        let confirmations = or_usual("confirmations");
        let input = json!({
            "calendarId": mine,
            "confirmations": if confirmations.is_null() { json!(messages(got.items("confirmations"))) } else { confirmations },
            "cancellations": or_usual("cancellationMessages"),
            "reschedules": or_usual("rescheduleMessages"),
            "followUp": if after.is_empty() { Value::Null } else { json!({"minutesAfter": d.field("followUp")["minutesAfter"], "messages": after}) },
            "notifyStaff": d.field("notifyStaff") != false,
        });
        c.call_value("calendars.notifications.update", input, Some(&format!("messages:{mine}"))).await?;
    }
    Ok(Made { id: mine.to_owned(), enabled: got["active"] == true, parts, warnings: (!said.is_empty()).then_some(said) })
}
