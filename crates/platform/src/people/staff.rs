// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use madops_base::context::{Ctx, kept};
use madops_base::db::{Param, Row};
use madops_base::error::Error;
use madops_base::front::start::url_host;
use madops_base::record::{call_reach, db_of, forbidden, holds_owner_role, invalid, not_found, one, rows};
use madops_base::roles::{PERSON_REACHED, RoleRef, allows, find_role, is_built_in_role, widening_reason};
use madops_base::shared::js::{len16, number, number_string};
use madops_base::shared::phone::normalise_phone;
use madops_base::tenant::{PrincipalKind, acting_user_of};
use madops_base::tool::{ActionClass, Permission, RoleAction, TakesAway, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::common::{REACHES_ALL_OF, acts_for_account, log_user, may_change_user, reach_schema, reach_shown, removed_by_account, role_ref_schema, write_names};
use super::leaving::still_theirs;
use super::preferences::{PROFILE, phones_of, profile_id};
use crate::auth::company;
use crate::sign_in::{EMAIL_UNCONFIRMED, EMAIL_UNCONFIRMED_KIND};
use crate::store::{FindOptions, NewObject, create, find, save_as};
use crate::util::{EXAMPLE_ID, defaults, id, js_trim, platform_tool, require_user, role_here};

static STAFF_SQL: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT u.id, u.name, u.first_name, u.last_name, u.email, u.reach, u.deactivated_at, s.built_in AS sub_built_in, s.role_id AS sub_role_id, a.built_in AS acc_built_in, a.role_id AS acc_role_id, r.name AS role_name
    FROM users u
    LEFT JOIN sub_account_user_roles s ON s.account_id = u.account_id AND s.user_id = u.id AND s.sub_account_id = $1::uuid
    LEFT JOIN account_user_roles a ON a.account_id = u.account_id AND a.user_id = u.id
    LEFT JOIN roles r ON r.account_id = u.account_id AND r.id = COALESCE(s.role_id, CASE WHEN s.built_in IS NULL THEN a.role_id END)
    WHERE u.account_id = tenancy.account_id()
      AND {PERSON_REACHED}"
    )
});

fn staff_user() -> z::Schema {
    z::object([
        ("id", id()),
        ("name", z::string()),
        ("firstName", z::string()),
        ("lastName", z::string()),
        ("email", z::string()),
        ("status", z::enumeration(&["active", "removed"])),
        ("role", role_ref_schema().nullable()),
        ("roleName", z::string().nullable().describe("The name of a custom Role.")),
        ("phone", z::string().nullable()),
        ("emailUnconfirmed", z::boolean().describe("Whether they joined by a copied invitation link and have not confirmed their email address yet: until they do, they can be given no more than the invitation gave.")),
        ("reach", reach_schema().nullable()),
        (
            "beyondReach",
            z::boolean().nullable().describe("Whether they also work in a Sub-account you do not reach: `reach` leaves that out, and you cannot change or remove them, only which of your own Sub-accounts they reach. Null unless you manage staff."),
        ),
        (
            "companySignIns",
            z::array(z::object([("host", z::string()), ("emailDomains", z::array(z::string()).describe("Where it signs people in now: disconnecting it signs out everyone with an address there."))]))
                .optional()
                .describe("For Owners: the company sign-ins this User connected, which users.remove and users.role.set disconnect or keep."),
        ),
        ("accountStaff", z::boolean().describe("Whether they are Account staff: a Sub-account cannot change or remove them, only the Account can.")),
        ("widerRole", z::boolean().nullable().describe("Whether their Role is wider than yours, as an Owner's is than an Admin's: you cannot remove them. Null unless you manage staff.")),
        ("onlyAccountRestores", z::boolean().nullable().describe("Whether the Account removed them, so that you, working in a Sub-account, cannot restore them. Null unless you manage staff.")),
    ])
}

struct Staff {
    out: Map<String, Value>,
    reach_kind: String,
    roles: Vec<RoleRef>,
}

