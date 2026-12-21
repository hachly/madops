// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::js::js_keys;
use madops_base::json::iso_ms;
use madops_base::params;
use madops_base::record::{
    FieldDef, KINDS, NewField, NewLinkLabel, Place, StateChange, add_field, add_folder, add_link_label, changed, db_of, ensure_default_folder,
    field_snapshot, find_records, folder_snapshot, invalid, json_object, link_label_snapshot, load_fields, load_folders, lock_key, not_found, place_of,
    record_lines, rows, save_states, slug, standard_fields, state_of, workflows_using,
};
use madops_base::shared::js::to_lower;
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashSet};
use std::sync::LazyLock;

use crate::objects::{self, PREFIX, kind_of, live, load, object_for, shares_values};
use crate::templates::{Field, Link, TEMPLATES, describe};
use crate::{approve_delete, string};

pub const BUILT_IN_KINDS: [&str; 6] = ["contact", "company", "opportunity", "task", "project", "ticket"];
const AGENT_DELETE_LIMIT: usize = 20;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Create {
    template_id: Option<String>,
    singular: Option<String>,
    plural: Option<String>,
    key: Option<String>,
    icon: Option<String>,
    name_field: Option<Field>,
    fields: Option<Vec<Field>>,
    links: Option<Vec<Link>>,
    preview: bool,
}

struct Plan {
    singular: String,
    plural: String,
    key: String,
    icon: Option<String>,
    fields: Vec<Field>,
    links: Vec<Link>,
    template_id: Option<String>,
}

fn plan(input: Create) -> Result<Plan, Error> {
    let template = match input.template_id.as_deref() {
        Some(id) => Some(TEMPLATES.iter().find(|t| t.id == id).ok_or_else(|| {
            invalid(
                "templateId",
                format!("There is no template \"{id}\"; custom-objects.templates.list lists them."),
            )
        })?),
        None => None,
    };
    let singular = input
        .singular
        .or_else(|| template.map(|t| t.singular.into()))
        .ok_or_else(|| invalid("singular", "A custom object needs a singular name, such as Property."))?;
    let plural = input
        .plural
        .or_else(|| template.map(|t| t.plural.into()))
        .ok_or_else(|| invalid("plural", "A custom object needs a plural name, such as Properties."))?;
    let mut named = input
        .name_field
        .or_else(|| template.map(|t| Field::new(t.name_field, "text", None)))
        .ok_or_else(|| {
            invalid(
                "nameField",
                "A custom object needs a naming field: give nameField, the text field that names its Records, such as Address.",
            )
        })?;
    named.type_ = "text".into();
    named.required = true;
    let mut fields = input.fields.or_else(|| template.map(|t| t.fields.clone())).unwrap_or_default();
    let key = to_lower(&named.name);
    fields.retain(|f| to_lower(&f.name) != key);
    fields.insert(0, named);
    let links = input.links.or_else(|| template.map(|t| t.links.clone())).unwrap_or_default();
    Ok(Plan {
        singular,
        plural,
        key: input.key.unwrap_or_default(),
        icon: input.icon,
        fields,
        links,
        template_id: input.template_id,
    })
}

