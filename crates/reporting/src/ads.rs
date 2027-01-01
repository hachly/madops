// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::record::{Place, rows, text};
use madops_base::shared::js;
use madops_base::shared::money::micros_of;
use serde_json::{Map, Value, json};

use crate::common::Reader;
use crate::engine::{FactRow, seen_opportunities};

#[derive(Clone, Debug)]
struct AdOf {
    ad_id: Option<String>,
    ad_set_id: Option<String>,
    ad_campaign_id: Option<String>,
    ad_account_id: Option<String>,
    network: Option<String>,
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

async fn campaigns_by_ref(db: &Db, place: &Place) -> Result<HashMap<String, AdOf>, Error> {
    let found = rows(
        db,
        "SELECT dims ->> 'adCampaignId' AS id, dims ->> 'adAccountId' AS ad_account, dims ->> 'network' AS network, dims ->> 'adCampaignRef' AS ref, false AS current
       FROM metric_facts WHERE sub_account_id = $1 AND account_id = $2 AND metric = 'ad-spend' AND NOT deleted AND dims ->> 'adCampaignId' IS NOT NULL
     UNION
     SELECT c.id, c.dims ->> 'adAccountId', a.dims ->> 'network', c.dims ->> 'adCampaignRef', true
       FROM metric_facts c JOIN metric_facts a ON a.sub_account_id = c.sub_account_id AND a.account_id = c.account_id
        AND a.metric = 'ad-account-catalogue' AND a.id = c.dims ->> 'adAccountId'
       WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.metric = 'ad-campaign-catalogue' AND NOT c.deleted
     ORDER BY current",
        &[text(&place.sub_account_id), text(&place.account_id)],
    )
    .await?;
    let level = |f: &madops_base::db::Row| AdOf { ad_id: None, ad_set_id: None, ad_campaign_id: f.str("id"), ad_account_id: f.str("ad_account"), network: f.str("network") };
    Ok(found.iter().filter_map(|f| Some((word(Some(&f.value("ref")))?, level(f)))).collect())
}

async fn ads_by_id(db: &Db, place: &Place, sales: impl Iterator<Item = &FactRow>) -> Result<HashMap<String, (AdOf, Option<String>)>, Error> {
    let ids: Vec<String> = sales.filter_map(|f| text_of(f.dims.get("campaignId"))).collect::<IndexSet<_>>().into_iter().collect();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let found = rows(
        db,
        "SELECT DISTINCT ON (dims ->> 'adId') dims FROM metric_facts
        WHERE sub_account_id = $1 AND account_id = $2 AND metric = 'ad-spend' AND NOT deleted AND dims ->> 'adId' = ANY ($3::text[])
        ORDER BY dims ->> 'adId', on_date DESC, id",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids)],
    )
    .await?;
    let ad = |d: &Value| AdOf {
        ad_id: text_of(d.get("adId")),
        ad_set_id: text_of(d.get("adSetId")),
        ad_campaign_id: text_of(d.get("adCampaignId")),
        ad_account_id: text_of(d.get("adAccountId")),
        network: text_of(d.get("network")),
    };
    Ok(found.iter().map(|r| r.value("dims")).filter_map(|d| Some((text_of(d.get("adId"))?, (ad(&d), text_of(d.get("adCampaignName")))))).collect())
}

pub async fn own_source(db: &Db, place: &Place, found: &mut [FactRow], names: bool) -> Result<(), Error> {
    let ads = if names { ads_by_id(db, place, found.iter().filter(|f| f.sub_account_id == place.sub_account_id)).await? } else { HashMap::new() };
    let silent = |f: &FactRow| f.sub_account_id == place.sub_account_id && ["source", "utmSource", "utmCampaign", "campaignId"].iter().all(|k| text_of(f.dims.get(*k)).is_none());
    let contacts: Vec<String> = found.iter().filter(|f| silent(f)).filter_map(|f| f.contact_id.clone()).collect::<IndexSet<_>>().into_iter().collect();
    if !contacts.is_empty() {
        let came = rows(
            db,
            "SELECT DISTINCT ON (contact_id) contact_id::text AS contact, dims FROM metric_facts
        WHERE sub_account_id = $1 AND account_id = $2 AND metric = 'form-submission' AND NOT deleted AND contact_id = ANY ($3::uuid[]) AND dims ->> 'made' = 'true'
        ORDER BY contact_id, at, id",
            &[text(&place.sub_account_id), text(&place.account_id), Param::array(&contacts)],
        )
        .await?;
        let came: HashMap<String, Value> = came.iter().map(|c| (c.string("contact"), c.value("dims"))).collect();
        for f in found.iter_mut().filter(|f| silent(f)) {
            let Some(from) = f.contact_id.as_ref().and_then(|c| came.get(c)) else { continue };
            for dim in ["utmSource", "utmCampaign"] {
                f.dims.insert(dim.into(), from.get(dim).cloned().unwrap_or(Value::Null));
            }
        }
    }
    for f in found.iter_mut().filter(|f| f.sub_account_id == place.sub_account_id) {
        if let Some(source) = text_of(f.dims.get("source")) {
            for dim in ["firstSource", "latestSource"] {
                f.dims.insert(dim.into(), json!(source));
            }
        }
        if text_of(f.dims.get("utmCampaign")).is_none()
            && let Some(name) = text_of(f.dims.get("campaignId")).and_then(|id| ads.get(&id)?.1.clone())
        {
            f.dims.insert("utmCampaign".into(), json!(name));
        }
    }
    Ok(())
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

pub struct Sales<'a> {
    pub reader: &'a Reader,
    pub payments: Option<Opportunities<'a>>,
    pub people: bool,
    pub days: (String, String),
}

const LEDGER: &str = "sale";
pub const BUYER: &str = "buyer";
pub const WON_ON: &str = "wonOn";

struct BesideWon {
    more: HashMap<String, i128>,
    back: HashMap<String, Vec<(Map<String, Value>, i128)>>,
    here: HashMap<String, Vec<Value>>,
}

async fn beside_won(reader: &Reader, place: &Place, contacts: &[String], days: &(String, String), opportunities_of: &Opportunities<'_>) -> Result<BesideWon, Error> {
    let db = &reader.db;
    let mut out = BesideWon { more: HashMap::new(), back: HashMap::new(), here: HashMap::new() };
    if contacts.is_empty() {
        return Ok(out);
    }
    let mut wins = rows(
        db,
        "SELECT id, contact_id::text AS contact, value::text AS value, currency, CASE WHEN on_date >= $4::date AND on_date < $5::date THEN on_date::text END AS here FROM metric_facts
        WHERE sub_account_id = $1 AND account_id = $2 AND metric = 'won' AND NOT deleted AND contact_id = ANY ($3::uuid[])",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(contacts), text(&days.0), text(&days.1)],
    )
    .await?;
    let seen = seen_opportunities(reader, place, wins.iter().map(|w| w.string("id")).collect()).await?;
    wins.retain(|w| seen.contains(&w.string("id")));
    if wins.is_empty() {
        return Ok(out);
    }
    let mut won: HashMap<String, Option<String>> = HashMap::new();
    let mut room: HashMap<(String, Option<String>), i128> = HashMap::new();
    for w in &wins {
        won.insert(w.string("id"), w.str("currency").filter(|_| micros_of(w.string("value").as_str()) > 0));
        *room.entry((w.string("contact"), w.str("currency"))).or_default() += micros_of(w.string("value").as_str());
        if let Some(day) = w.str("here") {
            out.here.entry(w.string("contact")).or_default().push(json!(day));
        }
    }
    let winners: Vec<String> = wins.iter().map(|w| w.string("contact")).collect::<IndexSet<_>>().into_iter().collect();
    let paid = rows(
        db,
        "SELECT id, contact_id::text AS contact, value::text AS value, currency, dims FROM metric_facts
        WHERE sub_account_id = $1 AND account_id = $2 AND metric = $4 AND NOT deleted AND contact_id = ANY ($3::uuid[]) ORDER BY at, id",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&winners), text(LEDGER)],
    )
    .await?;
    let unnamed: Vec<(String, String)> = paid.iter().filter(|p| p.value("dims").get("opportunityId").is_none()).map(|p| (p.string("id"), p.string("contact"))).collect();
    let answered = opportunities_of.of(&unnamed).await?;
    let mut inside = Vec::new();
    for p in &paid {
        let (id, key, micros) = (p.string("id"), (p.string("contact"), p.str("currency")), micros_of(p.string("value").as_str()));
        match text_of(p.value("dims").get("opportunityId")).or_else(|| answered.get(&id).cloned().flatten()).map(|o| won.get(&o)) {
            Some(None) => {}
            Some(Some(None)) => {
                out.more.insert(id, micros);
            }
            Some(Some(Some(currency))) if key.1.as_ref() != Some(currency) => {
                out.more.insert(id, 0);
            }
            _ => inside.push((id, key, micros, p.value("dims").as_object().cloned().unwrap_or_default())),
        }
    }
    let mut came: HashMap<(String, Option<String>), i128> = HashMap::new();
    let mut counted: HashMap<(String, Option<String>), Vec<(Map<String, Value>, i128)>> = HashMap::new();
    for (id, key, micros, dims) in inside {
        let room = room.get(&key).copied().unwrap_or(0);
        let counted = counted.entry(key.clone()).or_default();
        let so_far = came.entry(key).or_default();
        let before = (*so_far - room).max(0);
        *so_far += micros;
        let more = (*so_far - room).max(0) - before;
        if more > 0 {
            counted.push((dims, more));
        } else if more < 0 {
            let ad = text_of(dims.get("campaignId"));
            let same = |of: &Map<String, Value>| text_of(of.get("campaignId")) == ad && (ad.is_some() || of.get("utmCampaign") == dims.get("utmCampaign"));
            let mut left = -more;
            let mut back = Vec::new();
            while let Some(at) = counted.iter().rposition(|(of, _)| same(of)).or_else(|| counted.len().checked_sub(1)).filter(|_| left > 0) {
                let part = left.min(counted[at].1);
                left -= part;
                counted[at].1 -= part;
                back.push((counted[at].0.clone(), -part));
                if counted[at].1 == 0 {
                    counted.remove(at);
                }
            }
            out.back.insert(id.clone(), back);
        }
        out.more.insert(id, more);
    }
    Ok(out)
}

pub async fn attribute_sales(
    db: &Db,
    place: &Place,
    found: &mut Vec<FactRow>,
    mut here: Vec<usize>,
    sales: Sales<'_>,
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
                },
            );
        }
    }
    let campaigns = campaigns_by_ref(db, place).await?;
    if !campaigns.is_empty() {
        let came = rows(
            db,
            "SELECT DISTINCT ON (contact_id) contact_id::text AS contact, dims ->> 'utmCampaign' AS campaign FROM metric_facts
        WHERE sub_account_id = $1 AND account_id = $2 AND metric = 'form-submission' AND NOT deleted AND contact_id = ANY ($3::uuid[]) AND dims ->> 'made' = 'true'
        ORDER BY contact_id, at, id",
            &[text(&place.sub_account_id), text(&place.account_id), Param::array(&contacts)],
        )
        .await?;
        for c in came {
            if let Some(ad) = word(Some(&c.value("campaign"))).and_then(|named| campaigns.get(&named)) {
                links.entry(c.string("contact")).or_insert_with(|| ad.clone());
            }
        }
    }
    let opportunities_of = sales.payments.as_ref().unwrap_or(&Opportunities::None);
    let buyers: Vec<String> = links.keys().filter(|_| sales.payments.is_some()).cloned().collect();
    let beside = beside_won(sales.reader, place, &buyers, &sales.days, opportunities_of).await?;
    let mut worth: HashMap<usize, i128> = here.iter().filter_map(|&i| Some((i, *beside.more.get(&found[i].id)?))).collect();
    for i in here.clone() {
        for (n, (dims, part)) in beside.back.get(&found[i].id).into_iter().flatten().enumerate() {
            let at = if n == 0 { i } else { found.len() };
            if n > 0 {
                found.push(found[i].clone());
                here.push(at);
            }
            found[at].dims = dims.clone();
            worth.insert(at, *part);
        }
    }
    let ads = ads_by_id(db, place, here.iter().map(|&i| &found[i])).await?;
    let brought: Vec<(usize, AdOf)> = here
        .iter()
        .filter_map(|&i| {
            let f = &found[i];
            if let Some((ad, _)) = text_of(f.dims.get("campaignId")).and_then(|id| ads.get(&id)) {
                return Some((i, ad.clone()));
            }
            let own = word(f.dims.get("utmCampaign")).and_then(|named| campaigns.get(&named));
            let of_contact = f.contact_id.as_ref().and_then(|c| links.get(c)).filter(|c| own.is_none_or(|own| own.ad_campaign_id == c.ad_campaign_id));
            Some((i, of_contact.or(own)?.clone()))
        })
        .collect();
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
        won.extend(seen_opportunities(sales.reader, place, ids.iter().map(|w| w.string("id")).collect()).await?);
    }
    for (i, ad) in brought {
        let linked = found[i].contact_id.as_ref().is_some_and(|c| links.contains_key(c));
        if linked && !worth.contains_key(&i) && opportunity_of(&found[i]).is_some_and(|o| won.contains(&o)) {
            continue;
        }
        if let Some(more) = worth.get(&i) {
            if *more == 0 {
                continue;
            }
            found[i].value = more.to_string();
        }
        let buyer = found[i].contact_id.clone();
        if let Some(days) = buyer.as_ref().and_then(|b| beside.here.get(b)).filter(|_| sales.people) {
            found[i].dims.insert(WON_ON.into(), json!(days));
        }
        let buyer = buyer.unwrap_or_else(|| found[i].id.clone());
        let dims: &mut Map<String, Value> = &mut found[i].dims;
        let opt = |v: &Option<String>| v.clone().map_or(Value::Null, Value::String);
        dims.insert(BUYER.into(), Value::String(buyer));
        dims.insert("adId".into(), opt(&ad.ad_id));
        dims.insert("adSetId".into(), opt(&ad.ad_set_id));
        dims.insert("adCampaignId".into(), opt(&ad.ad_campaign_id));
        dims.insert("adAccountId".into(), opt(&ad.ad_account_id));
        dims.insert("network".into(), opt(&ad.network));
    }
    Ok(())
}
