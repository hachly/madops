// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use indexmap::IndexSet;
use madops_base_core::context::Ctx;
use madops_base_core::db::{Db, Param};
use madops_base_core::error::Error;
use madops_base_schema as z;
use madops_base_seams::declared::brands::brands;
use madops_base_shared::phone::{DEFAULT_PHONE_COUNTRY, display_phone};
use madops_base_shared::postal_address::address_text;
use madops_base_shared::regions::region_name_or_code;
use madops_base_shared::wall_clock::{Clock, clock_of, is_local_date, is_time_zone, offset_at};
use madops_base_shared::words::{language_of, long_day};
use madops_base_shared::{js, money};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::country::{business_name, phone_country, place_locale};
use crate::fields::{LoadFields, is_id_shaped, load_fields};
use crate::helpers::{encode_uri_component, js_date_parse};
use crate::merge::{BUSINESS_HOURS_FIELDS, CUSTOM_VALUE_FIELD, MergeSpot};
use crate::util::{Place, acting_user, db_of, one, place_of, rows, text};

type Parts = Map<String, Value>;

pub fn merge_key(name: &str) -> String {
    let chars: Vec<char> = js::trim(name).chars().collect();
    let mut split = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if (c.is_ascii_lowercase() || c.is_ascii_digit()) && chars.get(i + 1).is_some_and(char::is_ascii_uppercase) {
            split.push(c);
            split.push('_');
            split.push(chars[i + 1]);
            i += 2;
            continue;
        }
        split.push(c);
        i += 1;
    }
    let lowered = js::to_lower(&split);
    let mut out = String::new();
    let mut run = false;
    for c in lowered.chars() {
        if c == '-' || js::is_space(c) {
            if !run {
                out.push('_');
            }
            run = true;
        } else {
            out.push(c);
            run = false;
        }
    }
    out
}

fn own<'a>(c: &'a Parts, key: &str) -> Option<&'a Value> {
    c.get(key)
}

fn address(c: &Parts) -> Parts {
    match own(c, "address") {
        Some(Value::Object(a)) => a.clone(),
        _ => Parts::new(),
    }
}

fn words(parts: &[Option<&Value>]) -> String {
    parts.iter().filter_map(|p| p.and_then(Value::as_str)).filter(|p| !js::trim(p).is_empty()).collect::<Vec<_>>().join(" ")
}

fn lines(c: &Parts) -> Vec<String> {
    match address(c).get("lines") {
        Some(Value::Array(found)) => found.iter().filter_map(Value::as_str).filter(|l| !js::trim(l).is_empty()).map(str::to_owned).collect(),
        _ => Vec::new(),
    }
}

pub struct ContactMergeField {
    pub name: String,
    pub label: &'static str,
    pub key: &'static str,
    pub aliases: Vec<String>,
    pub read: fn(&Parts) -> Value,
}

impl ContactMergeField {
    pub fn type_(&self) -> &'static str {
        match self.name.as_str() {
            "contact.date_of_birth" => "date",
            "contact.country" => "country",
            "contact.phone" => "phone",
            _ => "text",
        }
    }
}

