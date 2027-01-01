// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Arc;

use madops_base::context::{Ctx, NestedCallOptions, kept};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::event_jobs::event_job_input;
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, js_number};
use madops_base::kit::db::{NewPublicToken, add_public_token};
use madops_base::record::{reads_contacts,
    EXAMPLE_ID, Place, VisibleOptions, db_of, find_records, invalid, lock_key, not_found, one, opt_text, place_of, record_tool, tags_by_ids, text, unseen_ids, visible_record,
};
use madops_base::shared::js::{nfkd, to_lower};
use madops_base::shared::money::format_currency_en;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, TakesAway, Tool, UndoRule, WhenPaused};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::deps::{Deps, first_names, links_of, totals_of};
use super::programs::commission_terms;
use crate::schemas::{affiliate, affiliate_status, id};
use crate::store::{
    AFFILIATE_KIND, AffiliateFilter, AffiliateRow, AffiliateState, LINK_READY, MODULE, REF_TOKEN_KIND, Take, add_affiliate, affiliate_state_of, change_affiliate, list_affiliates, load_affiliate, load_program,
    new_token, str_of, take_referenced, unique, with_place, would_loop,
};

const SEND_MESSAGE: &str = "conversations.send";

fn coupon() -> Schema {
    z::string().trim().min(1).max(64).regex("^[A-Za-z0-9_-]+$", Some("A coupon code is letters, digits, dashes and underscores."))
}

fn email() -> Schema {
    z::string().trim().email().max(320)
}

async fn coupon_taken(db: &Db, place: &Place, code: &str, except: Option<&str>) -> Result<bool, Error> {
    lock_key(db, &["affiliates.coupon", &place.sub_account_id, &to_lower(code)]).await?;
    let row = one(
        db,
        "SELECT id FROM affiliates WHERE sub_account_id = $1 AND account_id = $2 AND lower(coupon) = lower($3) AND status <> 'removed' AND deleted_at IS NULL AND ($4::uuid IS NULL OR id <> $4) LIMIT 1",
        &with_place(place, vec![text(code), opt_text(except)]),
    )
    .await?;
    Ok(row.is_some())
}

fn coupon_stem(first_name: Option<&str>) -> String {
    let letters: String = nfkd(first_name.unwrap_or("")).chars().filter(char::is_ascii_alphabetic).map(|c| c.to_ascii_uppercase()).take(8).collect();
    if letters.is_empty() { "REF".into() } else { letters }
}

async fn free_coupon(db: &Db, place: &Place, first_name: Option<&str>) -> Result<String, Error> {
    let stem = coupon_stem(first_name);
    for _ in 0..20 {
        let code = format!("{stem}{}", rand::random_range(1000..10_000u32));
        if !coupon_taken(db, place, &code, None).await? {
            return Ok(code);
        }
    }
    loop {
        let tail: String = new_token().chars().filter(char::is_ascii_alphanumeric).take(8).collect::<String>().to_ascii_uppercase();
        let code = format!("{stem}{tail}");
        if !coupon_taken(db, place, &code, None).await? {
            return Ok(code);
        }
    }
}

async fn refuse_non_affiliate(db: &Db, place: &Place, id: &str) -> Result<(), Error> {
    if find_records(db, place, &[id.to_owned()], false).await?.get(id).map(|r| r.kind.as_str()) != Some(AFFILIATE_KIND) {
        return Err(invalid("parentAffiliateId", "No such affiliate.").into());
    }
    Ok(())
}

async fn check_parent(db: &Db, place: &Place, child_id: &str, program_id: &str, parent_id: &str) -> Result<(), Error> {
    lock_key(db, &["affiliates.chain", &place.sub_account_id, program_id]).await?;
    if parent_id == child_id {
        return Err(invalid("parentAffiliateId", "An affiliate cannot recruit themselves: the chain would loop.").into());
    }
    let parent = load_affiliate(db, place, parent_id, false).await?;
    let Some(parent) = parent.filter(|p| p.deleted_at.is_none()) else {
        return Err(invalid("parentAffiliateId", "No such affiliate.").into());
    };
    if parent.program_id != program_id {
        return Err(invalid("parentAffiliateId", "The recruiter must be an affiliate of the same program.").into());
    }
    if would_loop(db, place, child_id, parent_id).await? {
        return Err(invalid("parentAffiliateId", "That recruiter is below this affiliate already: the chain would loop.").into());
    }
    Ok(())
}