fn cap(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

async fn clashes(db: &Db, p: &Place, singular: &str, plural: &str, except: Option<&str>) -> Result<Vec<(&'static str, String)>, Error> {
    let mut out = Vec::new();
    for (path, name) in [("singular", singular), ("plural", plural)] {
        let name = to_lower(name);
        if let Some(built_in) = KINDS
            .iter()
            .flat_map(|(_, spec)| [&spec.word, &spec.words])
            .rfind(|word| to_lower(word) == name)
        {
            out.push((
                path,
                format!("{} is the name of a built-in kind of Record; choose another {path} name.", cap(built_in)),
            ));
        }
    }
    let live = rows(
        db,
        "SELECT id, plural FROM custom_objects WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND lower(plural) = lower($3)",
        params![&p.sub_account_id, &p.account_id, plural],
    )
    .await?;
    for row in live {
        if row.str("id").as_deref() != except {
            out.push((
                "plural",
                format!(
                    "{} is already a custom object of this Sub-account; choose another plural name.",
                    row.string("plural")
                ),
            ));
        }
    }
    Ok(out)
}

async fn key_for(db: &Db, p: &Place, plan: &Plan) -> Result<String, Error> {
    static KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[a-z0-9]+(-[a-z0-9]+)*$").unwrap());
    let taken: HashSet<_> = rows(
        db,
        "SELECT key FROM custom_objects WHERE sub_account_id = $1 AND account_id = $2",
        params![&p.sub_account_id, &p.account_id],
    )
    .await?
    .iter()
    .map(|r| r.string("key"))
    .collect();
    let key = &plan.key;
    if !key.is_empty() {
        if !KEY.is_match(key) || key.len() > 50 {
            return Err(invalid("key", format!("\"{key}\" is not a key: use lower-case letters, digits and dashes, at most 50.")).into());
        }
        if taken.contains(key) {
            return Err(invalid("key", format!("Another custom object already has the key \"{key}\".")).into());
        }
        return Ok(key.clone());
    }
    let mut base = slug(&plan.plural);
    if base.is_empty() {
        base = "object".into();
    }
    base.truncate(40);
    let base = base.trim_end_matches('-');
    let mut key = base.to_owned();
    let mut n = 2;
    while taken.contains(&key) {
        key = format!("{base}-{n}");
        n += 1;
    }
    Ok(key)
}

fn check_names(kind: &str, defs: &[FieldDef], specs: &[Field], path: &str) -> Result<(), Error> {
    let mut names: HashSet<_> = defs.iter().map(|d| to_lower(&d.name)).collect();
    let mut keys: HashSet<_> = defs.iter().map(|d| d.key.clone()).collect();
    let standard = standard_fields(kind);
    for (i, spec) in specs.iter().enumerate() {
        let name = &spec.name;
        let key = slug(name);
        let path = format!("{path}.{i}.name");
        if key.is_empty() {
            return Err(invalid(path, format!("\"{name}\" needs letters or digits to make a field key.")).into());
        }
        if standard.iter().any(|f| to_lower(f) == key) {
            return Err(invalid(path, format!("\"{name}\" is the name of a standard field; choose another name.")).into());
        }
        if !names.insert(to_lower(name)) || !keys.insert(key) {
            return Err(invalid(path, format!("The object already has a field named \"{name}\".")).into());
        }
    }
    Ok(())
}

async fn add_fields(ctx: &Ctx, p: &Place, kind: &str, specs: &[Field], path: &str, log: bool) -> Result<Vec<(String, bool)>, Error> {
    let db = db_of(ctx)?;
    let default_id = ensure_default_folder(db, p, kind).await?;
    let mut folders = load_folders(db, p, kind, false).await?;
    let mut made = Vec::new();
    for (i, spec) in specs.iter().enumerate() {
        if spec.type_ == "calculated" {
            return Err(invalid(
                format!("{path}.{i}.type"),
                "Add calculated fields with custom-fields.create, once the fields they use exist.",
            )
            .into());
        }
        let choice = matches!(spec.type_.as_str(), "single-choice" | "multiple-choice");
        if choice && spec.options.is_empty() {
            return Err(invalid(format!("{path}.{i}.options"), format!("{} is a choice field: give its options.", spec.name)).into());
        }
        let folder_id = if let Some(name) = &spec.folder {
            let lower = to_lower(name);
            if let Some(folder) = folders.iter().find(|f| to_lower(&f.name) == lower) {
                folder.id.clone()
            } else {
                let folder = add_folder(db, p, kind, name).await?;
                if log {
                    changed(ctx, "field-folder", &folder.id, None, (&folder_snapshot(&folder), folder.version));
                }
                let id = folder.id.clone();
                folders.push(folder);
                id
            }
        } else {
            default_id.clone()
        };
        let def = add_field(
            db,
            p,
            NewField {
                kind,
                key: &slug(&spec.name),
                name: &spec.name,
                type_: &spec.type_,
                folder_id: &folder_id,
                required: spec.required,
                options: if choice { &spec.options } else { &[] },
            },
        )
        .await?;
        if log {
            changed(ctx, "custom-field", &def.id, None, (&field_snapshot(&def), def.version));
        }
        made.push((def.id, spec.unique));
    }
    Ok(made)
}

pub async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let p = place_of(&ctx.tenant)?;
    let input: Create = serde_json::from_value(input).map_err(|e| Error::other(e.to_string()))?;
    let preview_only = input.preview;
    let plan = plan(input)?;
    lock_key(db, &["custom-objects.define", &p.sub_account_id]).await?;
    let clashes = clashes(db, &p, &plan.singular, &plan.plural, None).await?;
    let key = key_for(db, &p, &plan).await?;
    let id = new_id();
    let kind = kind_of(&id);
    let mut preview = describe(&plan.fields, &plan.links);
    preview["singular"] = json!(plan.singular);
    preview["plural"] = json!(plan.plural);
    preview["key"] = json!(key);
    preview["clashes"] = json!(clashes.iter().map(|(_, s)| s).collect::<Vec<_>>());
    if preview_only {
        return Ok(kept(&ctx, json!({"object": null, "preview": preview})));
    }
    if let Some((path, message)) = clashes.into_iter().next() {
        return Err(invalid(path, message).into());
    }
    check_names(&kind, &[], &plan.fields, "fields")?;
    for link in &plan.links {
        if let Some(other) = link.to_kind.strip_prefix(PREFIX)
            && live(db, &p, other, false).await?.is_none()
        {
            return Err(invalid("links", format!("There is no custom object {}.", link.to_kind)).into());
        }
    }
    ensure_default_folder(db, &p, &kind).await?;
    let mut made = add_fields(&ctx, &p, &kind, &plan.fields[..1], "nameField", false).await?;
    let named = made.first().ok_or_else(|| Error::other("the naming field was not made"))?.0.clone();
    made.extend(add_fields(&ctx, &p, &kind, &plan.fields[1..], "fields", false).await?);
    let mut labels = Vec::new();
    for link in &plan.links {
        let label = add_link_label(
            db,
            &p,
            NewLinkLabel {
                name: &link.name,
                other_name: link.other_name.as_deref().unwrap_or(&plan.singular),
                from_kind: &link.to_kind,
                to_kind: &kind,
                automatic: false,
            },
        )
        .await?;
        changed(&ctx, "link-label", &label.id, None, (&link_label_snapshot(&label), label.version));
        labels.push(label.id);
    }
    db.query("INSERT INTO custom_objects (sub_account_id, account_id, id, key, singular, plural, icon, name_field_id, rights_module, link_label_ids, template_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10::uuid[], $11)",
         params![&p.sub_account_id, &p.account_id, &id, &key, &plan.singular, &plan.plural, plan.icon, named, format!("object-{key}"), labels, plan.template_id]).await?;
    objects::add_fields(db, &p, &id, &made).await?;
    let object = load(db, &p, &id, false)
        .await?
        .ok_or_else(|| Error::other("a new custom object came back empty"))?;
    object.log(&ctx, None);
    ctx.activity.event(BusinessEventInput::new(
        "custom-objects.created",
        json_object(&json!({"objectId": id, "key": key, "kind": kind})),
    ));
    Ok(json!({"object": object.out(db, &p).await?, "preview": preview}))
}