fn camel(snake: &str) -> String {
    let chars: Vec<char> = snake.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '_' && chars.get(i + 1).is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit()) {
            out.extend(chars[i + 1].to_uppercase());
            i += 2;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn standard(snake: &str, label: &'static str, key: &'static str, read: fn(&Parts) -> Value, also: &[&str]) -> ContactMergeField {
    let name = format!("contact.{snake}");
    let mut spellings: IndexSet<String> = IndexSet::new();
    spellings.insert(format!("contact.{}", camel(snake)));
    spellings.insert(format!("record.{}", camel(snake)));
    for a in also {
        spellings.insert(format!("contact.{a}"));
    }
    ContactMergeField { aliases: spellings.into_iter().filter(|s| *s != name).collect(), name, label, key, read }
}

fn or_null(value: Option<&Value>) -> Value {
    value.cloned().unwrap_or(Value::Null)
}

pub static CONTACT_MERGE_FIELDS: LazyLock<Vec<ContactMergeField>> = LazyLock::new(|| {
    vec![
        standard("first_name", "First name", "firstName", |c| or_null(own(c, "firstName")), &[]),
        standard("last_name", "Last name", "lastName", |c| or_null(own(c, "lastName")), &[]),
        standard("name", "Full name", "firstName", |c| Value::String(words(&[own(c, "firstName"), own(c, "lastName")])), &["full_name"]),
        standard("email", "Email", "email", |c| or_null(own(c, "email")), &[]),
        standard("phone", "Phone", "phone", |c| or_null(own(c, "phone")), &[]),
        standard("company_name", "Company name", "companyName", |c| or_null(own(c, "companyName")), &[]),
        standard("address1", "Street address", "address", |c| lines(c).into_iter().next().map_or(Value::Null, Value::String), &["street_address"]),
        standard(
            "city",
            "City",
            "city",
            |c| {
                let city = own(c, "city");
                match city {
                    Some(Value::String(s)) if !js::trim(s).is_empty() => Value::String(s.clone()),
                    _ => address(c).get("city").cloned().filter(|v| !v.is_null()).or_else(|| city.cloned().filter(|v| !v.is_null())).unwrap_or(Value::Null),
                }
            },
            &[],
        ),
        standard("state", "State or region", "address", |c| address(c).get("region").cloned().filter(|v| !v.is_null()).unwrap_or(Value::Null), &["region"]),
        standard("postal_code", "Postal code", "address", |c| address(c).get("postalCode").cloned().filter(|v| !v.is_null()).unwrap_or(Value::Null), &["postcode", "zip"]),
        standard("country", "Country", "address", |c| address(c).get("country").cloned().filter(|v| !v.is_null()).unwrap_or(Value::Null), &[]),
        standard(
            "full_address",
            "Full address",
            "address",
            |c| {
                let a = address(c);
                let wheres: Vec<String> =
                    [words(&[a.get("city")]), words(&[a.get("region"), a.get("postalCode")]), words(&[a.get("country")])].into_iter().filter(|p| !p.is_empty()).collect();
                let mut all = lines(c);
                all.extend(wheres);
                Value::String(all.join(", "))
            },
            &[],
        ),
        standard("date_of_birth", "Date of birth", "dateOfBirth", |c| or_null(own(c, "dateOfBirth")), &[]),
        standard("type", "Type", "type", |c| or_null(own(c, "type")), &[]),
        standard("source", "Source", "source", |c| or_null(own(c, "source")), &[]),
        standard("time_zone", "Time zone", "timeZone", |c| or_null(own(c, "timeZone")), &["timezone"]),
        standard("id", "Contact id", "id", |c| or_null(own(c, "id")), &[]),
    ]
});

static STANDARD: LazyLock<HashMap<String, usize>> = LazyLock::new(|| {
    let mut out = HashMap::new();
    for (i, f) in CONTACT_MERGE_FIELDS.iter().enumerate() {
        for spelling in std::iter::once(&f.name).chain(f.aliases.iter()) {
            let rest = spelling.find('.').map_or(spelling.as_str(), |at| &spelling[at + 1..]);
            out.entry(merge_key(rest)).or_insert(i);
        }
    }
    out
});

fn standard_of(key: &str) -> Option<&'static ContactMergeField> {
    STANDARD.get(key).map(|i| &CONTACT_MERGE_FIELDS[*i])
}

struct ContactPart {
    key: String,
    custom: bool,
}

fn contact_part(field: &str) -> Option<ContactPart> {
    let name = js::trim(field);
    let lower = js::to_lower(name);
    for prefix in ["contact.", "record."] {
        if !lower.starts_with(prefix) {
            continue;
        }
        let rest = js::slice(name, prefix.len() as i64, None);
        let custom = js::to_lower(&rest).starts_with("fields.");
        let key = merge_key(&if custom { js::slice(&rest, 7, None) } else { rest });
        return if key.is_empty() { None } else { Some(ContactPart { key, custom }) };
    }
    None
}

pub fn contact_merge_field(field: &str) -> Option<&'static ContactMergeField> {
    let part = contact_part(field)?;
    if part.custom { None } else { standard_of(&part.key) }
}

pub fn owner_part(field: &str) -> Option<&'static str> {
    let name = sender_merge_field(field)?;
    name.strip_prefix("owner.").or_else(|| name.strip_prefix("user."))
}