pub async fn affiliates_out(ctx: &Ctx, deps: &Deps, found: &[AffiliateRow]) -> Result<Vec<Value>, Error> {
    if found.is_empty() {
        return Ok(Vec::new());
    }
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contacts = unique(found.iter().map(|a| a.contact_id.clone()));
    let hidden = unseen_ids(ctx, &place, &contacts).await?;
    let shown: Vec<String> = contacts.into_iter().filter(|id| !hidden.contains(id)).collect();
    let names = first_names(db, &place, &shown).await?;
    let ids: Vec<String> = found.iter().map(|a| a.id.clone()).collect();
    let totals = totals_of(db, &place, &ids).await?;
    let records = find_records(db, &place, &ids, false).await?;
    let tag_ids = unique(records.values().flat_map(|r| r.tag_ids.iter().cloned()));
    let tags: HashMap<String, String> = tags_by_ids(db, &place, &tag_ids, false).await?.into_iter().filter(|t| t.deleted_at.is_none()).map(|t| (t.id, t.name)).collect();
    let reads = reads_contacts(ctx, &place).await?;
    let mut out = Vec::new();
    for a in found {
        let links = links_of(deps, &place, a).await;
        let t = totals.get(&a.id);
        let currency = t.map_or_else(|| "USD".to_owned(), |t| t.currency.clone());
        let record = records.get(&a.id);
        out.push(json!({
            "id": a.id,
            "programId": a.program_id,
            "contactId": a.contact_id,
            "firstName": names.get(&a.contact_id).cloned().flatten(),
            "status": a.status,
            "referralUrl": links.referral_url,
            "recruitUrl": links.recruit_url,
            "coupon": a.coupon,
            "parentAffiliateId": a.parent_affiliate_id,
            "payoutEmail": a.payout_email.as_ref().filter(|_| reads),
            "ownerId": record.and_then(|r| r.owner_id.clone()),
            "tags": record.map_or_else(Vec::new, |r| r.tag_ids.iter().filter_map(|tag| tags.get(tag).cloned()).collect::<Vec<String>>()),
            "sales": t.map_or(0, |t| t.sales),
            "owed": { "amountMicros": t.map_or(0, |t| t.owed_micros), "currency": currency },
            "paid": { "amountMicros": t.map_or(0, |t| t.paid_micros), "currency": currency },
            "createdAt": a.created_at,
        }));
    }
    Ok(out)
}

async fn affiliate_out(ctx: &Ctx, deps: &Deps, row: &AffiliateRow) -> Result<Value, Error> {
    affiliates_out(ctx, deps, std::slice::from_ref(row)).await?.into_iter().next().ok_or_else(|| Error::other(format!("affiliate {} has no answer", row.id)))
}

pub async fn live_affiliate(ctx: &Ctx, id: &str, lock: bool) -> Result<AffiliateRow, Error> {
    let place = place_of(&ctx.tenant)?;
    visible_record(ctx, &place, id, VisibleOptions::default()).await?;
    let row = load_affiliate(db_of(ctx)?, &place, id, lock).await?;
    match row {
        Some(row) if row.deleted_at.is_none() && !unseen_ids(ctx, &place, std::slice::from_ref(&row.contact_id)).await?.contains(&row.contact_id) => Ok(row),
        _ => Err(not_found().into()),
    }
}

async fn shown_affiliates(ctx: &Ctx, found: Vec<AffiliateRow>) -> Result<Vec<AffiliateRow>, Error> {
    let asked: Vec<String> = found.iter().flat_map(|a| [a.id.clone(), a.contact_id.clone()]).collect();
    let hidden = unseen_ids(ctx, &place_of(&ctx.tenant)?, &asked).await?;
    Ok(found.into_iter().filter(|a| !hidden.contains(&a.id) && !hidden.contains(&a.contact_id)).collect())
}

fn now_iso(ctx: &Ctx) -> String {
    iso_ms(ctx.now())
}

fn input_str<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

