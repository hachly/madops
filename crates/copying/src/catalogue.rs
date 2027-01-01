// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::Arc;

use madops_base::json::JsonObject;
use madops_base::seams::copying::{Made, Placement, Ref, SetupCaller, SetupError, id_key, is_missing_tool, is_switched_off};
use madops_base::z::{string_to_number, value_string};
use serde_json::{Value, json};

use crate::{
    Kind::{self, *},
    along, calendar,
    shape::{Fields, reference},
};

struct OfferProducts(Result<Arc<HashSet<String>>, SetupError>);

async fn read_products_of_offers(c: &SetupCaller) -> Result<HashSet<String>, SetupError> {
    let got = match c.call_value("memberships.offers.list", json!({}), Some("offers")).await {
        Ok(got) => got,
        Err(SetupError::Failed(_)) => return Ok(HashSet::new()),
        Err(other) => return Err(other),
    };
    Ok(got.items("offers").iter().filter_map(|o| o.text("productId").map(str::to_owned)).collect())
}

pub async fn products_of_offers(c: &SetupCaller) -> Result<Arc<HashSet<String>>, SetupError> {
    let found = c.local(|| async { OfferProducts(read_products_of_offers(c).await.map(Arc::new)) }).await;
    found.0.clone()
}

pub fn paid(d: &JsonObject) -> bool {
    d.items("plans").iter().any(|p| match &p["amount"]["amountMicros"] {
        Value::Bool(b) => *b,
        n => string_to_number(&value_string(n)) > 0.0,
    })
}

async fn payment_ready(c: &SetupCaller) -> Result<bool, SetupError> {
    match c.call_value("payments.accounts.list", json!({}), Some("payment-accounts")).await {
        Ok(got) => Ok(got.items("accounts").iter().any(|a| a["status"] == "ready")),
        Err(SetupError::Failed(_)) => Ok(true),
        Err(other) => Err(other),
    }
}

pub async fn ready_account(c: &SetupCaller, chosen: Option<&str>) -> Result<Option<String>, SetupError> {
    let got = match c.call_value("payments.accounts.list", json!({}), Some("payment-accounts")).await {
        Err(error) if is_missing_tool(&error) || is_switched_off(&error) => return Ok(None),
        got => got?,
    };
    let ready = || got.items("accounts").iter().filter(|a| a["status"] == "ready");
    let found = ready().find(|a| a.text("id") == chosen).or_else(|| ready().find(|a| a["isDefault"] == true)).or_else(|| ready().next());
    Ok(found.and_then(|a| a.text("id")).map(str::to_owned))
}

pub async fn lacks(kind: Kind, c: &SetupCaller, name: &str, d: &JsonObject) -> Result<Vec<String>, SetupError> {
    let warning = match kind {
        Calendar => return calendar::lacks(c, d).await,
        Product => format!("No Payment account here is ready to take payments, so \"{name}\" sells nowhere until one is connected in Payments."),
        Offer if paid(d) => {
            format!("\"{name}\" has paid plans, but no Payment account here is ready to take them: connect one in Payments before it is published.")
        }
        _ => return Ok(vec![]),
    };
    Ok(if payment_ready(c).await? { vec![] } else { vec![warning] })
}

fn courses(d: &JsonObject) -> impl Iterator<Item = &str> {
    d.items("items").iter().filter(|item| item["kind"] == "course").filter_map(|item| item.text("id"))
}

pub fn offer_refs(d: &JsonObject, id: &str) -> Vec<Ref> {
    let mut refs: Vec<_> = courses(d).map(|id| reference("course", id)).collect();
    if let Some(upsell) = d.text("upsellOfferId").filter(|&upsell| upsell != id) {
        refs.push(reference("membership-offer", upsell));
    }
    refs
}

fn placed_offer(d: &JsonObject, at: &Placement) -> JsonObject {
    let mut out = d.clone();
    let items: Vec<_> = courses(d).filter_map(|id| at.ids.get(&id_key("course", id))).map(|id| json!({"kind": "course", "id": id})).collect();
    let upsell = d.text("upsellOfferId").and_then(|id| at.ids.get(&id_key("membership-offer", id)));
    out.insert("items".into(), Value::Array(items));
    out.insert("upsellOfferId".into(), json!(upsell));
    out
}

pub async fn copy(kind: Kind, c: &SetupCaller, id: Option<&str>, name: &str, d: &JsonObject, at: &Placement, more: &JsonObject, key: &str) -> Result<Made, SetupError> {
    let mut input = json!({"definition": if kind == Offer { placed_offer(d, at) } else { d.clone() }, "name": name});
    if let Some(id) = id {
        input["into"] = json!(id);
        if kind == Product {
            input["parts"] = json!(at.parts);
        }
    }
    let got = c.call_value(&kind.tool("copy"), input, Some(key)).await?;
    let mut warnings = lacks(kind, c, name, d).await?;
    for said in got.strings("warnings") {
        if !warnings.iter().any(|w| w == said) {
            warnings.push(said.to_owned());
        }
    }
    if id.is_none() && kind == Product {
        along::product(c, got.text("id").unwrap_or_default(), more, &mut warnings).await?;
    }
    let enabled = kind != Product || (got.get("paymentAccountId") != Some(&Value::Null) && got.items("prices").iter().any(|p| p["active"] == true));
    let parts = got["parts"].as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned()))).collect();
    Ok(Made { id: got.text("id").unwrap_or_default().into(), enabled, parts, warnings: (!warnings.is_empty()).then_some(warnings) })
}
