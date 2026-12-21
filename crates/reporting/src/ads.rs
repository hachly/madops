// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::record::{Place, rows, text};
use madops_base::shared::js;
use serde_json::{Map, Value, json};

use crate::common::Reader;
use crate::engine::FactRow;
use crate::touches::MADE_CAMPAIGNS_SQL;

pub const AD_BY: &str = "adBy";

#[derive(Clone, Debug)]
struct AdOf {
    ad_id: Option<String>,
    ad_set_id: Option<String>,
    ad_campaign_id: Option<String>,
    ad_account_id: Option<String>,
    network: Option<String>,
    by: &'static str,
}

fn text_of(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(s)) if !js::trim(s).is_empty() => Some(s.clone()),
        _ => None,
    }
}

fn word(v: Option<&Value>) -> Option<String> {
    text_of(v).map(|t| js::to_lower(js::trim(&t)))
}

struct Campaigns {
    level: HashMap<String, AdOf>,
    by_ref: HashMap<String, IndexSet<String>>,
    by_name: HashMap<String, IndexSet<String>>,
}

impl Campaigns {
    fn named(&self, value: Option<&Value>) -> Option<AdOf> {
        let key = word(value)?;
        let ids = self.by_ref.get(&key).or_else(|| self.by_name.get(&key))?;
        if ids.len() != 1 {
            return None;
        }
        self.level.get(ids.first()?).cloned()
    }
}

async fn campaigns_of(db: &Db, place: &Place) -> Result<Campaigns, Error> {
    let found = rows(
        db,
        "SELECT DISTINCT dims ->> 'adCampaignId' AS id, dims ->> 'adAccountId' AS ad_account, dims ->> 'network' AS network, dims ->> 'adCampaignName' AS name, dims ->> 'adCampaignRef' AS ref, false AS current
       FROM metric_facts WHERE sub_account_id = $1 AND account_id = $2 AND metric = 'ad-spend' AND NOT deleted AND dims ->> 'adCampaignId' IS NOT NULL
     UNION ALL
     SELECT c.id, c.dims ->> 'adAccountId', a.dims ->> 'network', c.dims ->> 'adCampaignName', c.dims ->> 'adCampaignRef', true
       FROM metric_facts c JOIN metric_facts a ON a.sub_account_id = c.sub_account_id AND a.account_id = c.account_id
        AND a.metric = 'ad-account-catalogue' AND a.id = c.dims ->> 'adAccountId'
       WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.metric = 'ad-campaign-catalogue' AND NOT c.deleted",
        &[text(&place.sub_account_id), text(&place.account_id)],
    )
    .await?;
    let mut out = Campaigns { level: HashMap::new(), by_ref: HashMap::new(), by_name: HashMap::new() };
    for f in &found {
        let id = f.string("id");
        if f.bool("current") == Some(true) || !out.level.contains_key(&id) {
            out.level.insert(
                id.clone(),
                AdOf { ad_id: None, ad_set_id: None, ad_campaign_id: Some(id.clone()), ad_account_id: f.str("ad_account"), network: f.str("network"), by: "utm" },
            );
        }
        if let Some(key) = word(Some(&f.value("ref"))) {
            out.by_ref.entry(key).or_default().insert(id.clone());
        }
        if let Some(key) = word(Some(&f.value("name"))) {
            out.by_name.entry(key).or_default().insert(id.clone());
        }
    }
    Ok(out)
}

const TRANSACTIONS: &str = "payments.transactions.list";
const PAGE: i64 = 200;

