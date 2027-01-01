// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;

use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ToolError};
use madops_base::ids::new_id;
use madops_base::json::{JsonObject, same_value};
use madops_base::record::{
    FieldDef, LoadFields, LoadedRecord, Place, SaveOptions, SharedState, StateChange, TagRow, UndoItem, VisibleOptions, apply_values, bump_versions, can_see, check_required, fills_in,
    db_of, default_owner, ensure_tags, find_records, hidden_keys, invalid, json_object, load_fields, one, place_of, record_lines, require_staff, save_states, state_of, tag_names,
    text,
};
use madops_base::shared::js;
use serde_json::{Map, Value, json};

use crate::store::{COMPANY_TABLE, CompanyRow, CompanyState, KIND, Typed, defs_of, empty_state, insert_companies, load_rows, log_company, without_hidden, write_typed};
use crate::values::{checked_address, checked_domain, checked_email, checked_phone, text_of};

pub const NAME_MAX: usize = 300;

pub fn log_new_tag(ctx: &Ctx, tag: &TagRow) {
    let after = json_object(&json!({ "id": tag.id, "name": tag.name, "color": tag.color, "category": tag.category, "deletedAt": tag.deleted_at }));
    ctx.activity.change(madops_base::context::ChangeLine::new("tag", &tag.id, None, Some(after), None, tag.version));
}

pub async fn visible_company(ctx: &Ctx, place: &Place, id: &str, options: VisibleOptions) -> Result<LoadedRecord<CompanyRow>, Error> {
    COMPANY_TABLE.visible(ctx, place, id, KIND, options).await
}

pub fn new_typed(input: &Value, path: &str, country: Option<&str>) -> Result<Typed, ToolError> {
    let at = |field: &str| format!("{path}{field}");
    let name = js::trim(input.get("name").and_then(Value::as_str).unwrap_or("")).to_owned();
    if name.is_empty() {
        return Err(invalid(at("name"), "A Company needs a name."));
    }
    if js::len16(&name) > NAME_MAX {
        return Err(invalid(at("name"), format!("A Company's name has at most {NAME_MAX} characters.")));
    }
    let domain = text_of(input.get("domain"));
    let phone = text_of(input.get("phone"));
    let email = text_of(input.get("email"));
    let address = match input.get("address") {
        None => None,
        Some(given) => {
            let given = given.as_object().cloned().unwrap_or_default();
            Some(checked_address(&given, None, &at("address"))?).filter(|a| !a.is_null())
        }
    };
    Ok(Typed {
        name,
        domain: domain.map(|d| checked_domain(&d, &at("domain"))).transpose()?,
        phone: phone.map(|p| checked_phone(&p, &at("phone"), country)).transpose()?,
        email: email.map(|e| checked_email(&e, &at("email"))).transpose()?,
        city: text_of(input.get("city")),
        address,
        tax_number: text_of(input.get("taxNumber")),
        auto_created: false,
    })
}

pub async fn domain_holder(db: &Db, place: &Place, domain: &str, own: &[String]) -> Result<Option<String>, Error> {
    db.query("SELECT pg_advisory_xact_lock(hashtextextended('companies.domain:' || $1 || ':' || $2, 0))", &[text(&place.sub_account_id), text(domain)]).await?;
    let found = one(
        db,
        "SELECT c.id FROM companies c JOIN records r ON r.sub_account_id = c.sub_account_id AND r.account_id = c.account_id AND r.id = c.id AND r.deleted_at IS NULL
     WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.domain = $3 AND NOT (c.id = ANY ($4::uuid[])) LIMIT 1",
        &[text(&place.sub_account_id), text(&place.account_id), text(domain), Param::array(own)],
    )
    .await?;
    Ok(found.map(|r| r.string("id")))
}

pub async fn clash_message(ctx: &Ctx, place: &Place, holder: &str, domain: &str) -> Result<String, Error> {
    let db = db_of(ctx)?;
    let record = find_records(db, place, &[holder.to_owned()], false).await?.get(holder).cloned();
    if let Some(record) = record
        && can_see(ctx, Some(&record.id), record.owner_id.as_deref(), &record.follower_ids)
    {
        let row = load_rows(db, place, &[holder.to_owned()]).await?.get(holder).cloned();
        let name = row.map_or_else(|| "a Company".to_owned(), |r| r.typed.name);
        return Ok(format!("Another Company of this Sub-account, {name} ({holder}), already has the domain {domain}."));
    }
    Ok(format!("Another Company of this Sub-account already has the domain {domain}."))
}

pub async fn refuse_domain_clash(ctx: &Ctx, place: &Place, domain: Option<&str>, own: &[String], path: &str) -> Result<(), Error> {
    let Some(domain) = domain else { return Ok(()) };
    if let Some(holder) = domain_holder(db_of(ctx)?, place, domain, own).await? {
        return Err(invalid(path, clash_message(ctx, place, &holder, domain).await?).into());
    }
    Ok(())
}

