// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::context::{Ctx, NestedCallOptions};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::indexmap::IndexSet;
use madops_base::record::{Place, Taken, db_of, find_records, invalid, kept, not_found, place_of, standard_link_label, take_again, take_records, unseen_ids};
use madops_base::shared::js::{slice, trim};
use serde_json::{Value, json};

use crate::prospects::{linked_contact, shown};
use crate::store::{self, KIND};

fn text(value: &Value, max: i64) -> Option<String> {
    value.as_str().map(trim).filter(|v| !v.is_empty()).map(|v| slice(v, 0, Some(max)))
}

async fn check_pipeline(ctx: &Ctx, opportunity: &Value) -> Result<(), Error> {
    let answer = ctx.tools().call("pipelines.get", json!({"id":opportunity["pipelineId"]})).await?;
    let pipeline = answer.into_result().map_err(|e| match e.code {
        ErrorCode::NotFound => invalid("opportunity.pipelineId", "There is no such pipeline here."),
        ErrorCode::InvalidInput => invalid("opportunity.pipelineId", e.message),
        _ => e,
    })?;
    if let Some(stage) = opportunity["stageId"].as_str() {
        let stage = stage.to_ascii_lowercase();
        if !pipeline["stages"].as_array().is_some_and(|stages| stages.iter().any(|s| s["id"] == stage)) {
            return Err(invalid("opportunity.stageId", "That stage is not one of the pipeline's.").into());
        }
    }
    Ok(())
}

pub async fn add_to_crm(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut ids: Vec<String> = serde_json::from_value(input["prospectIds"].clone())?;
    for id in &mut ids {
        id.make_ascii_lowercase();
    }
    ids.sort();
    ids.dedup();
    let opportunity = input.get("opportunity");
    if let Some(opportunity) = opportunity {
        check_pipeline(&ctx, opportunity).await?;
    }
    let found = find_records(db, &place, &ids, false).await?;
    let hidden = unseen_ids(&ctx, &place, &ids).await?;
    for id in &ids {
        if !found.get(id).is_some_and(|r| r.kind == KIND && r.deleted_at.is_none()) || hidden.contains(id) {
            return Err(not_found().into());
        }
    }
    let rows = store::read(db, &place, &ids).await?;
    if ids.len() > 1 {
        take_batch(&ctx, &place, &rows, opportunity.and_then(|o| o["pipelineId"].as_str())).await?;
    }
    let prospects: HashMap<_, _> = rows.iter().filter_map(|p| p["id"].as_str().map(|id| (id, p))).collect();
    let mut results = Vec::with_capacity(ids.len());
    let mut wrote = false;
    for id in ids {
        let prospect = prospects.get(id.as_str()).ok_or_else(not_found)?;
        let (result, upserted) = add_one(&ctx, &place, &id, prospect, opportunity).await?;
        wrote |= upserted;
        results.push(result);
    }
    let out = json!({"results":results});
    Ok(if wrote { out } else { kept(&ctx, out) })
}

async fn holders(ctx: &Ctx, tool: &str, input: Value) -> Result<Vec<String>, Error> {
    match ctx.tools().call(tool, input).await?.into_result() {
        Ok(data) => Ok(serde_json::from_value(data["ids"].clone())?),
        Err(e) if tool == "companies.contacts.holders" && e.code == ErrorCode::UnknownTool => Ok(vec![]),
        Err(e) => Err(e.into()),
    }
}

async fn opportunity_ids(ctx: &Ctx, pipeline: Option<&str>, contacts: &[String], hold: bool) -> Result<Vec<String>, Error> {
    let Some(pipeline) = pipeline else { return Ok(vec![]) };
    holders(
        ctx,
        "opportunities.upsert.holders",
        json!({"pipelineId":pipeline,"contactIds":contacts,"hold":hold}),
    )
    .await
}

async fn take_batch(ctx: &Ctx, place: &Place, prospects: &[Value], pipeline: Option<&str>) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let emails: Vec<_> = prospects.iter().filter_map(|p| text(&p["email"], 320)).collect();
    let phones: Vec<_> = prospects.iter().filter_map(|p| text(&p["phone"], 40)).collect();
    if emails.is_empty() && phones.is_empty() {
        return Ok(());
    }
    let contact_ids = || holders(ctx, "contacts.upsert.holders", json!({"emails":emails,"phones":phones}));
    let company_ids = |hold: bool| holders(ctx, "companies.contacts.holders", json!({"emails":emails,"hold":hold}));
    take_again(
        db,
        "The businesses or Contacts in this batch changed while they were being added. Add these prospects to the CRM again.",
        || async {
            let contacts = contact_ids().await?;
            let opportunities = opportunity_ids(ctx, pipeline, &contacts, false).await?;
            let companies = company_ids(false).await?;
            let mut taken: IndexSet<_> = companies.into_iter().collect();
            taken.extend(contacts.iter().cloned());
            taken.extend(opportunities);
            taken.extend(prospects.iter().filter_map(|p| p["id"].as_str().map(str::to_owned)));
            let ids: Vec<_> = taken.iter().cloned().collect();
            take_records(db, place, &ids, &ids).await?;
            let changed = |ids: Vec<String>| ids.iter().any(|id| !taken.contains(id));
            if changed(contact_ids().await?) || changed(company_ids(true).await?) || changed(opportunity_ids(ctx, pipeline, &contacts, true).await?) {
                return Ok(Taken::MovedSince);
            }
            Ok(Taken::Done(()))
        },
        None,
    )
    .await
}