pub async fn put_owner(db: &Db, place: &Place, used: &[String], contact: &mut Value) -> Result<(), Error> {
    let Some(owner_id) = contact.get("ownerId").and_then(Value::as_str).filter(|_| used.iter().any(|field| owner_part(field).is_some())) else { return Ok(()) };
    let owner = one(
        db,
        "SELECT u.name, u.first_name, u.last_name, u.email,
                (SELECT p.data ->> 'phone' FROM platform_objects p WHERE p.account_id = u.account_id AND p.kind = 'user-profile' AND p.user_id = u.id AND p.deleted_at IS NULL LIMIT 1) AS phone
           FROM users u WHERE u.account_id = $1 AND u.id = $2",
        &[text(&place.account_id), text(owner_id)],
    )
    .await?;
    if let (Some(owner), Some(contact)) = (owner, contact.as_object_mut()) {
        contact.insert("owner".into(), owner.to_json());
    }
    Ok(())
}

pub fn contact_merge_value(contact: Option<&Value>, field: &str) -> Option<Value> {
    if let Some(part) = owner_part(field) {
        return contact?.get("owner")?.get(part).cloned();
    }
    let part = contact_part(field)?;
    let empty = Parts::new();
    let c = contact.and_then(Value::as_object).unwrap_or(&empty);
    if !part.custom {
        if let Some(known) = standard_of(&part.key) {
            return Some((known.read)(c));
        }
    }
    let Some(Value::Object(fields)) = own(c, "fields") else { return None };
    fields.iter().find(|(key, _)| merge_key(key) == part.key).map(|(_, v)| v.clone())
}

pub(crate) fn is_money(value: &Value) -> Option<(f64, &str)> {
    let m = value.as_object()?;
    let amount = m.get("amountMicros").filter(|v| v.is_number())?.as_f64()?;
    Some((amount, m.get("currency")?.as_str()?))
}

pub fn address_line(value: &Value) -> Option<String> {
    let only_parts = value.as_object()?.keys().all(|key| ["lines", "city", "region", "postalCode", "country"].contains(&key.as_str()));
    only_parts.then(|| address_text(value)).flatten()
}

pub fn merge_text(value: &Value, type_: Option<&str>) -> Option<String> {
    match value {
        Value::Null => return None,
        Value::Bool(b) => return Some(if *b { "Yes" } else { "No" }.to_owned()),
        _ => {}
    }
    if type_ == Some("checkbox") && (value.as_str() == Some("true") || value.as_f64() == Some(1.0)) {
        return Some("Yes".into());
    }
    if type_ == Some("checkbox") && (value.as_str() == Some("false") || (value.is_number() && value.as_f64() == Some(0.0))) {
        return Some("No".into());
    }
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()).map(js::number_string),
        Value::Array(items) => Some(items.iter().map(|v| merge_text(v, None).unwrap_or_default()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(", ")),
        other if other.get("priceId").is_some() => other.get("name")?.as_str().map(str::to_owned),
        other => is_money(other).map(|(amount, currency)| madops_base_shared::money::format(amount as i128, currency)).or_else(|| address_line(other)),
    }
}

#[derive(Clone, Debug, Default)]
pub struct MergeWords {
    country: Option<String>,
    currency: Option<String>,
    zone: Option<String>,
    language: Option<String>,
    types: HashMap<String, String>,
    names: HashMap<String, String>,
    pub clocks: HashMap<i64, (String, Option<String>)>,
}

pub static INSTANT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2}(\.\d+)?)?Z$").expect("a fixed pattern"));