async fn create(input: Value, ctx: Ctx, deps: Arc<Deps>) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let program_id = input_str(&input, "programId").unwrap_or("");
    let contact_id = input_str(&input, "contactId").unwrap_or("").to_owned();
    let parent_id = input_str(&input, "parentAffiliateId").map(str::to_owned);
    let program = load_program(db, &place, program_id, true).await?;
    let Some(program) = program.filter(|p| p.deleted_at.is_none()) else { return Err(not_found().into()) };
    if let Some(parent) = &parent_id {
        refuse_non_affiliate(db, &place, parent).await?;
    }
    let parents: Vec<String> = parent_id.iter().cloned().collect();
    take_referenced(db, &place, Take { contacts: std::slice::from_ref(&contact_id), affiliates: &parents, changes: std::slice::from_ref(&contact_id) }).await?;
    if visible_record(&ctx, &place, &contact_id, VisibleOptions::default()).await?.kind != "contact" {
        return Err(not_found().into());
    }
    let already = list_affiliates(db, &place, AffiliateFilter { program_id: Some(&program.id), contact_id: Some(&contact_id), ids: None }).await?.into_iter().find(|a| a.status != "removed");
    if let Some(already) = already {
        let out = affiliate_out(&ctx, &deps, &already).await?;
        return Ok(kept(&ctx, out));
    }
    let given = input_str(&input, "coupon").map(str::to_owned);
    if let Some(code) = &given {
        if coupon_taken(db, &place, code, None).await? {
            return Err(invalid("coupon", format!("The coupon code {code} is taken.")).into());
        }
    }
    let id = new_id();
    if let Some(parent) = &parent_id {
        check_parent(db, &place, &id, &program.id, parent).await?;
    }
    let coupon = match given {
        Some(code) => code,
        None => {
            let names = first_names(db, &place, std::slice::from_ref(&contact_id)).await?;
            free_coupon(db, &place, names.get(&contact_id).cloned().flatten().as_deref()).await?
        }
    };
    let state = AffiliateState {
        program_id: program.id.clone(),
        contact_id: contact_id.clone(),
        coupon: Some(coupon),
        parent_affiliate_id: parent_id,
        status: "active".into(),
        payout_email: input_str(&input, "payoutEmail").map(str::to_owned),
    };
    let token = new_token();
    add_public_token(db, &NewPublicToken { kind: REF_TOKEN_KIND.into(), value: Some(token.clone()), expires_at: None, plain: true }).await?;
    let row = add_affiliate(&ctx, db, &place, &id, &state, &token, &now_iso(&ctx)).await?;
    affiliate_out(&ctx, &deps, &row).await
}

async fn update(input: Value, ctx: Ctx, deps: Arc<Deps>) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = input_str(&input, "id").unwrap_or("").to_owned();
    if let Some(parent) = input_str(&input, "parentAffiliateId") {
        refuse_non_affiliate(db, &place, parent).await?;
        let affiliates = [id.clone(), parent.to_owned()];
        take_referenced(db, &place, Take { affiliates: &affiliates, changes: std::slice::from_ref(&id), ..Take::default() }).await?;
    }
    let row = live_affiliate(&ctx, &id, true).await?;
    if row.status == "removed" {
        return Err(invalid("id", "This affiliate was removed; add them to the program again instead.").into());
    }
    let before = affiliate_state_of(&row);
    let mut next = before.clone();
    if let Some(status) = input_str(&input, "status") {
        next.status = status.to_owned();
    }
    if let Some(v) = input.get("coupon") {
        next.coupon = str_of(v);
    }
    if let Some(v) = input.get("parentAffiliateId") {
        next.parent_affiliate_id = str_of(v);
    }
    if let Some(v) = input.get("payoutEmail") {
        next.payout_email = str_of(v);
    }
    if let Some(code) = &next.coupon {
        if to_lower(code) != to_lower(before.coupon.as_deref().unwrap_or("")) && coupon_taken(db, &place, code, Some(&row.id)).await? {
            return Err(invalid("coupon", format!("The coupon code {code} is taken.")).into());
        }
    }
    if let Some(parent) = &next.parent_affiliate_id {
        if Some(parent) != before.parent_affiliate_id.as_ref() {
            check_parent(db, &place, &row.id, &row.program_id, parent).await?;
        }
    }
    if next == before {
        let out = affiliate_out(&ctx, &deps, &row).await?;
        return Ok(kept(&ctx, out));
    }
    change_affiliate(&ctx, db, &place, &row, &next, &now_iso(&ctx)).await?;
    let fresh = live_affiliate(&ctx, &row.id, false).await?;
    affiliate_out(&ctx, &deps, &fresh).await
}