pub async fn refuse_domain_clashes_after_undo(ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let ids: Vec<String> = items.iter().map(|i| i.record_id.clone()).collect::<BTreeSet<_>>().into_iter().collect();
    let records = find_records(db, place, &ids, false).await?;
    let companies = load_rows(db, place, &ids).await?;
    for id in &ids {
        let Some(row) = companies.get(id) else { continue };
        let live = records.get(id).is_some_and(|r| r.deleted_at.is_none());
        let Some(domain) = row.typed.domain.as_deref().filter(|_| live) else { continue };
        if let Some(holder) = domain_holder(db, place, domain, std::slice::from_ref(id)).await? {
            return Err(invalid("entryId", format!("This change cannot be undone: {}", clash_message(ctx, place, &holder, domain).await?)).into());
        }
    }
    Ok(())
}

pub struct Fields {
    pub defs: Vec<FieldDef>,
    pub hidden: BTreeSet<String>,
}

pub async fn fields_for(ctx: &Ctx, db: &Db, place: &Place) -> Result<Fields, Error> {
    let defs = load_fields(db, place, Some(KIND), LoadFields::default()).await?;
    let hidden = hidden_keys(&defs, &ctx.visibility);
    Ok(Fields { defs, hidden })
}

pub async fn replayed_company(ctx: Ctx, saved: Value) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let id = saved.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
    visible_company(&ctx, &place, &id, VisibleOptions { lock: false, trash: true }).await?;
    let Fields { hidden, .. } = fields_for(&ctx, db_of(&ctx)?, &place).await?;
    let Value::Object(saved) = saved else { return Ok(saved) };
    let fields: Map<String, Value> = saved.get("fields").and_then(Value::as_object).map_or_else(Map::new, |f| f.iter().filter(|(k, _)| !hidden.contains(*k)).map(|(k, v)| (k.clone(), v.clone())).collect());
    let mut out = without_hidden(saved, &hidden);
    out.insert("fields".into(), Value::Object(fields));
    Ok(Value::Object(out))
}

#[derive(Default)]
pub struct Extras<'a> {
    pub owner_id: Option<&'a str>,
    pub tags: Option<Vec<String>>,
    pub fields: Option<JsonObject>,
}

pub async fn add_company(ctx: &Ctx, db: &Db, place: &Place, typed: &Typed, extras: Extras<'_>, path: &str) -> Result<String, Error> {
    let Fields { defs, hidden } = fields_for(ctx, db, place).await?;
    let fields = apply_values(&defs, &JsonObject::new(), &extras.fields.unwrap_or_default(), &hidden, &format!("{path}fields"))?;
    if fills_in(ctx) {
        check_required(&defs, &fields, &format!("{path}fields"), None)?;
    }
    let names = tag_names(&extras.tags.unwrap_or_default(), &format!("{path}tags"))?;
    if let Some(owner) = extras.owner_id {
        require_staff(db, place, owner, &format!("{path}ownerId")).await?;
    }
    let id = new_id();
    let made = insert_companies(db, place, &[(id.clone(), typed.clone())]).await?;
    let Some(record) = made.into_iter().next() else { return Err(Error::other("a new Company has no identity row")) };
    let mut version = record.version;
    let mut shared = empty_state();
    shared.owner_id = match extras.owner_id {
        Some(owner) => Some(owner.to_owned()),
        None => default_owner(ctx),
    };
    shared.fields = fields;
    if shared.owner_id.is_some() || !names.is_empty() || !shared.fields.is_empty() {
        let tags = ensure_tags(db, place, &names, &mut |tag: &TagRow| log_new_tag(ctx, tag)).await?;
        let mut tag_ids: Vec<String> = tags.iter().map(|t| t.id.clone()).collect::<BTreeSet<_>>().into_iter().collect();
        tag_ids.sort_by(|a, b| js::cmp16(a, b));
        shared.tag_ids = tag_ids;
        let lines = save_states(db, place, &[StateChange { record: record.clone(), next: shared.clone() }], &defs_of(defs.clone()), SaveOptions::default()).await?;
        if let Some(line) = lines.first() {
            version = line.version_after;
        }
    }
    log_company(ctx, &id, None, &CompanyState { typed, shared: &shared, version, attached: None });
    let mut event = BusinessEventInput::new("companies.created", json_object(&json!({ "companyId": id, "domain": typed.domain })));
    event.record_kind = Some(KIND.to_owned());
    event.record_id = Some(id.clone());
    ctx.activity.event(event);
    Ok(id)
}

pub async fn save_company(ctx: &Ctx, db: &Db, place: &Place, current: &LoadedRecord<CompanyRow>, typed: &Typed, shared: &SharedState, defs: &[FieldDef]) -> Result<Option<i64>, Error> {
    let record = &current.record;
    let before = current.row.typed.clone();
    let typed_changed = !same_value(&before.to_json(), &typed.to_json());
    let lines = save_states(db, place, &[StateChange { record: record.clone(), next: shared.clone() }], &defs_of(defs.to_vec()), SaveOptions::default()).await?;
    if !typed_changed && lines.is_empty() {
        return Ok(None);
    }
    let version = match lines.first() {
        Some(line) => line.version_after,
        None => bump_versions(db, place, std::slice::from_ref(&record.id)).await?.get(&record.id).copied().unwrap_or(record.version + 1),
    };
    if typed_changed {
        write_typed(db, place, &record.id, typed).await?;
        let was = state_of(&record.shared());
        log_company(
            ctx,
            &record.id,
            Some(&CompanyState { typed: &before, shared: &was, version: record.version, attached: None }),
            &CompanyState { typed, shared, version, attached: None },
        );
    } else {
        record_lines(ctx, &lines, None);
    }
    Ok(Some(version))
}