fn staff_out(row: &Row) -> Staff {
    let sub_built_in = row.str("sub_built_in");
    let sub_role_id = row.str("sub_role_id");
    let built_in = sub_built_in.clone().or_else(|| if sub_role_id.is_none() { row.str("acc_built_in") } else { None });
    let role_id = sub_role_id.clone().or_else(|| if sub_built_in.is_none() { row.str("acc_role_id") } else { None });
    let role = match (built_in.filter(|b| is_built_in_role(b)), role_id) {
        (Some(built_in), _) => json!({ "builtIn": built_in }),
        (None, Some(role_id)) => json!({ "roleId": role_id }),
        (None, None) => Value::Null,
    };
    let mut out = Map::new();
    out.insert("id".into(), row.value("id"));
    out.insert("name".into(), row.value("name"));
    out.insert("firstName".into(), row.value("first_name"));
    out.insert("lastName".into(), row.value("last_name"));
    out.insert("email".into(), row.value("email"));
    out.insert("status".into(), json!(if row.ms("deactivated_at").is_none() { "active" } else { "removed" }));
    out.insert("role".into(), role);
    out.insert("roleName".into(), row.value("role_name"));
    out.insert("phone".into(), Value::Null);
    out.insert("accountStaff".into(), json!(row.str("acc_built_in").is_some() || row.str("acc_role_id").is_some()));
    let held = |built_in: &str, role_id: &str| row.str(built_in).map(RoleRef::BuiltIn).or_else(|| row.str(role_id).map(RoleRef::RoleId));
    Staff { out, reach_kind: row.string("reach"), roles: [held("sub_built_in", "sub_role_id"), held("acc_built_in", "acc_role_id")].into_iter().flatten().collect() }
}

fn id_of(staff: &Staff) -> String {
    staff.out.get("id").and_then(Value::as_str).unwrap_or_default().to_owned()
}

