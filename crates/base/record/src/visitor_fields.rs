// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use indexmap::{IndexMap, IndexSet};
use madops_base_core::db::{Db, Param};
use madops_base_core::error::Error;
use madops_base_core::json::{canonical_json, same_value};
use madops_base_shared::js;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::merge_fields::{contact_merge_field, merge_key};
use crate::util::{Place, rows, text};

pub const HEARD_NAME: &str = "heardName";
const GIVEN_NAME: &str = "givenName";
pub const LINK_NAME: &str = "linkName:";

pub type NamedContact = (String, Option<String>, Option<String>);

fn name_print(place: &Place, key: &str, (id, first, last): &NamedContact) -> String {
    let part = |name: &Option<String>| js::trim(name.as_deref().unwrap_or("")).to_owned();
    fingerprint(place, id, key, &json!([part(first), part(last)]))
}

pub async fn heard_names(db: &Db, place: &Place, named: &[NamedContact]) -> Result<HashSet<String>, Error> {
    let ids: Vec<String> = named.iter().map(|(id, ..)| id.clone()).collect();
    let found = rows(
        db,
        "SELECT fingerprint FROM contact_visitor_field_values WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = ANY($3::uuid[]) AND field_key = ANY($4::text[])",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids), Param::array(&[HEARD_NAME.to_owned(), GIVEN_NAME.to_owned()])],
    )
    .await?;
    let marked: HashSet<String> = found.iter().map(|row| row.string("fingerprint")).collect();
    let is = |key: &str, contact: &NamedContact| marked.contains(&name_print(place, key, contact));
    Ok(named.iter().filter(|c| is(HEARD_NAME, c) && !is(GIVEN_NAME, c)).map(|(id, ..)| id.clone()).collect())
}

pub async fn remember_name(db: &Db, place: &Place, named: &NamedContact, heard: bool) -> Result<(), Error> {
    db.query(
        "INSERT INTO contact_visitor_field_values (sub_account_id, account_id, contact_id, field_key, fingerprint)
     SELECT $1, $2, $3, $4, $5 WHERE $6 OR EXISTS (SELECT 1 FROM contact_visitor_field_values
       WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND fingerprint = $7) ON CONFLICT DO NOTHING",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&named.0),
            text(if heard { HEARD_NAME } else { GIVEN_NAME }),
            text(name_print(place, if heard { HEARD_NAME } else { GIVEN_NAME }, named)),
            Param::from(heard),
            text(name_print(place, HEARD_NAME, named)),
        ],
    )
    .await?;
    Ok(())
}

pub async fn is_link_name(db: &Db, place: &Place, named: &NamedContact, link: &str) -> Result<bool, Error> {
    let found = rows(
        db,
        "SELECT 1 FROM contact_visitor_field_values WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND field_key = $4 AND fingerprint = $5",
        &[text(&place.sub_account_id), text(&place.account_id), text(&named.0), text(link), text(name_print(place, link, named))],
    )
    .await?;
    Ok(!found.is_empty())
}

pub async fn remember_link_name(db: &Db, place: &Place, named: &NamedContact, link: &str) -> Result<(), Error> {
    db.query(
        "INSERT INTO contact_visitor_field_values (sub_account_id, account_id, contact_id, field_key, fingerprint) VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING",
        &[text(&place.sub_account_id), text(&place.account_id), text(&named.0), text(link), text(name_print(place, link, named))],
    )
    .await?;
    Ok(())
}

fn field_values(contact: &Value) -> IndexMap<String, Value> {
    let mut values: IndexMap<String, Value> = IndexMap::new();
    let Some(map) = contact.as_object() else { return values };
    for (key, value) in map {
        if key != "fields" {
            values.insert(key.clone(), value.clone());
        }
    }
    if let Some(Value::Object(fields)) = map.get("fields") {
        for (key, value) in fields {
            values.insert(format!("fields.{key}"), value.clone());
        }
    }
    values
}