pub async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let p = place_of(&ctx.tenant)?;
    lock_key(db, &["custom-objects.define", &p.sub_account_id]).await?;
    let before = object_for(db, &p, string(&input["id"]), true).await?;
    if input["key"].as_str().is_some_and(|key| key != before.key) {
        return Err(invalid(
            "key",
            format!(
                "The key of {} is \"{}\" and is fixed once set; rename it with singular and plural instead.",
                before.plural, before.key
            ),
        )
        .into());
    }
    let kind = before.kind();
    let mut next = before.clone();
    if let Some(s) = input["singular"].as_str() {
        next.singular = s.into();
    }
    if let Some(s) = input["plural"].as_str() {
        next.plural = s.into();
    }
    if let Some(icon) = input.get("icon") {
        next.icon = icon.as_str().map(str::to_owned);
    }
    let renamed = next.singular != before.singular || next.plural != before.plural;
    if renamed {
        for (path, message) in clashes(db, &p, &next.singular, &next.plural, Some(&before.id)).await? {
            if path == "plural" || next.singular != before.singular {
                return Err(invalid(path, message).into());
            }
        }
    }
    let defs = load_fields(db, &p, Some(&kind), Default::default()).await?;
    let mut unique: BTreeSet<_> = before.unique.iter().cloned().collect();
    if let Some(changes) = input["unique"].as_object() {
        for key in js_keys(changes) {
            let Some(def) = defs.iter().find(|d| d.key == *key && !ctx.visibility.hidden_fields.contains(key)) else {
                return Err(invalid(format!("unique.{key}"), format!("{} has no field \"{key}\".", before.plural)).into());
            };
            if changes[key] == true {
                if !unique.contains(&def.id) && shares_values(db, &p, &before, &def.id, def.type_ == "multiple-choice").await? {
                    return Err(invalid(
                        format!("unique.{key}"),
                        format!(
                            "Records of {} already share values of {}, so it cannot be unique until they differ.",
                            before.plural, def.name
                        ),
                    )
                    .into());
                }
                unique.insert(def.id.clone());
            } else {
                unique.remove(&def.id);
            }
        }
    }
    let added: Vec<Field> = input
        .get("addFields")
        .map(|v| serde_json::from_value(v.clone()))
        .transpose()
        .map_err(|e| Error::other(e.to_string()))?
        .unwrap_or_default();
    check_names(&kind, &defs, &added, "addFields")?;
    let made = add_fields(&ctx, &p, &kind, &added, "addFields", true).await?;
    objects::add_fields(db, &p, &before.id, &made).await?;
    unique.extend(made.iter().filter(|(_, u)| *u).map(|(id, _)| id.clone()));
    next.unique = unique.into_iter().collect();
    if !renamed && next.icon == before.icon && next.unique == before.unique && made.is_empty() {
        return Ok(kept(&ctx, before.out(db, &p).await?));
    }
    let after = next.write(db, &p).await?;
    after.log(&ctx, Some(&before));
    after.out(db, &p).await
}

