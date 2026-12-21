// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{CallResult, Ctx, kept};
use madops_base::error::Error;
use madops_base::json::same_value;
use madops_base::record::define::UNDO_TOOL;
use madops_base::record::util::{EXAMPLE_ID, PRINCIPALS, configuration};
use madops_base::record::{invalid, not_found, one, text};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::businesses::{
    BUSINESS_KIND, Business, BusinessState, USE_KIND, Users, business_id_of, business_of, business_out, ensure_business, find_business, stored_business_of, switch_use,
    users_of, write_business,
};
use crate::schemas::{country_code, id, page_input, postal_address, sending_business};
use crate::scope::{Scope, db_of, log_object, page_of, scope_of, sub_of};

const SETTINGS: Permission = Permission { module: "conversations", action: RoleAction::ManageSettings };
const VIEW: Permission = Permission { module: "conversations", action: RoleAction::View };
const PROFILE: &str = "clients.get";

fn address() -> Value {
    json!({ "lines": ["1 Harbor Street"], "city": "Washington", "region": "DC", "postalCode": "20001", "country": "US" })
}

fn legal() -> Vec<(&'static str, z::Schema)> {
    vec![
        ("name", z::string().trim().min(1)),
        ("companyNumber", z::string().trim().min(1).optional()),
        ("taxId", z::string().trim().min(1).optional()),
        ("country", country_code()),
        ("postalAddress", postal_address()),
    ]
}

fn no_legal_id() -> Error {
    invalid("companyNumber", "A Sending business needs a company number or a tax id: give one of them.").into()
}

fn str_of<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

async fn profile_address(ctx: &Ctx, sub_account_id: &str) -> Result<Option<Value>, Error> {
    let CallResult::Ok { data, .. } = ctx.tools().call(PROFILE, json!({ "id": sub_account_id })).await? else { return Ok(None) };
    let Some(address) = data.get("address").filter(|a| madops_base::js::truthy(a)).and_then(Value::as_object) else { return Ok(None) };
    let mut given = address.clone();
    given.insert("region".to_owned(), address.get("region").filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null));
    given.insert("postalCode".to_owned(), address.get("postalCode").filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null));
    Ok(postal_address().parse(&Value::Object(given)).ok())
}

async fn with_profile_address(ctx: &Ctx, b: Business) -> Result<Business, Error> {
    if b.state.postal_address.is_some() {
        return Ok(b);
    }
    let Some(address) = profile_address(ctx, &b.home_sub_account_id).await? else { return Ok(b) };
    let mut out = b;
    if out.state.country.is_none() {
        out.state.country = address.get("country").and_then(Value::as_str).map(str::to_owned);
    }
    out.state.postal_address = Some(address);
    Ok(out)
}

