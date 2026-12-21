// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, Ctx, OutsideAgain, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, db_of, place_of, record_tool};
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z::{self, value_string};
use serde_json::{Value, json};

use crate::marketing::ads::ads::ad_here;
use crate::marketing::ads::common::{AD, AD_ACCOUNT, AdNets, ad_networks_of, connection, refused_by};
use crate::marketing::ads::levels::{AD_CAMPAIGN, AD_SET, ad_campaign_here, ad_set_here};
use crate::marketing::ads::sync::{AdAsk, read_ad_account, sync_ad_account};
use crate::marketing::common::CAMPAIGN;
use crate::objects::{ObjectKind, Row, change_row, field, id_of, load_row, obj, rows_of, text};
use crate::outside::{again, outside};

fn ref_of(row: &Row) -> Option<String> {
    field(row, "external_ref").as_str().map(str::to_owned)
}

struct Scope {
    account: Row,
    levels: Vec<(&'static ObjectKind, Row)>,
    ads: Vec<(Row, Row)>,
    ref_: Option<String>,
}

async fn ads_in(db: &Db, place: &Place, set_ids: &[String]) -> Result<Vec<(Row, Row)>, Error> {
    if set_ids.is_empty() {
        return Ok(Vec::new());
    }
    let ads = rows_of(
        &db.query(
            "SELECT * FROM ads WHERE sub_account_id = $1 AND account_id = $2 AND ad_set_id = ANY ($3::uuid[]) ORDER BY id FOR UPDATE",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(set_ids)],
        )
        .await?,
    );
    let ids: Vec<String> = ads.iter().map(id_of).collect();
    let calendar = rows_of(
        &db.query(
            "SELECT * FROM campaigns WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND type = 'ad' AND deleted_at IS NULL ORDER BY id FOR UPDATE",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(&ids)],
        )
        .await?,
    );
    Ok(ads.into_iter().filter_map(|ad| calendar.iter().find(|c| id_of(c) == id_of(&ad)).map(|c| (c.clone(), ad))).collect())
}