pub async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let p = place_of(&ctx.tenant)?;
    let key = input["key"].as_str();
    let found = if let Some(id) = input["id"].as_str() {
        load(db, &p, id, false).await?
    } else if let Some(key) = key {
        objects::by_key(db, &p, key).await?
    } else {
        return Err(invalid("id", "Give the object's id or its key.").into());
    };
    let o = found
        .filter(|o| o.deleted_at.is_none() && key.is_none_or(|k| k == o.key))
        .ok_or_else(not_found)?;
    o.out(db, &p).await
}

pub async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let p = place_of(&ctx.tenant)?;
    let mut objects = Vec::new();
    for o in objects::list(db, &p, input["trash"] == true).await? {
        objects.push(o.out(db, &p).await?);
    }
    Ok(json!({"objects": objects}))
}

async fn trash_records(ctx: &Ctx, p: &Place, ids: &[String], at: Option<String>) -> Result<(), Error> {
    let db = db_of(ctx)?;
    for batch in ids.chunks(1000) {
        let found = find_records(db, p, batch, true).await?;
        let changes: Vec<_> = found
            .into_values()
            .map(|record| {
                let mut next = state_of(&record.shared());
                next.deleted_at = at.clone();
                StateChange { record, next }
            })
            .collect();
        let lines = save_states(db, p, &changes, &|_| Box::pin(async { Ok(Vec::new()) }), Default::default()).await?;
        record_lines(ctx, &lines, None);
    }
    Ok(())
}

pub async fn delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let p = place_of(&ctx.tenant)?;
    let id = string(&input["id"]);
    if BUILT_IN_KINDS.contains(&id) {
        return Err(invalid("id", format!("{} is a built-in kind of Record; built-in kinds cannot be deleted.", cap(id))).into());
    }
    let before = object_for(db, &p, id, true).await?;
    let kind = before.kind();
    let live: Vec<_> = rows(
        db,
        "SELECT id FROM records WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND deleted_at IS NULL ORDER BY id",
        params![&p.sub_account_id, &p.account_id, &kind],
    )
    .await?
    .iter()
    .map(|r| r.string("id"))
    .collect();
    let count = live.len();
    if input["preview"] == true {
        let uses: Vec<_> = workflows_using(&ctx, "record-kind", &kind).await?.iter().map(|w| w.to_json()).collect();
        return Ok(kept(&ctx, json!({"object": before.out(db, &p).await?, "records": count, "usedBy": uses, "deleted": false})));
    }
    if ctx.not_by_a_person() && count > AGENT_DELETE_LIMIT && !ctx.approved {
        return Err(approve_delete(format!(
            "{} has {count} Records, more than {AGENT_DELETE_LIMIT}, so a person must approve deleting it.",
            before.plural
        )));
    }
    let mut next = before.clone();
    next.deleted_at = Some(iso_ms(ctx.now()));
    let after = next.write(db, &p).await?;
    after.log(&ctx, Some(&before));
    trash_records(&ctx, &p, &live, next.deleted_at).await?;
    let data = json_object(&json!({"objectId": before.id, "records": count}));
    ctx.activity.event(BusinessEventInput::new("custom-objects.deleted", data));
    Ok(json!({"object": after.out(db, &p).await?, "records": count, "usedBy": [], "deleted": true}))
}

pub async fn restore(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let p = place_of(&ctx.tenant)?;
    lock_key(db, &["custom-objects.define", &p.sub_account_id]).await?;
    let before = load(db, &p, string(&input["id"]), true)
        .await?
        .filter(|o| o.deleted_at.is_some())
        .ok_or_else(not_found)?;
    for (path, message) in clashes(db, &p, &before.singular, &before.plural, Some(&before.id)).await? {
        if path == "plural" {
            let message = message.replacen("choose another plural name", "rename that one first", 1);
            return Err(invalid("id", format!("{} cannot come back: {message}", before.plural)).into());
        }
    }
    let went: Vec<_> = rows(
        db,
        "SELECT id FROM records WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND deleted_at = $4::timestamptz ORDER BY id",
        params![&p.sub_account_id, &p.account_id, before.kind(), before.deleted_at.as_deref()],
    )
    .await?
    .iter()
    .map(|r| r.string("id"))
    .collect();
    let mut next = before.clone();
    next.deleted_at = None;
    let after = next.write(db, &p).await?;
    after.log(&ctx, Some(&before));
    trash_records(&ctx, &p, &went, None).await?;
    ctx.activity.event(BusinessEventInput::new(
        "custom-objects.restored",
        json_object(&json!({"objectId": before.id, "records": went.len()})),
    ));
    after.out(db, &p).await
}
