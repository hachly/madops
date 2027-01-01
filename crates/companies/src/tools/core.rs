// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::{Db, Param, database_now};
use madops_base::error::{Error, NeedsPerson};
use madops_base::json::iso_ms;
use madops_base::record::{
    EXAMPLE_ID, ID, Place, SaveOptions, SharedState, StateChange, VisibleOptions, apply_values, check_required, db_of, invalid, json_object, one, phone_country, place_of,
    record_lines, record_tool, refuse_joined, save_states, state_of, text,
};
use madops_base::tenant::{INTERNAL_AGENTS, acting_user_of};
use madops_base::tool::{ActionClass, BoxFuture, Permission, RoleAction, SensitiveKind, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::call::call_or_fail;
use crate::company::{Extras, NAME_MAX, add_company, fields_for, new_typed, refuse_domain_clash, replayed_company, save_company, visible_company};
use crate::schemas::{COMPANY, values};
use crate::store::{KIND, Source, defs_of, describe_typed, read_company, refuse_hidden, without_hidden};
use crate::values::{checked_address, checked_domain, checked_email, checked_phone, text_of};

const COMPANIES: &str = "companies";
const AGENT_DELETE_LIMIT: i64 = 100;

type Replay = Option<Arc<dyn Fn(Value, Ctx, Value) -> BoxFuture<Result<Value, Error>> + Send + Sync>>;

pub fn replay() -> Replay {
    Some(Arc::new(|saved, ctx, _input| Box::pin(replayed_company(ctx, saved))))
}

pub fn event(type_: &str, id: &str, data: Value) -> BusinessEventInput {
    let mut event = BusinessEventInput::new(type_, json_object(&data));
    event.record_kind = Some(KIND.to_owned());
    event.record_id = Some(id.to_owned());
    event
}

fn no_defs() -> impl Fn(String) -> BoxFuture<Result<Vec<madops_base::record::FieldDef>, Error>> + Send + Sync {
    defs_of(Vec::new())
}

async fn read_out(ctx: &Ctx, db: &Db, place: &Place, id: &str) -> Result<Value, Error> {
    read_company(db, place, Source::Ids(&[id.to_owned()]), &ctx.visibility).await
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    refuse_hidden(&input, &fields_for(&ctx, db, &place).await?.hidden, "")?;
    let country = phone_country(db, &place).await?;
    let typed = new_typed(&input, "", Some(&country))?;
    refuse_domain_clash(&ctx, &place, typed.domain.as_deref(), &[], "domain").await?;
    let extras = Extras {
        owner_id: input.get("ownerId").and_then(Value::as_str),
        tags: input.get("tags").and_then(Value::as_array).map(|t| t.iter().filter_map(Value::as_str).map(str::to_owned).collect()),
        fields: input.get("fields").and_then(Value::as_object).cloned(),
    };
    let id = add_company(&ctx, db, &place, &typed, extras, "").await?;
    read_out(&ctx, db, &place, &id).await
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = input.get("id").and_then(Value::as_str).unwrap_or("");
    let found = visible_company(&ctx, &place, id, VisibleOptions::default()).await?;
    read_company(db, &place, Source::Loaded(found), &ctx.visibility).await
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = input.get("id").and_then(Value::as_str).unwrap_or("");
    let current = visible_company(&ctx, &place, id, VisibleOptions { lock: true, trash: false }).await?;
    let record = current.record.clone();
    let row = current.row.clone();
    let hidden = fields_for(&ctx, db, &place).await?.hidden;
    refuse_hidden(&input, &hidden, "")?;
    if let Some(version) = input.get("version").and_then(Value::as_i64)
        && version != record.version
    {
        let shown = without_hidden(json_object(&row.typed.to_json()), &hidden);
        let name = shown.get("name").and_then(Value::as_str).unwrap_or("The Company").to_owned();
        return Err(invalid(
            "version",
            format!(
                "{name} was changed since version {version}: it is now version {}, with {}. Read it again and save your change on top.",
                record.version,
                describe_typed(&row.typed, &hidden)
            ),
        )
        .into());
    }
    let mut next = row.typed.clone();
    if let Some(name) = input.get("name").and_then(Value::as_str) {
        next.name = name.to_owned();
    }
    if let Some(domain) = input.get("domain") {
        next.domain = text_of(Some(domain)).map(|d| checked_domain(&d, "domain")).transpose()?;
    }
    if let Some(phone) = input.get("phone") {
        next.phone = match text_of(Some(phone)) {
            None => None,
            Some(phone) => Some(checked_phone(&phone, "phone", Some(&phone_country(db, &place).await?))?),
        };
    }
    if let Some(email) = input.get("email") {
        next.email = text_of(Some(email)).map(|e| checked_email(&e, "email")).transpose()?;
    }
    if let Some(city) = input.get("city") {
        next.city = text_of(Some(city));
    }
    if let Some(number) = input.get("taxNumber") {
        next.tax_number = text_of(Some(number));
    }
    if let Some(address) = input.get("address") {
        let given = address.as_object().cloned().unwrap_or_default();
        let checked = checked_address(&given, row.typed.address.as_ref(), "address")?;
        next.address = (!checked.is_null()).then_some(checked);
    }
    if next.domain != row.typed.domain {
        refuse_domain_clash(&ctx, &place, next.domain.as_deref(), std::slice::from_ref(&record.id), "domain").await?;
    }
    let defs = fields_for(&ctx, db, &place).await?.defs;
    let mut shared = state_of(&record.shared());
    if let Some(Value::Object(fields)) = input.get("fields") {
        shared.fields = apply_values(&defs, &record.fields, fields, &hidden, "fields")?;
        check_required(&defs, &shared.fields, "fields", Some(&record.fields))?;
    }
    let version = save_company(&ctx, db, &place, &current, &next, &shared, &defs).await?;
    if version.is_none() {
        return Ok(kept(&ctx, read_out(&ctx, db, &place, &record.id).await?));
    }
    ctx.activity.event(event("companies.updated", &record.id, json!({ "companyId": record.id })));
    read_out(&ctx, db, &place, &record.id).await
}

async fn set_trashed_with(db: &Db, place: &Place, id: &str, ids: &[String]) -> Result<(), Error> {
    db.query(
        "UPDATE companies SET trashed_with = $4::uuid[] WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(id), Param::array(ids)],
    )
    .await?;
    Ok(())
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = input.get("id").and_then(Value::as_str).unwrap_or("");
    let record = visible_company(&ctx, &place, id, VisibleOptions { lock: true, trash: true }).await?.record;
    if record.deleted_at.is_some() {
        return Ok(kept(&ctx, read_out(&ctx, db, &place, &record.id).await?));
    }
    let sponsor = acting_user_of(&ctx.tenant.principal);
    if ctx.not_by_a_person()
        && let Some(sponsor) = sponsor
        && !ctx.approved
    {
        let kinds: Vec<&str> = INTERNAL_AGENTS.iter().map(|k| k.as_str()).collect();
        let counted = one(
            db,
            "SELECT count(*) AS n FROM activity_log
           WHERE account_id = $1 AND action = 'companies.delete' AND on_behalf_of = $2 AND principal_kind = ANY ($3::text[])
             AND at > now() - interval '30 days' AND undo_of IS NULL",
            &[text(&place.account_id), text(sponsor), Param::array(&kinds)],
        )
        .await?;
        let done = counted.and_then(|r| r.i64("n")).unwrap_or(0);
        if done >= AGENT_DELETE_LIMIT {
            return Err(NeedsPerson {
                kind: SensitiveKind::BulkDelete,
                message: format!("Agents acting for this User deleted {done} Companies in the last 30 days, more than {AGENT_DELETE_LIMIT}, so a person must approve each further delete."),
                count: None,
                cost: None,
                later: false,
            }
            .into());
        }
    }
    let now = iso_ms(database_now(db).await?);
    let next = SharedState { deleted_at: Some(now), ..state_of(&record.shared()) };
    let lines = save_states(db, &place, &[StateChange { record: record.clone(), next }], &no_defs(), SaveOptions::default()).await?;
    record_lines(&ctx, &lines, None);
    let opened = call_or_fail(
        &ctx,
        "opportunities.list",
        json!({ "filter": { "field": "companyId", "op": "is", "value": record.id }, "limit": 500 }),
        &["unknown_tool"],
        None,
    )
    .await?;
    let mut trashed: Vec<String> = Vec::new();
    let opportunities = opened.as_ref().and_then(|o| o.get("opportunities")).and_then(Value::as_array).cloned().unwrap_or_default();
    for opportunity in opportunities {
        let Some(opportunity_id) = opportunity.get("id").and_then(Value::as_str) else { continue };
        call_or_fail(&ctx, "opportunities.delete", json!({ "id": opportunity_id }), &[], Some(opportunity_id)).await?;
        trashed.push(opportunity_id.to_owned());
    }
    set_trashed_with(db, &place, &record.id, &trashed).await?;
    ctx.activity.event(event("companies.deleted", &record.id, json!({ "companyId": record.id, "opportunityIds": trashed })));
    read_out(&ctx, db, &place, &record.id).await
}

async fn restore(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = input.get("id").and_then(Value::as_str).unwrap_or("");
    let found = visible_company(&ctx, &place, id, VisibleOptions { lock: true, trash: true }).await?;
    let (record, row) = (found.record, found.row);
    if record.deleted_at.is_none() {
        return Ok(kept(&ctx, read_out(&ctx, db, &place, &record.id).await?));
    }
    refuse_joined(&ctx, db, &place, &record.id, &row.typed.name).await?;
    refuse_domain_clash(&ctx, &place, row.typed.domain.as_deref(), std::slice::from_ref(&record.id), "id").await?;
    let next = SharedState { deleted_at: None, ..state_of(&record.shared()) };
    let lines = save_states(db, &place, &[StateChange { record: record.clone(), next }], &no_defs(), SaveOptions::default()).await?;
    record_lines(&ctx, &lines, None);
    for opportunity_id in &row.trashed_with {
        call_or_fail(&ctx, "opportunities.restore", json!({ "id": opportunity_id }), &["not_found", "invalid_input", "unknown_tool"], Some(opportunity_id)).await?;
    }
    set_trashed_with(db, &place, &record.id, &[]).await?;
    ctx.activity.event(event("companies.restored", &record.id, json!({ "companyId": record.id })));
    read_out(&ctx, db, &place, &record.id).await
}

pub fn core_tools() -> Vec<Tool> {
    let mut create_input = vec![("name", z::string().trim().min(1).max(NAME_MAX))];
    create_input.extend(values());
    create_input.push(("ownerId", ID.clone().optional()));
    create_input.push(("tags", z::array(z::string()).optional()));
    let mut update_input = vec![
        ("id", ID.clone()),
        ("version", z::number().int().optional().describe("The version you saw; a newer stored version refuses the save.")),
        ("name", z::string().trim().min(1).max(NAME_MAX).optional()),
    ];
    update_input.extend(values());
    for (key, schema) in [
        ("domain", z::string().max(2048).nullable().optional()),
        ("phone", z::string().max(40).nullable().optional()),
        ("email", z::string().max(320).nullable().optional()),
        ("city", z::string().max(200).nullable().optional()),
        ("taxNumber", z::string().max(60).nullable().optional()),
    ] {
        match update_input.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = schema,
            None => update_input.push((key, schema)),
        }
    }
    vec![
        record_tool(Tool {
            name: "companies.create",
            title: "Add a Company",
            description: "Adds a Company with a name and, optionally, a website domain, phone, email, city, address, tax number, owner, tags and custom fields. The domain is stored lower-cased without the scheme or a leading \"www.\"; no two Companies of a Sub-account share one.",
            input: z::object(create_input),
            output: COMPANY.clone(),
            answer_replay: replay(),
            tables: vec!["records", "companies", "record_state", "record_tags", "tags", "custom_field_index"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: COMPANIES, action: RoleAction::Create },
            examples: vec![json!({ "name": "Northwind", "city": "Paris" }), json!({ "name": "Fabrikam", "phone": "+12025550110", "city": "Lyon", "tags": ["partner"] })],
            handler: handler(create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "companies.get",
            title: "Read a Company",
            description: "A Company's fields, owner, followers, tags, custom field values and how many Contacts are linked to it. Fields the caller's Role hides are left out. A Company in the trash, or one the caller may not see, is not found.",
            input: z::object([("id", ID.clone())]),
            output: COMPANY.clone(),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: COMPANIES, action: RoleAction::View },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "companies.update",
            title: "Edit a Company",
            description: "Changes a Company's name, domain, phone, email, city, address, tax number and custom field values; null clears one. Give the version you saw to refuse the save when someone saved a newer one. The domain stays unique in the Sub-account.",
            input: z::object(update_input),
            output: COMPANY.clone(),
            answer_replay: replay(),
            tables: vec!["records", "companies", "record_state", "custom_field_index"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: COMPANIES, action: RoleAction::Edit },
            examples: vec![json!({ "id": EXAMPLE_ID, "city": "Paris" }), json!({ "id": EXAMPLE_ID, "phone": "+12025550111" })],
            handler: handler(update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "companies.delete",
            title: "Delete a Company",
            description: "Moves a Company, with its notes, files and links, to the trash, where it can be restored for 90 days. Opportunities opened for it go to the trash with it. Linked Contacts stay.",
            input: z::object([("id", ID.clone())]),
            output: COMPANY.clone(),
            answer_replay: replay(),
            tables: vec!["records", "companies"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: COMPANIES, action: RoleAction::Delete },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(remove),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "companies.restore",
            title: "Restore a Company",
            description: "Brings a Company back from the trash with its fields, tags, notes, files, links and the Opportunities that went to the trash with it. A Company merged into another comes back by undoing the merge instead, which the refusal names. Refused while a live Company holds its domain.",
            input: z::object([("id", ID.clone())]),
            output: COMPANY.clone(),
            answer_replay: replay(),
            tables: vec!["records", "companies"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: COMPANIES, action: RoleAction::Delete },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(restore),
            ..Tool::default()
        }),
    ]
}