async fn remove(input: Value, ctx: Ctx, deps: Arc<Deps>) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = live_affiliate(&ctx, input_str(&input, "id").unwrap_or(""), true).await?;
    if row.status == "removed" {
        let out = affiliate_out(&ctx, &deps, &row).await?;
        return Ok(kept(&ctx, out));
    }
    let next = AffiliateState { status: "removed".into(), ..affiliate_state_of(&row) };
    change_affiliate(&ctx, db, &place, &row, &next, &now_iso(&ctx)).await?;
    let fresh = live_affiliate(&ctx, &row.id, false).await?;
    affiliate_out(&ctx, &deps, &fresh).await
}

async fn get(input: Value, ctx: Ctx, deps: Arc<Deps>) -> Result<Value, Error> {
    let row = live_affiliate(&ctx, input_str(&input, "id").unwrap_or(""), false).await?;
    affiliate_out(&ctx, &deps, &row).await
}

async fn list(input: Value, ctx: Ctx, deps: Arc<Deps>) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let found = list_affiliates(db, &place, AffiliateFilter { program_id: input_str(&input, "programId"), contact_id: input_str(&input, "contactId"), ids: None }).await?;
    let found = shown_affiliates(&ctx, found).await?;
    let found: Vec<AffiliateRow> = match input_str(&input, "status") {
        None => found,
        Some(status) => found.into_iter().filter(|a| a.status == status).collect(),
    };
    Ok(json!({ "affiliates": affiliates_out(&ctx, &deps, &found).await? }))
}

fn earns(commission: &Value) -> String {
    let whole = |v: &Value| js_number(v.as_f64().unwrap_or(0.0));
    let rate = match commission["type"].as_str() {
        Some("percent") => format!("{}%", whole(&commission["percent"])),
        _ => {
            let amount = &commission["amount"];
            let currency = amount["currency"].as_str().unwrap_or("USD");
            let units = amount["amountMicros"].as_f64().unwrap_or(0.0) / 1e6;
            format_currency_en(units, currency).unwrap_or_else(|| format!("{units:.2} {currency}"))
        }
    };
    match (commission["type"].as_str(), commission["per"].as_str()) {
        (Some("percent"), _) => format!("{rate} of each sale it brings"),
        (_, Some("contact")) => format!("{rate} for each new customer it brings"),
        _ => format!("{rate} for each sale it brings"),
    }
}

async fn tell(input: Value, ctx: Ctx, deps: Arc<Deps>) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = |why: &str| Ok(kept(&ctx, json!({ "sent": false, "skipped": why })));
    let row = load_affiliate(db, &place, input_str(&input, "recordId").unwrap_or(""), false).await?;
    let Some(row) = row.filter(|a| a.deleted_at.is_none() && a.status == "active") else { return nothing("They are no affiliate now.") };
    let Some(program) = load_program(db, &place, &row.program_id, false).await?.filter(|p| p.deleted_at.is_none()) else { return nothing("The program is gone.") };
    let business = one(db, "SELECT name FROM sub_accounts WHERE account_id = $2 AND id = $1", &with_place(&place, vec![])).await?.map(|r| r.string("name")).unwrap_or_default();
    let link = links_of(&deps, &place, &row).await.referral_url;
    let sent = ctx
        .tools()
        .call_with(
            SEND_MESSAGE,
            json!({
                "contactId": row.contact_id,
                "channel": "email",
                "subject": format!("Your affiliate link from {business}"),
                "body": format!("You are now an affiliate of {business}. Share your link and earn {}:\n\n{link}", earns(&commission_terms(&program))),
                "purpose": "informational:affiliates",
                "system": {},
            }),
            NestedCallOptions { key: Some(format!("affiliate-link-{}", row.id)), ..NestedCallOptions::default() },
        )
        .await?;
    match sent.into_result() {
        Ok(_) => Ok(json!({ "sent": true, "skipped": null })),
        Err(error) => Ok(json!({ "sent": false, "skipped": error.message })),
    }
}