async fn with_phones(ctx: &Ctx, users: Vec<Staff>) -> Result<Vec<Map<String, Value>>, Error> {
    let me = acting_user_of(&ctx.tenant.principal);
    let manager = role_here(ctx).await?.filter(|role| allows(role, "users", RoleAction::ManageSettings));
    let all = manager.is_some();
    let shown: Vec<String> = users.iter().map(id_of).filter(|id| all || me == Some(id.as_str())).collect();
    let db = db_of(ctx)?;
    let phones = phones_of(db, &shown).await?;
    let reaches = ctx.tenant.sub_account_id.is_none() && all;
    let ids: Vec<String> = if all { users.iter().map(id_of).collect() } else { Vec::new() };
    let beyond: HashSet<String> =
        rows(db, &format!("SELECT x.id FROM unnest($1::uuid[]) AS x(id) WHERE NOT (SELECT tenancy.whole_account()) AND NOT {REACHES_ALL_OF}(x.id)"), &[Param::array(&ids)]).await?.iter().map(|row| row.string("id")).collect();
    let mut wider: Vec<(RoleRef, bool)> = Vec::new();
    for role in users.iter().flat_map(|u| &u.roles) {
        if let Some(manager) = manager.as_ref().filter(|_| !wider.iter().any(|(known, _)| known == role)) {
            let found = find_role(db, role).await?.filter(|found| !found.deleted);
            wider.push((role.clone(), found.is_some_and(|found| widening_reason(&found, manager).is_some())));
        }
    }
    let removed: Vec<String> = if all { users.iter().filter(|u| u.out.get("status").and_then(Value::as_str) == Some("removed")).map(id_of).collect() } else { Vec::new() };
    let account_only = if removed.is_empty() || acts_for_account(ctx).await? { HashSet::new() } else { removed_by_account(ctx, &removed).await? };
    let mut chosen: Vec<(String, Vec<String>)> = Vec::new();
    let asking: Vec<String> = if reaches { users.iter().filter(|u| u.reach_kind == "chosen").map(id_of).collect() } else { Vec::new() };
    if !asking.is_empty() {
        let found = rows(
            db,
            "SELECT user_id, sub_account_id FROM user_reach WHERE account_id = tenancy.account_id() AND user_id = ANY($1::uuid[]) ORDER BY sub_account_id",
            &[Param::array(&asking)],
        )
        .await?;
        for r in &found {
            let user = r.string("user_id");
            match chosen.iter_mut().find(|(id, _)| *id == user) {
                Some((_, ids)) => ids.push(r.string("sub_account_id")),
                None => chosen.push((user, vec![r.string("sub_account_id")])),
            }
        }
    }
    let unconfirmed: HashSet<String> = rows(
        db,
        "SELECT data->>'userId' AS id FROM platform_objects WHERE account_id = tenancy.account_id() AND kind = $2 AND user_id IS NULL AND deleted_at IS NULL AND data->>'what' = $3 AND data ? 'given' AND data->>'userId' = ANY($1::text[])",
        &[Param::array(&users.iter().map(id_of).collect::<Vec<_>>()), Param::from(EMAIL_UNCONFIRMED_KIND), Param::from(EMAIL_UNCONFIRMED)],
    )
    .await?
    .iter()
    .map(|row| row.string("id"))
    .collect();
    let mine = if asking.is_empty() { None } else { Some(call_reach(db).await?) };
    let connected = if holds_owner_role(db, &ctx.tenant, None).await? { company::made_by(db, &users.iter().map(id_of).collect::<Vec<_>>()).await? } else { Vec::new() };
    let chosen_map: HashMap<&String, &Vec<String>> = chosen.iter().map(|(user, ids)| (user, ids)).collect();
    Ok(users
        .into_iter()
        .map(|staff| {
            let id = id_of(&staff);
            let mut out = staff.out;
            out.insert("phone".into(), phones.get(&id).map_or(Value::Null, |phone| json!(phone)));
            out.insert("emailUnconfirmed".into(), json!(unconfirmed.contains(&id)));
            let reach = if !reaches {
                Value::Null
            } else if staff.reach_kind == "all" {
                json!({ "all": true })
            } else if staff.reach_kind == "none" {
                json!({ "none": true })
            } else {
                mine.as_ref().map_or(Value::Null, |mine| reach_shown(mine, json!({ "subAccountIds": chosen_map.get(&id).map_or_else(Vec::new, |ids| (*ids).clone()) })))
            };
            out.insert("reach".into(), reach);
            out.insert("widerRole".into(), if all { json!(staff.roles.iter().any(|role| wider.iter().any(|(known, is)| known == role && *is))) } else { Value::Null });
            out.insert("onlyAccountRestores".into(), if all { json!(account_only.contains(&id)) } else { Value::Null });
            out.insert("beyondReach".into(), if all { json!(beyond.contains(&id)) } else { Value::Null });
            let made: Vec<Value> = connected
                .iter()
                .filter(|c| c.text("connectedBy") == Some(id.as_str()))
                .filter_map(|c| Some(json!({ "host": url_host(c.text("issuer")?)?, "emailDomains": company::working_domains(c) })))
                .collect();
            if !made.is_empty() {
                out.insert("companySignIns".into(), json!(made));
            }
            out
        })
        .collect())
}

async fn user_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let limit = input.get("limit").and_then(Value::as_f64).unwrap_or(100.0);
    let offset = match input.get("cursor").and_then(Value::as_str) {
        None => 0.0,
        Some(cursor) => number(cursor),
    };
    let offset = if offset.is_nan() || offset == 0.0 { 0.0 } else { offset };
    let query = input.get("query").and_then(Value::as_str).map(js_trim).filter(|q| !q.is_empty());
    let holding: Vec<String> = if input.get("holding").and_then(Value::as_bool).unwrap_or(false) {
        let gone: Vec<String> = rows(db_of(&ctx)?, "SELECT id FROM users WHERE account_id = tenancy.account_id() AND deactivated_at IS NOT NULL", &[]).await?.iter().map(|r| r.string("id")).collect();
        still_theirs(db_of(&ctx)?, &ctx.tenant.account_id, &gone).await?
    } else {
        Vec::new()
    };
    let found = rows(
        db_of(&ctx)?,
        &format!(
            "{} AND ($2::boolean IS TRUE OR u.deactivated_at IS NULL OR u.id = ANY ($6::uuid[]))
           AND ($3::text IS NULL OR strpos(lower(u.name || ' ' || u.email), lower($3)) > 0)
         ORDER BY ($1::uuid IS NULL AND a.user_id IS NULL), lower(u.name), u.id LIMIT $4 OFFSET $5",
            *STAFF_SQL
        ),
        &[
            Param::from(ctx.tenant.sub_account_id.clone()),
            Param::from(input.get("removed").and_then(Value::as_bool).unwrap_or(false)),
            Param::from(query),
            Param::from(number_string(limit + 1.0)),
            Param::from(number_string(offset)),
            Param::array(&holding),
        ],
    )
    .await?;
    let shown: Vec<Staff> = found.iter().take(limit as usize).map(staff_out).collect();
    let users = with_phones(&ctx, shown).await?;
    let cursor = if found.len() as f64 > limit { json!(number_string(offset + limit)) } else { Value::Null };
    Ok(json!({ "users": users, "cursor": cursor }))
}