impl MergeWords {
    pub async fn load(db: &Db, place: &Place, records: &[&Value]) -> Result<MergeWords, Error> {
        let here = [text(&place.sub_account_id), text(&place.account_id)];
        let settings = one(db, "SELECT country, currency, time_zone FROM client_settings WHERE sub_account_id = $1 AND account_id = $2", &here).await?;
        let setting = |name: &str| settings.as_ref().and_then(|r| r.str(name));
        let locale = place_locale(db, place).await?;
        let mut words = MergeWords {
            country: Some(setting("country").unwrap_or_else(|| DEFAULT_PHONE_COUNTRY.to_owned())),
            currency: setting("currency"),
            zone: setting("time_zone").filter(|zone| is_time_zone(zone)),
            language: locale.and_then(|l| l.split('-').next().map(str::to_owned)),
            ..MergeWords::default()
        };
        let mut ids: Vec<String> = Vec::new();
        for value in records.iter().filter_map(|r| r.get("fields").and_then(Value::as_object)).flat_map(|fields| fields.values()) {
            let items = value.as_array().map_or(std::slice::from_ref(value), Vec::as_slice);
            ids.extend(items.iter().filter_map(Value::as_str).filter(|id| is_id_shaped(id)).map(str::to_owned));
        }
        if !ids.is_empty() {
            let [sub, account] = here;
            let named = rows(
                db,
                "SELECT id, name FROM users WHERE account_id = $2 AND id = ANY ($3::uuid[])
         UNION ALL SELECT id, name FROM record_files WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])",
                &[sub, account, Param::array(&ids)],
            )
            .await?;
            words.names = named.iter().map(|r| (r.string("id"), r.string("name"))).collect();
        }
        Ok(words)
    }

    pub async fn for_contact(db: &Db, place: &Place, used: &[String], contact: Option<&mut Value>) -> Result<Option<MergeWords>, Error> {
        let Some(contact) = contact else { return Ok(None) };
        put_owner(db, place, used, contact).await?;
        let custom = |field: &String| contact_part(field).is_some() && contact_merge_field(field).is_none();
        let worded = |field: &String| contact_merge_field(field).is_some_and(|f| ["dateOfBirth", "address"].contains(&f.key)) || contact_phone_field(field);
        if !used.iter().any(|field| custom(field) || worded(field)) {
            return Ok(None);
        }
        let mut words = MergeWords::load(db, place, &[contact]).await?;
        if used.iter().any(custom) {
            words.types = load_fields(db, place, Some("contact"), LoadFields::default()).await?.into_iter().map(|d| (merge_key(&d.key), d.type_)).collect();
        }
        Ok(Some(words))
    }

    fn day(&self, year: i64, month: i64, day: i64) -> String {
        long_day(language_of(self.language.as_deref()), &format!("{year:04}-{month:02}-{day:02}"), self.country.as_deref())
    }

    fn moment(&self, at: i64) -> String {
        let business = self.zone.as_deref().unwrap_or("UTC");
        let own = self.clocks.get(&at).filter(|(zone, _)| offset_at(at, zone) != offset_at(at, business));
        let zone = own.map_or(business, |(zone, _)| zone);
        let name = own.and_then(|(_, name)| name.as_ref()).map_or_else(String::new, |name| format!(" {name}"));
        let p = js::parts(at + offset_at(at, zone));
        let time = match clock_of(self.country.as_deref()) {
            Some(Clock::H12) => format!("{}:{:02} {}", if p.hour % 12 == 0 { 12 } else { p.hour % 12 }, p.minute, if p.hour < 12 { "AM" } else { "PM" }),
            _ => format!("{:02}:{:02}", p.hour, p.minute),
        };
        format!("{}, {time}{name}", self.day(p.year, p.month, p.day))
    }

    pub fn currency(&self) -> &str {
        self.currency.as_deref().unwrap_or("USD")
    }

    pub fn say(&self, value: &Value, type_: Option<&str>) -> Option<String> {
        match (type_, value) {
            (Some("money"), Value::Number(n)) => Some(money::format((n.as_f64()? * 1e6).round() as i128, self.currency())),
            (Some("phone"), Value::String(phone)) => Some(display_phone(phone, self.country.as_deref())),
            (Some("country"), Value::String(code)) => Some(region_name_or_code(code).unwrap_or(code).to_owned()),
            (Some("users" | "file"), Value::String(id)) => self.names.get(id).cloned(),
            (Some("users"), Value::Array(ids)) => Some(ids.iter().filter_map(|id| self.names.get(id.as_str()?).cloned()).collect::<Vec<_>>().join(", ")).filter(|names| !names.is_empty()),
            (None | Some("date"), Value::String(day)) if is_local_date(day) => {
                let p = js::parts(js_date_parse(day)?);
                Some(self.day(p.year, p.month, p.day))
            }
            (None | Some("datetime"), Value::String(at)) if INSTANT.is_match(at) => js_date_parse(at).map(|at| self.moment(at)),
            _ => merge_text(value, type_),
        }
    }

    pub fn contact_text(&self, field: &str, value: &Value, spot: Option<&MergeSpot>) -> Option<String> {
        if contact_phone_field(field) {
            return merge_text(value, None).map(|phone| phone_at(&phone, spot, self.country.as_deref()));
        }
        if spot.is_some_and(MergeSpot::is_raw) {
            return merge_text(value, None);
        }
        let custom = contact_part(field).and_then(|part| self.types.get(&part.key)).map_or("text", String::as_str);
        self.say(value, Some(contact_merge_field(field).map_or(custom, |known| known.type_())))
    }
}