async fn users(db: &madops_base::db::Db, scope: &Scope, id: &str) -> Result<Users, Error> {
    Ok(users_of(db, scope).await?.get(id).cloned().unwrap_or_default())
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx.tenant);
    let using = users_of(db, &scope).await?;
    let mut all: Vec<(Business, Users)> = Vec::new();
    for (id, subs) in using {
        let Some(first) = subs.sub_account_ids.first().cloned() else { continue };
        let business = match find_business(db, &scope.account_id, &id, false).await? {
            Some(b) => b,
            None => business_of(db, &scope.account_id, &first).await?,
        };
        all.push((business, subs));
    }
    let page = page_of(all.len(), &input);
    let mut out = Vec::new();
    for (business, subs) in all.drain(page.start..page.end) {
        out.push(business_out(&with_profile_address(&ctx, business).await?, &subs));
    }
    Ok(json!({ "sendingBusinesses": out, "cursor": page.cursor }))
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = sub_of(&ctx.tenant)?;
    if input.get("companyNumber").is_none() && input.get("taxId").is_none() {
        return Err(no_legal_id());
    }
    let before = stored_business_of(db, &place.account_id, &place.sub_account_id).await?;
    if before.state.set_up {
        return Err(invalid("name", format!("This Sub-account's Sending business, {}, is already set up; change it with sending-businesses.update.", before.state.name)).into());
    }
    let next = BusinessState {
        name: str_of(&input, "name").unwrap_or_default().to_owned(),
        set_up: true,
        company_number: str_of(&input, "companyNumber").map(str::to_owned),
        tax_id: str_of(&input, "taxId").map(str::to_owned),
        country: str_of(&input, "country").map(str::to_owned),
        postal_address: input.get("postalAddress").cloned(),
    };
    let version = write_business(db, &place.account_id, &before.id, &next).await?;
    log_object(&ctx, BUSINESS_KIND, &before.id, Some((&before.state.to_json(), before.version)), (&next.to_json(), version), None);
    let after = Business { state: next, version, ..before.clone() };
    Ok(business_out(&after, &users(db, &place.scope(), &before.id).await?))
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx.tenant);
    let id = match str_of(&input, "id") {
        Some(id) => {
            if !users_of(db, &scope).await?.contains_key(id) {
                return Err(not_found().into());
            }
            id.to_owned()
        }
        None => match &scope.sub_account_id {
            None => return Err(invalid("id", "Name the Sending business to change: at Account scope there is no Sub-account to take it from.").into()),
            Some(sub) => business_id_of(db, &scope.account_id, sub).await?,
        },
    };
    ensure_business(db, &id).await?;
    let Some(before) = find_business(db, &scope.account_id, &id, true).await? else { return Err(not_found().into()) };
    if let Some(version) = input.get("version").and_then(Value::as_f64) {
        if version != before.version as f64 {
            return Err(invalid(
                "version",
                format!("The Sending business changed since version {} (it is at version {}); read it again.", madops_base::json::js_number(version), before.version),
            )
            .into());
        }
    }
    let mut next = before.state.clone();
    if let Some(name) = str_of(&input, "name") {
        next.name = name.to_owned();
    }
    if let Some(given) = input.get("companyNumber") {
        next.company_number = given.as_str().map(str::to_owned);
    }
    if let Some(given) = input.get("taxId") {
        next.tax_id = given.as_str().map(str::to_owned);
    }
    if let Some(country) = str_of(&input, "country") {
        next.country = Some(country.to_owned());
    }
    if let Some(address) = input.get("postalAddress") {
        next.postal_address = Some(address.clone());
    }
    if next.set_up && next.company_number.is_none() && next.tax_id.is_none() {
        return Err(no_legal_id());
    }
    if same_value(&before.state.to_json(), &next.to_json()) {
        return Ok(kept(&ctx, business_out(&before, &users(db, &scope, &id).await?)));
    }
    let version = write_business(db, &scope.account_id, &id, &next).await?;
    log_object(&ctx, BUSINESS_KIND, &id, Some((&before.state.to_json(), before.version)), (&next.to_json(), version), None);
    let after = Business { state: next, version, ..before };
    Ok(business_out(&after, &users(db, &scope, &id).await?))
}