fn fingerprint(place: &Place, id: &str, key: &str, value: &Value) -> String {
    Sha256::digest(canonical_json(&json!([place.sub_account_id, id, key, value])).as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn blank(value: Option<&Value>) -> bool {
    matches!(value, None | Some(Value::Null)) || value.and_then(Value::as_str) == Some("")
}

pub async fn remember_visitor_fields(db: &Db, place: &Place, data: &Value, keys: &[String]) -> Result<(), Error> {
    if keys.is_empty() || !data.is_object() {
        return Ok(());
    }
    let Some(id) = data.get("id").and_then(Value::as_str) else { return Ok(()) };
    let values = field_values(data);
    let marked: Vec<String> = keys.iter().cloned().collect::<IndexSet<String>>().into_iter().filter(|key| values.contains_key(key) && !blank(values.get(key))).collect();
    if marked.is_empty() {
        return Ok(());
    }
    let prints: Vec<String> = marked.iter().map(|key| fingerprint(place, id, key, &values[key])).collect();
    db.query(
        "INSERT INTO contact_visitor_field_values (sub_account_id, account_id, contact_id, field_key, fingerprint)
     SELECT $1, $2, $3, k, d FROM unnest($4::text[], $5::text[]) AS v(k,d) ON CONFLICT DO NOTHING",
        &[text(&place.sub_account_id), text(&place.account_id), text(id), Param::array(&marked), Param::array(&prints)],
    )
    .await?;
    Ok(())
}

pub async fn visitor_fields_of(db: &Db, place: &Place, contact: &Value) -> Result<IndexSet<String>, Error> {
    let Some(id) = contact.get("id").and_then(Value::as_str) else { return Ok(IndexSet::new()) };
    let values = field_values(contact);
    let mut matches: IndexMap<String, Vec<String>> = IndexMap::new();
    let mut look_for = |key: &str, value: Option<&Value>, names: &[String]| {
        if blank(value) {
            return;
        }
        let digest = fingerprint(place, id, key, value.unwrap_or(&Value::Null));
        matches.entry(digest).or_default().extend(names.iter().cloned());
    };
    for (key, value) in &values {
        look_for(key, Some(value), std::slice::from_ref(key));
    }
    for single in ["email", "phone"] {
        let plural = format!("{single}s");
        if let Some(Value::Array(list)) = values.get(&plural) {
            for item in list {
                if item.is_object() {
                    look_for(single, item.get("value"), std::slice::from_ref(&plural));
                }
            }
        }
    }
    let prints: Vec<String> = matches.keys().cloned().collect();
    let found = rows(
        db,
        "SELECT fingerprint FROM contact_visitor_field_values WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND fingerprint = ANY($4::text[])",
        &[text(&place.sub_account_id), text(&place.account_id), text(id), Param::array(&prints)],
    )
    .await?;
    Ok(found.iter().flat_map(|row| matches.get(&row.string("fingerprint")).cloned().unwrap_or_default()).collect())
}

pub fn visitor_merge_field(contact: &Value, marked: &IndexSet<String>, name: &str) -> bool {
    if marked.is_empty() || !(name.starts_with("contact.") || name.starts_with("record.")) {
        return false;
    }
    let part = &name[name.find('.').map_or(0, |at| at + 1)..];
    if name == "record.fields" {
        return marked.iter().any(|key| key.starts_with("fields."));
    }
    let empty = serde_json::Map::new();
    let fields = contact.get("fields").and_then(Value::as_object).unwrap_or(&empty);
    if name.starts_with("record.fields.") {
        let exact = &part["fields.".len()..];
        if fields.contains_key(exact) {
            return marked.contains(&format!("fields.{exact}"));
        }
    } else if name.starts_with("record.") && !contact.get(part).is_none_or(Value::is_null) {
        return marked.contains(part);
    }
    let standard = contact_merge_field(name);
    if standard.is_some_and(|s| s.name == "contact.name") {
        return marked.contains("firstName") || marked.contains("lastName");
    }
    let city_blank = !contact.get("city").and_then(Value::as_str).is_some_and(|c| !js::trim(c).is_empty());
    if standard.is_some_and(|s| s.name == "contact.city") && city_blank {
        return marked.contains("address");
    }
    if let Some(standard) = standard {
        return marked.contains(standard.key);
    }
    let key = merge_key(part.strip_prefix("fields.").unwrap_or(part));
    fields.keys().find(|field| merge_key(field) == key).is_some_and(|selected| marked.contains(&format!("fields.{selected}")))
}

pub async fn carry_visitor_fields(db: &Db, source_place: &Place, source: &Value, destination_place: &Place, destination: &Value) -> Result<(), Error> {
    let marked = visitor_fields_of(db, source_place, source).await?;
    if marked.is_empty() {
        return Ok(());
    }
    let from = field_values(source);
    let to = field_values(destination);
    let kept: Vec<String> = marked.into_iter().filter(|key| to.contains_key(key) && same_value(from.get(key).unwrap_or(&Value::Null), &to[key])).collect();
    remember_visitor_fields(db, destination_place, destination, &kept).await
}