pub fn contact_merge_text(contact: Option<&Value>, field: &str, spot: Option<&MergeSpot>, words: Option<&MergeWords>) -> Option<Option<String>> {
    let value = contact_merge_value(contact, field)?;
    Some(words.map_or_else(|| merge_text(&value, None), |words| words.contact_text(field, &value, spot)))
}

pub fn contact_name_field(field: &str) -> bool {
    contact_merge_field(field).is_some_and(|f| f.key == "firstName" || f.key == "lastName")
}

pub fn contact_phone_field(field: &str) -> bool {
    contact_merge_field(field).is_some_and(|f| f.key == "phone") || owner_part(field) == Some("phone")
}

pub fn phone_at(phone: &str, spot: Option<&MergeSpot>, country: Option<&str>) -> String {
    if spot.is_some_and(|s| s.in_query) {
        return encode_uri_component(phone);
    }
    if spot.is_some_and(|s| s.in_link || s.as_data) {
        return phone.to_owned();
    }
    display_phone(phone, country)
}

pub struct SenderMergeField {
    pub name: &'static str,
    pub label: &'static str,
    pub aliases: &'static [&'static str],
}

pub const SENDER_MERGE_FIELDS: [SenderMergeField; 14] = [
    SenderMergeField { name: "owner.name", label: "Owner's name", aliases: &[] },
    SenderMergeField { name: "owner.first_name", label: "Owner's first name", aliases: &["owner.firstName"] },
    SenderMergeField { name: "owner.phone", label: "Owner's phone", aliases: &[] },
    SenderMergeField { name: "owner.email", label: "Owner's email", aliases: &[] },
    SenderMergeField { name: "user.name", label: "Your name", aliases: &[] },
    SenderMergeField { name: "user.first_name", label: "Your first name", aliases: &["user.firstName"] },
    SenderMergeField { name: "user.last_name", label: "Your last name", aliases: &["user.lastName"] },
    SenderMergeField { name: "user.email", label: "Your email", aliases: &[] },
    SenderMergeField { name: "business.name", label: "Business name", aliases: &["sub_account.name"] },
    SenderMergeField { name: "business.phone", label: "Business phone", aliases: &["sub_account.phone"] },
    SenderMergeField { name: "business.address", label: "Business address", aliases: &["sub_account.address"] },
    SenderMergeField { name: "business.city", label: "Business city", aliases: &["sub_account.city"] },
    SenderMergeField { name: "business.email", label: "Business email", aliases: &["sub_account.email"] },
    SenderMergeField { name: "business.booking_link", label: "Booking link", aliases: &["sub_account.booking_link"] },
];

fn sender_key(field: &str) -> String {
    let mut parts = js::trim(field).split('.');
    let namespace = parts.next().unwrap_or("");
    let rest: Vec<&str> = parts.collect();
    format!("{}.{}", merge_key(namespace), merge_key(&rest.join(".")))
}

static SENDER: LazyLock<HashMap<String, &'static str>> = LazyLock::new(|| {
    let mut out = HashMap::new();
    for f in &SENDER_MERGE_FIELDS {
        for spelling in std::iter::once(&f.name).chain(f.aliases.iter()) {
            out.insert(sender_key(spelling), f.name);
        }
    }
    out
});

pub fn sender_merge_field(field: &str) -> Option<&'static str> {
    SENDER.get(&sender_key(field)).copied()
}

const NUMBERS_READ: &str = "phone-numbers.list";