async fn call(ctx: &Ctx, tool: &str, input: Value, key: String) -> Result<Result<Value, ToolError>, Error> {
    let options = NestedCallOptions {
        key: Some(key),
        ..Default::default()
    };
    Ok(ctx.tools().call_with(tool, input, options).await?.into_result())
}

async fn already(ctx: &Ctx, place: &Place, id: &str, contact: String) -> Result<Value, Error> {
    Ok(json!({"prospectId":id,"contactId":shown(ctx,place,contact).await?,"opportunityId":null,
        "outcome":"already","reason":"This prospect is in the CRM already."}))
}

async fn add_one(ctx: &Ctx, place: &Place, id: &str, prospect: &Value, opportunity: Option<&Value>) -> Result<(Value, bool), Error> {
    let db = db_of(ctx)?;
    if let Some(link) = linked_contact(db, place, id).await? {
        return Ok((already(ctx, place, id, link).await?, false));
    }
    let skipped = |contact: Option<&str>, reason: &str| {
        json!({
            "prospectId":id,"contactId":contact,"opportunityId":null,"outcome":"skipped","reason":reason
        })
    };
    let mut input = json!({});
    for (key, field, max) in [
        ("email", "email", 320),
        ("phone", "phone", 40),
        ("companyName", "name", 200),
        ("city", "city", 200),
    ] {
        if let Some(value) = text(&prospect[field], max) {
            input[key] = Value::String(value);
        }
    }
    if input["email"].is_null() && input["phone"].is_null() {
        return Ok((skipped(None, "This prospect has no email or phone to find or add its Contact by."), false));
    }
    input["source"] = json!("Prospecting");
    input["blanksOnly"] = json!(true);
    let made = match call(ctx, "contacts.upsert", input, format!("contact:{id}")).await? {
        Ok(data) => data,
        Err(e) if e.code == ErrorCode::InvalidInput => return Ok((skipped(None, &e.message), false)),
        Err(e) => return Err(e.into()),
    };
    let contact: String = serde_json::from_value(made["contact"]["id"].clone())?;
    let ids = [contact.clone(), id.to_owned()];
    take_records(db, place, &ids, &ids).await?;
    let current = find_records(db, place, &ids[1..], false).await?;
    if current.get(id).is_none_or(|r| r.deleted_at.is_some()) {
        return Ok((skipped(Some(&contact), "This prospect was moved to the trash meanwhile."), true));
    }
    if let Some(link) = linked_contact(db, place, id).await? {
        return Ok((already(ctx, place, id, link).await?, true));
    }

    let label = standard_link_label(ctx, db, place, "Prospect", "Contact", KIND, "contact").await?;
    let (from, to) = if label.from_kind == KIND {
        (id, contact.as_str())
    } else {
        (contact.as_str(), id)
    };
    call(
        ctx,
        "records.links.add",
        json!({"fromId":from,"toId":to,"labelId":label.id}),
        format!("link:{id}"),
    )
    .await??;
    let mut opportunity_id = Value::Null;
    if let Some(opportunity) = opportunity {
        let mut input = json!({"contactId":contact,"pipelineId":opportunity["pipelineId"]});
        if let Some(stage) = opportunity.get("stageId") {
            input["stageId"] = stage.clone();
        }
        input["nameIfNew"] = json!(slice(prospect["name"].as_str().unwrap_or_default(), 0, Some(300)));
        let result = call(ctx, "opportunities.upsert", input, format!("opportunity:{id}")).await??;
        opportunity_id = result["opportunity"]["id"].clone();
    }
    let created = made["result"] == "created";
    store::event(
        ctx,
        "prospects.added-to-crm",
        "contact",
        &contact,
        json!({
            "contactId":contact,"prospectId":id,"made":created,"opportunityId":opportunity_id,
            "category":prospect["category"],"city":prospect["city"],"source":prospect["source"]["kind"]
        }),
    );
    Ok((
        json!({"prospectId":id,"outcome":if created {"created"} else {"matched"},"contactId":contact,"opportunityId":opportunity_id,"reason":null}),
        true,
    ))
}