pub fn tools(deps: &Arc<Deps>) -> Vec<Tool> {
    let tell = record_tool(Tool {
        name: "affiliates.link.tell",
        title: "Email an affiliate their link",
        description: "The platform's own job: once a Contact is added to an affiliate program, emails them their referral link and what each sale earns them, once.",
        input: event_job_input(),
        output: z::object([("sent", z::boolean()), ("skipped", z::string().nullable())]),
        tables: vec!["messages"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A message sent cannot be taken back."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MODULE, action: RoleAction::View },
        on_events: vec![LINK_READY],
        when_paused: Some(WhenPaused::Hold),
        platform_calls: vec![SEND_MESSAGE],
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": LINK_READY, "recordKind": AFFILIATE_KIND, "recordId": EXAMPLE_ID })],
        handler: with_deps!(deps, tell),
        ..Tool::default()
    });
    let create = record_tool(Tool {
        name: "affiliates.create",
        title: "Add an affiliate",
        description: "Makes a Contact an affiliate in a program: an affiliate Record linked to the Contact, with a referral link, a recruiting link (for sub-affiliates) and a coupon code reserved to them (one is made when none is given; a payment that uses it credits them once Payments has a coupon with that code). They are emailed their referral link. parentAffiliateId names the affiliate who recruited them, in the same program. A Contact already in the program is answered as they are.",
        input: z::object([("programId", id()), ("contactId", id()), ("coupon", coupon().optional()), ("parentAffiliateId", id().optional()), ("payoutEmail", email().optional())]),
        output: affiliate(),
        tables: vec!["records", "record_state", "affiliates", "link_labels", "record_links"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "programId": EXAMPLE_ID, "contactId": EXAMPLE_ID }), json!({ "programId": EXAMPLE_ID, "contactId": EXAMPLE_ID, "coupon": "ADA10" })],
        handler: with_deps!(deps, create),
        ..Tool::default()
    });
    let update = record_tool(Tool {
        name: "affiliates.update",
        title: "Change an affiliate",
        description: "Pauses or resumes an affiliate (status), changes their coupon code (null takes it away), the affiliate who recruited them (parentAffiliateId; null for none; never one below them, which would loop) or their payout email. A paused affiliate earns nothing new; what they earned stays owed. Undo puts it back.",
        input: z::object([
            ("id", id()),
            ("status", z::enumeration(&["active", "paused"]).optional()),
            ("coupon", coupon().nullable().optional()),
            ("parentAffiliateId", id().nullable().optional()),
            ("payoutEmail", email().nullable().optional()),
        ]),
        output: affiliate(),
        tables: vec!["affiliates"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "id": EXAMPLE_ID, "status": "paused" }), json!({ "id": EXAMPLE_ID, "parentAffiliateId": EXAMPLE_ID })],
        handler: with_deps!(deps, update),
        ..Tool::default()
    });
    let remove = record_tool(Tool {
        name: "affiliates.remove",
        title: "Remove an affiliate",
        description: "Removes an affiliate from their program: their links and coupon credit nothing new, and the commissions they earned stay owed. Undo brings them back.",
        input: z::object([("id", id())]),
        output: affiliate(),
        tables: vec!["affiliates"],
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: with_deps!(deps, remove),
        ..Tool::default()
    });
    let get = record_tool(Tool {
        name: "affiliates.get",
        title: "Read an affiliate",
        description: "An affiliate: their program, links, coupon, recruiter, status, sales, and what they are owed and were paid.",
        input: z::object([("id", id())]),
        output: affiliate(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: with_deps!(deps, get),
        ..Tool::default()
    });
    let list = record_tool(Tool {
        name: "affiliates.list",
        title: "List affiliates",
        description: "The Sub-account's affiliates, newest first: in one program (programId), or one Contact's (contactId), as their record page shows them. status narrows it.",
        input: z::object([("programId", id().optional()), ("contactId", id().optional()), ("status", affiliate_status().optional())]),
        output: z::object([("affiliates", z::array(affiliate()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({}), json!({ "programId": EXAMPLE_ID })],
        handler: with_deps!(deps, list),
        ..Tool::default()
    });
    vec![create, update, remove, get, list, tell]
}