async fn business_phone(ctx: &Ctx) -> Result<Option<String>, Error> {
    if ctx.tenant.sub_account_id.is_none() {
        return Ok(None);
    }
    let Some(data) = ctx.tools().call(NUMBERS_READ, json!({})).await?.answered()? else { return Ok(None) };
    let numbers: Vec<Value> = data
        .get("numbers")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter(|n| n.get("status").and_then(Value::as_str) == Some("active") && n.get("number").is_some_and(Value::is_string)).cloned().collect())
        .unwrap_or_default();
    let chosen = numbers.iter().find(|n| n.get("default") == Some(&Value::Bool(true))).or_else(|| numbers.first());
    Ok(chosen.and_then(|n| n.get("number")).and_then(Value::as_str).map(str::to_owned))
}

async fn booking_link(ctx: &Ctx, db: &Db, place: &Place) -> Result<Option<String>, Error> {
    let calendar = one(
        db,
        "SELECT slug FROM calendar_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = 'calendar' AND deleted_at IS NULL AND slug IS NOT NULL
          AND data->'active' = 'true' AND data->'published' = 'true' ORDER BY created_at, id LIMIT 1",
        &[text(&place.sub_account_id), text(&place.account_id)],
    )
    .await?;
    let Some(slug) = calendar.and_then(|c| c.str("slug")) else { return Ok(None) };
    Ok(booking_host(ctx, place).await?.map(|host| format!("https://{host}/book/{slug}")))
}

pub async fn booking_host(ctx: &Ctx, place: &Place) -> Result<Option<String>, Error> {
    let Some(brands) = brands(&ctx.services.seams()) else { return Ok(None) };
    Ok(brands.app_host(&place.account_id, Some(&place.sub_account_id), false).await?.filter(|host| !host.is_empty()))
}

pub type MergeLookup = Box<dyn Fn(&str, Option<&MergeSpot>) -> Option<String> + Send + Sync>;

pub async fn sender_merge_values(ctx: &Ctx, db: &Db, place: &Place, used: Option<&[String]>) -> Result<MergeLookup, Error> {
    let named: Option<HashSet<&'static str>> = used.map(|used| used.iter().filter_map(|f| sender_merge_field(f)).collect());
    let wants = |name: &str| named.as_ref().is_none_or(|n| n.contains(name));
    let mut values: HashMap<&'static str, String> = HashMap::new();
    let mut linked: HashMap<&'static str, String> = HashMap::new();
    let user_id = acting_user(&ctx.tenant).filter(|_| !ctx.via.iter().any(|tool| tool.starts_with("workflows.test.")));
    if let Some(user_id) = user_id.filter(|_| ["user.name", "user.first_name", "user.last_name", "user.email"].iter().any(|n| wants(n))) {
        let user = one(db, "SELECT name, first_name, last_name, email FROM users WHERE account_id = $1 AND id = $2", &[text(&place.account_id), text(user_id)]).await?;
        if let Some(user) = user {
            values.insert("user.name", user.string("name"));
            values.insert("user.first_name", user.string("first_name"));
            values.insert("user.last_name", user.string("last_name"));
            values.insert("user.email", user.string("email"));
        }
    }
    if wants("business.name") {
        values.insert("business.name", business_name(db, place).await?);
    }
    let in_profile = |name: &str| named.as_ref().is_some_and(|n| n.contains(name));
    let profile = if ["business.phone", "business.address", "business.city", "business.email"].iter().any(|name| in_profile(name)) {
        one(db, "SELECT address, address->>'city' AS city, contact->>'phone' AS phone, contact->>'email' AS email FROM client_settings WHERE sub_account_id = $1 AND account_id = $2", &[text(&place.sub_account_id), text(&place.account_id)]).await?
    } else {
        None
    };
    if let Some(kept) = profile.as_ref().map(|p| p.value("address")) {
        let country = kept["country"].as_str().unwrap_or("");
        if let Some(address) = address_text(&kept).filter(|address| address != country) {
            values.insert("business.address", address.strip_suffix(&format!(", {country}")).unwrap_or(&address).to_owned());
            linked.insert("business.address", address);
        }
    }
    values.extend(["city", "email"].into_iter().zip(["business.city", "business.email"]).filter_map(|(column, name)| Some((name, profile.as_ref()?.str(column)?))));
    if in_profile("business.booking_link") {
        values.extend(booking_link(ctx, db, place).await?.map(|link| ("business.booking_link", link)));
    }
    if in_profile("business.phone") {
        if let Some(phone) = business_phone(ctx).await?.or_else(|| profile.as_ref().and_then(|p| p.str("phone"))) {
            let country = phone_country(db, place).await?;
            values.insert("business.phone", display_phone(&phone, Some(&country)));
            linked.insert("business.phone", phone);
        }
    }
    Ok(Box::new(move |field, spot| {
        let name = sender_merge_field(field)?;
        let link = if spot.is_some_and(|s| s.in_link || s.as_data) { linked.get(name).cloned() } else { None };
        if let Some(link) = &link {
            if spot.is_some_and(|s| s.in_query) {
                return Some(encode_uri_component(link));
            }
        }
        link.or_else(|| values.get(name).cloned())
    }))
}