async fn share(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx.tenant);
    let id = str_of(&input, "id").unwrap_or_default().to_owned();
    let sub_account_id = str_of(&input, "subAccountId").unwrap_or_default().to_owned();
    let using = users_of(db, &scope).await?;
    if !using.contains_key(&id) {
        return Err(not_found().into());
    }
    if one(db, "SELECT id FROM sub_accounts WHERE id = $1 AND account_id = $2", &[text(&sub_account_id), text(&scope.account_id)]).await?.is_none() {
        return Err(not_found().into());
    }
    let target = find_business(db, &scope.account_id, &id, false).await?;
    let current_id = business_id_of(db, &scope.account_id, &sub_account_id).await?;
    if let Some(target) = target.as_ref().filter(|_| current_id == id) {
        return Ok(kept(&ctx, business_out(target, &users(db, &scope, &id).await?)));
    }
    let own = business_of(db, &scope.account_id, &sub_account_id).await?;
    let same_entity = target.as_ref().is_some_and(|t| {
        t.state.set_up
            && ((t.state.company_number.is_some() && t.state.company_number == own.state.company_number) || (t.state.tax_id.is_some() && t.state.tax_id == own.state.tax_id))
    });
    let Some(target) = target.filter(|_| same_entity) else {
        return Err(invalid(
            "subAccountId",
            "Sub-accounts share a Sending business only when they are the same legal entity: set up the Sub-account’s own Sending business with the same company number or tax id first.",
        )
        .into());
    };
    let version_before = one(db, "SELECT version FROM sending_business_uses WHERE sub_account_id = $1 AND account_id = $2 FOR UPDATE", &[text(&sub_account_id), text(&scope.account_id)])
        .await?
        .map(|r| r.i64("version").unwrap_or(0));
    let version = switch_use(db, &scope.account_id, &sub_account_id, &id).await?;
    let before = match version_before {
        None => (json!({ "sendingBusinessId": sub_account_id }), 0),
        Some(v) => (json!({ "sendingBusinessId": current_id }), v),
    };
    log_object(&ctx, USE_KIND, &sub_account_id, Some((&before.0, before.1)), (&json!({ "sendingBusinessId": id }), version), Some(Some(&sub_account_id)));
    Ok(business_out(&target, &users(db, &scope, &id).await?))
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "sending-businesses.list",
            title: "Read the Sending businesses",
            description: "The Sending business the session’s Sub-account sends under (its own, a draft until it is set up, or one it shares), or at Account scope every one its Sub-accounts send under. One with no postal address of its own (a draft) answers its Sub-account’s Business profile address and country. One of a Sub-account in the trash stays listed until its purge; trashedSubAccountIds names those of its Sub-accounts that are in the trash.",
            input: page_input(),
            output: z::object([("sendingBusinesses", z::array(sending_business())), ("cursor", z::string().nullable())]),
            scope: ToolScope::Either,
            action_class: ActionClass::Read,
            undo: UndoRule::none("Reads change nothing."),
            permission: VIEW,
            principals: PRINCIPALS.to_vec(),
            copy: configuration(),
            includes: vec![PROFILE],
            examples: vec![json!({}), json!({ "limit": 20 })],
            handler: handler(list),
            ..Tool::default()
        },
        Tool {
            name: "sending-businesses.create",
            title: "Set up the Sending business",
            description: "Sets up the session’s Sub-account’s Sending business with its legal details: the legal name, a company number or tax id, the country it is registered in and its postal address. It keeps its id, so consent stays with it. Undo makes it a draft again.",
            input: z::object(legal()),
            output: sending_business(),
            scope: ToolScope::SubAccount,
            tables: vec!["sending_businesses"],
            action_class: ActionClass::Reversible,
            undo: UndoRule::by(UNDO_TOOL),
            permission: SETTINGS,
            principals: PRINCIPALS.to_vec(),
            copy: configuration(),
            examples: vec![json!({ "name": "Acme Ltd", "companyNumber": "US-0001", "country": "US", "postalAddress": address() })],
            handler: handler(create),
            ..Tool::default()
        },
        Tool {
            name: "sending-businesses.update",
            title: "Change a Sending business",
            description: "Changes a Sending business’s legal details. Without an id, the session’s Sub-account’s. Give the version you saw to refuse a newer save. It can be undone.",
            input: z::object([
                ("id", id().optional()),
                ("version", z::big_whole_number().optional()),
                ("name", z::string().trim().min(1).optional()),
                ("companyNumber", z::string().trim().min(1).nullable().optional()),
                ("taxId", z::string().trim().min(1).nullable().optional()),
                ("country", country_code().optional()),
                ("postalAddress", postal_address().optional()),
            ]),
            output: sending_business(),
            scope: ToolScope::Either,
            tables: vec!["sending_businesses"],
            action_class: ActionClass::Reversible,
            undo: UndoRule::by(UNDO_TOOL),
            permission: SETTINGS,
            principals: PRINCIPALS.to_vec(),
            copy: configuration(),
            examples: vec![
                json!({ "postalAddress": address() }),
                json!({ "name": "Acme Holdings Ltd" }),
                json!({ "country": "GB" }),
                json!({ "country": "US" }),
                json!({ "id": EXAMPLE_ID, "country": "GB" }),
            ],
            handler: handler(update),
            ..Tool::default()
        },
        Tool {
            name: "sending-businesses.share",
            title: "Share a Sending business",
            description: "At Account scope: makes a Sub-account send under this Sending business, with its consent and suppression. The Sub-account takes what it kept with the one it sent under along (every opt-out among it), and does again when the share is undone. Only Sub-accounts of the same legal entity share one: the Sub-account’s own Sending business must hold the same company number or tax id. It can be undone.",
            input: z::object([("id", id()), ("subAccountId", id())]),
            output: sending_business(),
            scope: ToolScope::Account,
            tables: vec!["sending_business_uses", "consent_entries"],
            action_class: ActionClass::Reversible,
            undo: UndoRule::by(UNDO_TOOL),
            permission: SETTINGS,
            principals: PRINCIPALS.to_vec(),
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID, "subAccountId": EXAMPLE_ID })],
            handler: handler(share),
            ..Tool::default()
        },
    ]
}