pub async fn opportunities_from_payments(reader: &Reader, place: &Place, payments: &[(String, String)]) -> Result<IndexMap<String, Option<String>>, Error> {
    let mut out: IndexMap<String, Option<String>> = IndexMap::new();
    let mut by_contact: IndexMap<String, IndexSet<String>> = IndexMap::new();
    for (id, contact_id) in payments {
        by_contact.entry(contact_id.clone()).or_default().insert(id.clone());
    }
    for (contact_id, wanted) in by_contact {
        let mut cursor: Option<String> = None;
        loop {
            let mut input = json!({ "contactId": contact_id, "kind": "payment", "limit": PAGE });
            if let (Some(c), Value::Object(o)) = (&cursor, &mut input) {
                o.insert("cursor".into(), json!(c));
            }
            let listed = reader.access.lookup(TRANSACTIONS, input, Some(place)).await?;
            let Some(page) = listed.data() else { break };
            for t in page.get("transactions").and_then(Value::as_array).into_iter().flatten() {
                if let Some(id) = t.get("id").and_then(Value::as_str) {
                    if wanted.contains(id) {
                        out.insert(id.to_owned(), text_of(t.get("opportunityId")));
                    }
                }
            }
            match page.get("cursor").and_then(Value::as_str) {
                Some(next) if !wanted.iter().all(|id| out.contains_key(id)) => cursor = Some(next.to_owned()),
                _ => break,
            }
        }
    }
    Ok(out)
}

pub enum Opportunities<'a> {
    None,
    Payments(&'a Reader, &'a Place),
}

impl Opportunities<'_> {
    async fn of(&self, payments: &[(String, String)]) -> Result<IndexMap<String, Option<String>>, Error> {
        let Self::Payments(reader, place) = self else { return Ok(IndexMap::new()) };
        let key = |id: &str| format!("{}:{id}", place.sub_account_id);
        let left: Vec<(String, String)> = {
            let kept = reader.asked_opportunities.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            payments.iter().filter(|(id, _)| !kept.contains_key(&key(id))).cloned().collect()
        };
        if !left.is_empty() {
            let answered = opportunities_from_payments(reader, place, &left).await?;
            let mut kept = reader.asked_opportunities.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            for (id, _) in &left {
                if let Some(found) = answered.get(id) {
                    kept.insert(key(id), found.clone());
                }
            }
        }
        let kept = reader.asked_opportunities.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut out = IndexMap::new();
        for (id, _) in payments {
            if let Some(found) = kept.get(&key(id)) {
                out.insert(id.clone(), found.clone());
            }
        }
        Ok(out)
    }

    fn present(&self) -> bool {
        matches!(self, Self::Payments(reader, _) if reader.access.looks_up())
    }
}