fn is_hours(field: &str) -> bool {
    BUSINESS_HOURS_FIELDS.contains(&js::to_lower(js::trim(field)).as_str())
}

fn is_custom_value(field: &str) -> bool {
    js::to_lower(js::trim(field)).starts_with(CUSTOM_VALUE_FIELD)
}

pub fn custom_value_field(field: &str) -> bool {
    is_custom_value(field) || is_hours(field) || sender_merge_field(field).is_some()
}

pub async fn custom_values_for(ctx: &Ctx, used: &[String]) -> Result<MergeLookup, Error> {
    if !used.iter().any(|f| custom_value_field(f)) {
        return Ok(Box::new(|_, _| None));
    }
    let mut values: HashMap<String, String> = HashMap::new();
    let mut hours: Option<String> = None;
    if used.iter().any(|f| is_custom_value(f) || is_hours(f)) {
        if let Some(data) = ctx.tools().call("custom-values.list", json!({})).await?.answered()? {
            for v in data.get("customValues").and_then(Value::as_array).into_iter().flatten() {
                values.insert(js::to_lower(v.get("id").and_then(Value::as_str).unwrap_or("")), v.get("value").and_then(Value::as_str).unwrap_or("").to_owned());
            }
            hours = data.get("businessHours").and_then(Value::as_str).map(str::to_owned);
        }
    }
    let sender: MergeLookup = if used.iter().any(|f| sender_merge_field(f).is_some()) {
        let place = place_of(&ctx.tenant)?;
        sender_merge_values(ctx, db_of(ctx)?, &place, Some(used)).await?
    } else {
        Box::new(|_, _| None)
    };
    Ok(Box::new(move |field, spot| {
        let name = js::to_lower(js::trim(field));
        if is_hours(&name) {
            return hours.clone();
        }
        if let Some(id) = name.strip_prefix(CUSTOM_VALUE_FIELD) {
            return values.get(id).cloned();
        }
        sender(field, spot)
    }))
}

pub fn of_a_run(field: &str) -> bool {
    let name = js::trim(field);
    name.starts_with("trigger.") || name.starts_with("steps.")
}

pub fn canonical_merge_field(field: &str) -> String {
    if let Some(standard) = contact_merge_field(field) {
        return standard.name.clone();
    }
    if let Some(part) = contact_part(field) {
        return format!("contact.{}", part.key);
    }
    sender_merge_field(field).map_or_else(|| js::to_lower(js::trim(field)), str::to_owned)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MergeNames {
    pub custom_field_keys: HashSet<String>,
    pub custom_value_ids: HashSet<String>,
}

pub fn knows_merge_field(field: &str, names: &MergeNames, sender: Option<bool>) -> bool {
    let lower = js::to_lower(js::trim(field));
    if let Some(id) = lower.strip_prefix(CUSTOM_VALUE_FIELD) {
        return names.custom_value_ids.contains(id);
    }
    if BUSINESS_HOURS_FIELDS.contains(&lower.as_str()) {
        return true;
    }
    if sender != Some(false) && sender_merge_field(field).is_some() {
        return true;
    }
    let Some(part) = contact_part(field) else { return false };
    if !part.custom && STANDARD.contains_key(&part.key) {
        return true;
    }
    names.custom_field_keys.contains(&part.key)
}

async fn custom_fields_shown(ctx: &Ctx) -> Result<Vec<(String, String)>, Error> {
    let Ok(data) = ctx.tools().call("custom-fields.list", json!({ "kind": "contact" })).await?.into_result() else { return Ok(Vec::new()) };
    Ok(data
        .get("fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|f| {
            let key = f.get("key")?.as_str()?.to_owned();
            let name = f.get("name").and_then(Value::as_str).map_or_else(|| key.clone(), str::to_owned);
            Some((key, name))
        })
        .collect())
}