async fn scope_of(ctx: &Ctx, db: &Db, place: &Place, nets: &AdNets, level: &str, id: &str) -> Result<Scope, Error> {
    if level == "ad" {
        let here = ad_here(ctx, db, place, nets, id, true).await?;
        let ref_ = ref_of(&here.ad);
        return Ok(Scope { account: here.account, levels: Vec::new(), ads: vec![(here.campaign, here.ad)], ref_ });
    }
    if level == "ad-set" {
        let (row, _, account) = ad_set_here(ctx, db, place, nets, id, true).await?;
        let ads = ads_in(db, place, &[id_of(&row)]).await?;
        let ref_ = ref_of(&row);
        return Ok(Scope { account, levels: vec![(&AD_SET, row)], ads, ref_ });
    }
    let (row, account) = ad_campaign_here(ctx, db, place, nets, id, true).await?;
    let sets = rows_of(
        &db.query(
            "SELECT * FROM ad_sets WHERE sub_account_id = $1 AND account_id = $2 AND ad_campaign_id = $3 AND deleted_at IS NULL ORDER BY id FOR UPDATE",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id_of(&row))],
        )
        .await?,
    );
    let set_ids: Vec<String> = sets.iter().map(id_of).collect();
    let ads = ads_in(db, place, &set_ids).await?;
    let ref_ = ref_of(&row);
    let mut levels: Vec<(&'static ObjectKind, Row)> = vec![(&AD_CAMPAIGN, row)];
    levels.extend(sets.into_iter().map(|s| (&AD_SET as &'static ObjectKind, s)));
    Ok(Scope { account, levels, ads, ref_ })
}

async fn remove_level(ctx: &Ctx, nets: &AdNets, level: &'static str, id: &str) -> Result<(String, &'static str), Error> {
    let mut db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let first = scope_of(ctx, db, &place, nets, level, id).await?;
    let account = first.account.clone();
    let targets: Vec<(&'static str, String)> = match &first.ref_ {
        Some(r) => vec![(level, r.clone())],
        None => {
            let mut out: Vec<(&'static str, String)> = first.levels.iter().skip(1).filter(|(_, row)| ref_of(row).is_some()).map(|(_, row)| ("ad-set", value_string(field(row, "external_ref")))).collect();
            out.extend(first.ads.iter().filter(|(_, ad)| ref_of(ad).is_some()).map(|(_, ad)| ("ad", value_string(field(ad, "external_ref")))));
            out
        }
    };
    let there = !targets.is_empty();
    if there {
        let link = connection(Some(ctx), db, nets, &account, true).await?;
        let account_id = id_of(&account);
        let answer = outside(ctx, again(OutsideAgain::ChecksFirst), move || async move {
            for (level, external_ref) in &targets {
                let removed = link.network.call("remove", vec![json!(link.token), json!(link.ref_), json!(external_ref), json!(level)]).await.map_err(Error::from)?;
                if removed["ok"].as_bool() != Some(true) {
                    return Ok(json!({ "removed": removed, "read": null }));
                }
            }
            let read = read_ad_account(&AdAsk {
                account_id,
                network: link.network.clone(),
                token: link.token.clone(),
                ref_: link.ref_.clone(),
                click_ids: Vec::new(),
                forms_synced_at: None,
                subscribe_pages: false,
                since: None,
            })
            .await?;
            Ok(json!({ "removed": { "ok": true }, "read": read }))
        })
        .await?;
        db = db_of(ctx)?;
        if answer["removed"]["ok"].as_bool() != Some(true) {
            return Err(refused_by(ctx, &place, nets, &account, &answer["removed"], "id"));
        }
        let now = load_row(db, &place, &AD_ACCOUNT, &id_of(&account), true).await?;
        if let Some(now) = now
            && !answer["read"].is_null()
        {
            let clicks = answer["read"]["clicks"].as_object().cloned().unwrap_or_default();
            sync_ad_account(ctx, db, &place, nets, &now, &answer["read"]["ads"], &clicks, &account).await?;
        }
    }
    let network = value_string(field(&account, "network"));
    let label = nets.get(&network).map_or_else(|| network.clone(), |n| n.label());
    let ended = obj(vec![("delivery", json!("ended")), ("delivery_reason", json!(format!("Removed at {label}.")))]);
    let at = iso_ms(ctx.now());
    let trashed = obj(vec![("deleted_at", json!(at))]);
    let now = scope_of(ctx, db, &place, nets, level, id).await?;
    for (kind, row) in &now.levels {
        let at_network = there && (ref_of(row).is_some() || id_of(row) == id);
        if at_network && field(row, "delivery").as_str() == Some("ended") {
            continue;
        }
        change_row(ctx, db, &place, kind, row, if at_network { &ended } else { &trashed }, false).await?;
    }
    for (campaign, ad) in &now.ads {
        let at_network = there && ref_of(ad).is_some();
        let changed = if at_network {
            if field(ad, "delivery").as_str() == Some("ended") { false } else { change_row(ctx, db, &place, &AD, ad, &ended, false).await?.1 }
        } else {
            change_row(ctx, db, &place, &CAMPAIGN, campaign, &trashed, false).await?.1
        };
        let was = first.ads.iter().find(|(_, a)| id_of(a) == id_of(ad)).map(|(_, a)| field(a, "delivery").clone());
        if changed || (at_network && was.as_ref().and_then(Value::as_str) != Some("ended")) {
            ctx.activity.event(BusinessEventInput::new(
                "marketing.ad.removed",
                obj(vec![("campaignId", json!(id_of(ad))), ("adAccountId", json!(id_of(&account))), ("attentionResolved", json!(format!("ad-rejected:ad:{}", id_of(ad))))]),
            ));
        }
    }
    let named = if level == "ad" { first.ads.first().map(|(c, _)| c) } else { first.levels.first().map(|(_, r)| r) };
    Ok((named.map(|r| text(field(r, "name"))).unwrap_or_default(), if there { "network" } else { "here" }))
}

async fn remove_with(level: &'static str, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let nets = ad_networks_of(&ctx).await?;
    let id = value_string(&input["id"]);
    let (name, at) = remove_level(&ctx, &nets, level, &id).await?;
    let out = json!({ "id": id, "name": name, "removed": at });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

async fn ad_campaigns_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    remove_with("campaign", input, ctx).await
}

async fn ad_sets_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    remove_with("ad-set", input, ctx).await
}

async fn ads_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    remove_with("ad", input, ctx).await
}

pub fn remove_tools() -> Vec<Tool> {
    vec![
        // ad-campaigns.delete
        record_tool(Tool {
            name: "ad-campaigns.delete",
            title: "Delete an Ad campaign",
            description: "Deletes an Ad campaign with its Ad sets and ads. One at its network (made here or in the network's own ad manager) is removed there for good, with what it holds, and then shows as the network holds it: ended, with its figures for reporting. A draft never published goes to the trash with the drafts it holds. A refusal is the network's, and nothing changes here. Logged; it cannot be undone.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("removed", z::enumeration(&["network", "here"]).describe("Where it was removed: at its network (it shows as ended, with its figures), or here alone (a draft, now in the trash)."))]),
            tables: vec!["ad_campaigns", "ad_sets", "campaigns", "ads", "ad_days", "ad_accounts", "ad_click_contacts"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What is removed at its network cannot be put back there; duplicate it first to keep a draft copy."),
            permission: Permission { module: "marketing", action: RoleAction::Delete },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(ad_campaigns_delete),
            ..Tool::default()
        }),
        // ad-sets.delete
        record_tool(Tool {
            name: "ad-sets.delete",
            title: "Delete an Ad set",
            description: "Deletes an Ad set with its ads (its Ad campaign stays). One at its network (made here or in the network's own ad manager) is removed there for good, with what it holds, and then shows as the network holds it: ended, with its figures for reporting. A draft never published goes to the trash with the drafts it holds. A refusal is the network's, and nothing changes here. Logged; it cannot be undone.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("removed", z::enumeration(&["network", "here"]).describe("Where it was removed: at its network (it shows as ended, with its figures), or here alone (a draft, now in the trash)."))]),
            tables: vec!["ad_campaigns", "ad_sets", "campaigns", "ads", "ad_days", "ad_accounts", "ad_click_contacts"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What is removed at its network cannot be put back there; duplicate it first to keep a draft copy."),
            permission: Permission { module: "marketing", action: RoleAction::Delete },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(ad_sets_delete),
            ..Tool::default()
        }),
        // ads.delete
        record_tool(Tool {
            name: "ads.delete",
            title: "Delete an ad",
            description: "Deletes an ad (its Ad set and Ad campaign stay). One at its network (made here or in the network's own ad manager) is removed there for good, with what it holds, and then shows as the network holds it: ended, with its figures for reporting. A draft never published goes to the trash with the drafts it holds. A refusal is the network's, and nothing changes here. Logged; it cannot be undone.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("removed", z::enumeration(&["network", "here"]).describe("Where it was removed: at its network (it shows as ended, with its figures), or here alone (a draft, now in the trash)."))]),
            tables: vec!["ad_campaigns", "ad_sets", "campaigns", "ads", "ad_days", "ad_accounts", "ad_click_contacts"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What is removed at its network cannot be put back there; duplicate it first to keep a draft copy."),
            permission: Permission { module: "marketing", action: RoleAction::Delete },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(ads_delete),
            ..Tool::default()
        }),
    ]
}