pub fn list_tool() -> Tool {
    platform_tool(Tool {
        name: "users.list",
        title: "List staff Users",
        mcp_core: true,
        description: "Use this to find staff Users by name or email (query), with their Role here: those who work in this Sub-account, or, from Account scope, the Account's own staff (with a Role here) and then those of any Sub-account you reach. Their ids are what owners, assignees, followers and mentions take.",
        input: z::object([
            ("query", z::string().optional()),
            ("removed", z::query_boolean().optional()),
            ("holding", z::query_boolean().optional().describe("Also removed Users who still own a Record, have a Task to do, are assigned a conversation, an open Ticket or a call or text to make by hand, or are booked for an appointment ahead.")),
            ("cursor", z::string().optional()),
            ("limit", z::coerce_number().int().min(1).max(200).optional()),
        ]),
        output: z::object([("users", z::array(staff_user())), ("cursor", z::string().nullable())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        any_role: true,
        examples: vec![json!({})],
        handler: handler(user_list),
        ..defaults()
    })
}

async fn user_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = input.get("id").and_then(Value::as_str).unwrap_or_default();
    let row = one(db_of(&ctx)?, &format!("{} AND u.id = $2::uuid", *STAFF_SQL), &[Param::from(ctx.tenant.sub_account_id.clone()), Param::from(id)]).await?;
    let Some(row) = row else { return Err(not_found().into()) };
    let Some(out) = with_phones(&ctx, vec![staff_out(&row)]).await?.into_iter().next() else { return Err(not_found().into()) };
    Ok(Value::Object(out))
}

pub fn get_tool() -> Tool {
    platform_tool(Tool {
        name: "users.get",
        title: "Read a staff User",
        description: "Reads one staff User who works here: their name, email, status and Role here.",
        input: z::object([("id", id())]),
        output: staff_user(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        any_role: true,
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(user_get),
        ..defaults()
    })
}

pub fn named(input: &Value, field: &str) -> Result<Option<String>, Error> {
    let Some(given) = input.get(field).and_then(Value::as_str) else { return Ok(None) };
    let value = js_trim(given).to_owned();
    let which = if field == "firstName" { "first" } else { "last" };
    if len16(&value) > 100 {
        return Err(invalid(field, format!("A {which} name holds at most 100 characters.")).into());
    }
    if value.chars().any(char::is_control) {
        return Err(invalid(field, format!("A {which} name is one line of text.")).into());
    }
    Ok(Some(value))
}

async fn user_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let me = require_user(&ctx.tenant)?;
    let user_id = input.get("userId").and_then(Value::as_str).map_or_else(|| me.clone(), str::to_owned);
    if user_id != me {
        if ctx.tenant.principal.kind != PrincipalKind::User {
            return Err(forbidden("The assistant changes only the profile of the User it works for.", None).into());
        }
        may_change_user(&ctx, &user_id).await?;
    }
    let db = db_of(&ctx)?;
    let first_name = named(&input, "firstName")?;
    let last_name = named(&input, "lastName")?;
    let mut phone: Option<Value> = input.get("phone").map(|_| Value::Null);
    if let Some(given) = input.get("phone").and_then(Value::as_str).filter(|p| !js_trim(p).is_empty()) {
        let Some(normal) = normalise_phone(given, None) else {
            return Err(invalid("phone", format!("\"{given}\" is not a phone number. Write it with its country code, such as +12025550143.")).into());
        };
        phone = Some(json!(normal));
    }
    let names = one(db, "SELECT first_name, last_name, name_version FROM users WHERE account_id = tenancy.account_id() AND id = $1 FOR UPDATE", &[Param::from(user_id.as_str())]).await?;
    let row = one(db, &format!("{} AND u.id = $2::uuid", *STAFF_SQL), &[Param::from(ctx.tenant.sub_account_id.clone()), Param::from(user_id.as_str())]).await?;
    let (Some(row), Some(names)) = (row, names) else { return Err(not_found().into()) };
    let Some(shown) = with_phones(&ctx, vec![staff_out(&row)]).await?.into_iter().next() else { return Err(not_found().into()) };
    let mut out = shown;
    let mut changed = false;
    let was_first = names.string("first_name");
    let was_last = names.string("last_name");
    let next_first = first_name.clone().unwrap_or_else(|| was_first.clone());
    let next_last = last_name.unwrap_or_else(|| was_last.clone());
    if next_first != was_first || next_last != was_last {
        if next_first.is_empty() && next_last.is_empty() {
            return Err(invalid(if first_name.as_deref() == Some("") { "firstName" } else { "lastName" }, "Give a first or a last name.").into());
        }
        let after = write_names(db, &user_id, Some(&next_first), Some(&next_last)).await?;
        log_user(
            &ctx,
            "platform.user-name",
            &user_id,
            Some(json!({ "userId": user_id, "firstName": was_first, "lastName": was_last })),
            json!({ "userId": user_id, "firstName": after.first_name, "lastName": after.last_name }),
            names.i64("name_version").unwrap_or(0),
            after.version,
        );
        out.insert("firstName".into(), after.first_name);
        out.insert("lastName".into(), after.last_name);
        out.insert("name".into(), after.name);
        changed = true;
    }
    if let Some(phone) = phone {
        let id = profile_id(&ctx.tenant.account_id, &user_id);
        let found = find(db, PROFILE, &id, FindOptions { lock: true, deleted: true, account_id: None }).await?;
        let current = match &found {
            Some(found) if found.deleted_at.is_none() => found.get("phone").cloned(),
            _ => Some(Value::Null),
        };
        out.insert("phone".into(), phone.clone());
        if current.as_ref() != Some(&phone) {
            match &found {
                None => {
                    create(&ctx, NewObject::new(PROFILE, json!({ "phone": phone })).with_id(id).account().of_user(user_id.clone())).await?;
                }
                Some(found) => {
                    save_as(&ctx, found, json!({ "phone": phone }), Some(false)).await?;
                }
            }
            changed = true;
        }
    }
    let out = Value::Object(out);
    Ok(if changed { out } else { kept(&ctx, out) })
}

pub fn update_tool() -> Tool {
    platform_tool(Tool {
        name: "users.update",
        title: "Change a User's profile",
        description: "Sets a User's first and last name (what every screen, card, signature and history line shows them as, \"First Last\"; at least one of the two, each up to 100 characters; an empty one clears it) and their phone, where internal texts to them go, such as a workflow's texts to the team (null clears it), read as a phone number in E.164, with the US for a number written without its country code. What is left out stays as it is. Each User sets their own; those who manage staff (manage settings in Users) set anyone's here, but from a Sub-account not someone who works in another one too (only they or an Account Role that manages staff do). The phone stays private to the User and to those who manage staff; the name goes to the sign-in service too.",
        input: z::object([
            ("userId", id().optional()),
            ("firstName", z::string().optional()),
            ("lastName", z::string().optional()),
            ("phone", z::string().nullable().optional()),
        ]),
        output: staff_user(),
        tables: vec!["platform_objects", "users"],
        action_class: ActionClass::Reversible,
        principals: vec![PrincipalKind::User, PrincipalKind::InAppAssistant],
        permission: Permission { module: "settings", action: RoleAction::View },
        any_role: true,
        takes_away: TakesAway::when(|input| input.get("phone").is_some()),
        examples: vec![json!({ "phone": "+12025550143" }), json!({ "phone": null }), json!({ "firstName": "Dana", "lastName": "Whitfield" })],
        handler: handler(user_update),
        ..defaults()
    })
}