async fn custom_values_shown(ctx: &Ctx) -> Result<Vec<(String, String)>, Error> {
    if ctx.tenant.sub_account_id.is_none() {
        return Ok(Vec::new());
    }
    let Ok(data) = ctx.tools().call("custom-values.list", json!({})).await?.into_result() else { return Ok(Vec::new()) };
    Ok(data
        .get("customValues")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| {
            let id = v.get("id")?.as_str()?.to_owned();
            let name = v.get("name").and_then(Value::as_str).map_or_else(|| id.clone(), str::to_owned);
            Some((id, name))
        })
        .collect())
}

pub async fn merge_names_for(ctx: &Ctx, fields: Option<&[String]>) -> Result<MergeNames, Error> {
    let needs_fields = fields.is_none_or(|fields| fields.iter().any(|f| contact_part(f).is_some_and(|p| p.custom || !STANDARD.contains_key(&p.key))));
    let needs_values = fields.is_none_or(|fields| fields.iter().any(|f| is_custom_value(f)));
    Ok(MergeNames {
        custom_field_keys: if needs_fields { custom_fields_shown(ctx).await?.iter().map(|(k, _)| merge_key(k)).collect() } else { HashSet::new() },
        custom_value_ids: if needs_values { custom_values_shown(ctx).await?.iter().map(|(id, _)| js::to_lower(id)).collect() } else { HashSet::new() },
    })
}

pub async fn unknown_merge_fields(ctx: &Ctx, fields: &[String], sender: Option<bool>, also: Option<&(dyn Fn(&str) -> bool + Sync)>) -> Result<Vec<String>, Error> {
    let asked: Vec<String> = fields
        .iter()
        .map(|f| js::trim(f).to_owned())
        .filter(|f| !f.is_empty())
        .collect::<IndexSet<String>>()
        .into_iter()
        .filter(|f| !also.is_some_and(|also| also(f)))
        .collect();
    if asked.is_empty() {
        return Ok(Vec::new());
    }
    let names = merge_names_for(ctx, Some(&asked)).await?;
    Ok(asked.into_iter().filter(|f| !knows_merge_field(f, &names, sender)).collect())
}

pub fn offered_merge_field_schema() -> z::Schema {
    z::object([
        ("name", z::string()),
        ("label", z::string()),
        ("group", z::enumeration(&["contact", "custom-field", "custom-value", "sender"])),
        ("aliases", z::array(z::string())),
    ])
}

pub async fn offered_merge_fields(ctx: &Ctx, sender: Option<bool>) -> Result<Vec<Value>, Error> {
    let mut out: Vec<Value> = CONTACT_MERGE_FIELDS.iter().map(|f| json!({ "name": f.name, "label": f.label, "group": "contact", "aliases": f.aliases })).collect();
    for (key_raw, label) in custom_fields_shown(ctx).await? {
        let key = merge_key(&key_raw);
        if STANDARD.contains_key(&key) {
            continue;
        }
        let spellings: IndexSet<String> =
            [format!("contact.{key_raw}"), format!("contact.fields.{key_raw}"), format!("record.fields.{key_raw}")].into_iter().filter(|s| *s != format!("contact.{key}")).collect();
        out.push(json!({ "name": format!("contact.{key}"), "label": label, "group": "custom-field", "aliases": spellings.into_iter().collect::<Vec<_>>() }));
    }
    for (id, name) in custom_values_shown(ctx).await? {
        out.push(json!({ "name": format!("{CUSTOM_VALUE_FIELD}{id}"), "label": name, "group": "custom-value", "aliases": [] }));
    }
    out.push(json!({ "name": "business.hours", "label": "Business hours", "group": "custom-value", "aliases": ["hours"] }));
    if sender != Some(false) {
        for f in &SENDER_MERGE_FIELDS {
            out.push(json!({ "name": f.name, "label": f.label, "group": if f.name.starts_with("owner.") { "contact" } else { "sender" }, "aliases": f.aliases }));
        }
    }
    Ok(out)
}