pub async fn attribute_sales(
    db: &Db,
    place: &Place,
    found: &mut [FactRow],
    here: &[usize],
    source_of: impl Fn(&FactRow) -> Option<Value>,
    created: &IndexMap<String, Value>,
    opportunities_of: Opportunities<'_>,
) -> Result<(), Error> {
    if here.is_empty() {
        return Ok(());
    }
    let contacts: Vec<String> = here.iter().filter_map(|&i| found[i].contact_id.as_ref()).collect::<IndexSet<_>>().into_iter().cloned().collect();
    let mut links: HashMap<String, AdOf> = HashMap::new();
    if !contacts.is_empty() {
        let linked = rows(
            db,
            "SELECT DISTINCT ON (contact_id) contact_id::text AS contact, dims FROM metric_facts
        WHERE sub_account_id = $1 AND account_id = $2 AND metric = 'ad-contact' AND NOT deleted AND contact_id = ANY ($3::uuid[])
        ORDER BY contact_id, at, id",
            &[text(&place.sub_account_id), text(&place.account_id), Param::array(&contacts)],
        )
        .await?;
        for l in linked {
            let d = l.value("dims");
            links.insert(
                l.string("contact"),
                AdOf {
                    ad_id: text_of(d.get("adId")),
                    ad_set_id: text_of(d.get("adSetId")),
                    ad_campaign_id: text_of(d.get("adCampaignId")),
                    ad_account_id: text_of(d.get("adAccountId")),
                    network: text_of(d.get("network")),
                    by: if d.get("via").and_then(Value::as_str) == Some("click") { "click" } else { "lead-form" },
                },
            );
        }
    }
    let named = campaigns_of(db, place).await?;
    let known: Vec<String> = contacts.iter().filter(|id| !links.contains_key(*id) && created.get(*id).is_some_and(|v| !v.is_null())).cloned().collect();
    let mut made: HashMap<String, String> = HashMap::new();
    if !known.is_empty() {
        let ats: Vec<String> = known.iter().map(|id| created.get(id).and_then(Value::as_str).unwrap_or_default().to_owned()).collect();
        let campaigns = rows(db, &MADE_CAMPAIGNS_SQL, &[text(&place.sub_account_id), text(&place.account_id), Param::array(&known), Param::array(&ats)]).await?;
        for m in campaigns {
            if let Some(c) = m.str("campaign") {
                made.insert(m.string("id"), c);
            }
        }
    }
    let mut brought: Vec<(usize, AdOf)> = Vec::new();
    for &i in here {
        let f = &found[i];
        let link = f.contact_id.as_ref().and_then(|c| links.get(c)).cloned();
        let by_source = if link.is_some() { None } else { named.named(source_of(f).as_ref()) };
        let campaign = if link.is_some() || by_source.is_some() { None } else { f.contact_id.as_ref().and_then(|c| made.get(c)).cloned() };
        let ad = match (link, by_source) {
            (Some(link), _) => Some(link),
            (None, Some(s)) => Some(AdOf { by: "source", ..s }),
            (None, None) => campaign.and_then(|c| named.named(Some(&Value::String(c)))),
        };
        if let Some(ad) = ad {
            brought.push((i, ad));
        }
    }
    let unnamed: Vec<(String, String)> =
        brought.iter().filter_map(|(i, _)| (!found[*i].dims.contains_key("opportunityId")).then(|| found[*i].contact_id.clone().map(|c| (found[*i].id.clone(), c))).flatten()).collect();
    let any_won = opportunities_of.present()
        && !unnamed.is_empty()
        && !rows(db, "SELECT 1 FROM metric_facts WHERE sub_account_id = $1 AND account_id = $2 AND metric = 'won' AND NOT deleted LIMIT 1", &[text(&place.sub_account_id), text(&place.account_id)])
            .await?
            .is_empty();
    let answered = if any_won { opportunities_of.of(&unnamed).await? } else { IndexMap::new() };
    let opportunity_of = |f: &FactRow| -> Option<String> { text_of(f.dims.get("opportunityId")).or_else(|| answered.get(&f.id).cloned().flatten()) };
    let paid: Vec<String> = brought.iter().filter_map(|(i, _)| opportunity_of(&found[*i])).collect::<IndexSet<_>>().into_iter().collect();
    let mut won: IndexSet<String> = IndexSet::new();
    if !paid.is_empty() {
        let ids = rows(
            db,
            "SELECT id FROM metric_facts WHERE sub_account_id = $1 AND account_id = $2 AND metric = 'won' AND NOT deleted AND id = ANY ($3::text[])",
            &[text(&place.sub_account_id), text(&place.account_id), Param::array(&paid)],
        )
        .await?;
        won.extend(ids.iter().map(|w| w.string("id")));
    }
    for (i, ad) in brought {
        if opportunity_of(&found[i]).is_some_and(|o| won.contains(&o)) {
            continue;
        }
        let dims: &mut Map<String, Value> = &mut found[i].dims;
        let opt = |v: &Option<String>| v.clone().map_or(Value::Null, Value::String);
        dims.insert("adId".into(), opt(&ad.ad_id));
        dims.insert("adSetId".into(), opt(&ad.ad_set_id));
        dims.insert("adCampaignId".into(), opt(&ad.ad_campaign_id));
        dims.insert("adAccountId".into(), opt(&ad.ad_account_id));
        dims.insert("network".into(), opt(&ad.network));
        dims.insert(AD_BY.into(), json!(ad.by));
    }
    Ok(())
}
