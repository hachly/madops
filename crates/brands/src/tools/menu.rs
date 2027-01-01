// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::permission::ModuleSwitches;
use madops_base::record::{EXAMPLE_ID, Place, RecordUndoTarget, Restored, db_of, derived_id, forbidden, invalid, json_object, may_do_all, one};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::url::Url;
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::deps::hosts;
use crate::shapes::{MODULES, PRINCIPALS, brand_tool, defaults, id, menu, menu_item};
use crate::store::{BRANDS_BY_ACCOUNT, MENU_KIND, load_brand, look_here, require_account_scope};
use crate::tools::brands::text;

#[derive(PartialEq)]
struct MenuState {
    brand_id: String,
    client_plan_id: Option<String>,
    items: Value,
    allow_ids: bool,
}

impl MenuState {
    fn to_value(&self) -> Value {
        let mut out = Map::new();
        out.insert("brandId".into(), json!(self.brand_id));
        out.insert("clientPlanId".into(), json!(self.client_plan_id));
        out.insert("items".into(), self.items.clone());
        out.insert("allowIds".into(), json!(self.allow_ids));
        Value::Object(out)
    }
}

struct LoadedMenu {
    id: Option<String>,
    state: MenuState,
    version: i64,
}

pub fn default_items() -> Value {
    Value::Array(MODULES.iter().map(|(key, label)| json!({ "key": key, "label": label, "hidden": false })).collect())
}

fn menu_id(account_id: &str, brand_id: &str, client_plan_id: Option<&str>) -> String {
    derived_id(&["brand-menu", account_id, brand_id, client_plan_id.unwrap_or("")])
}

async fn load_menu(db: &Db, brand_id: &str, client_plan_id: Option<&str>, lock: bool) -> Result<LoadedMenu, Error> {
    let sql = format!(
        "SELECT id, items, allow_ids, version::text AS version FROM brand_menus
      WHERE account_id = tenancy.account_id() AND brand_id = $1 AND client_plan_id IS NOT DISTINCT FROM $2 {}",
        if lock { "FOR UPDATE" } else { "" }
    );
    let row = one(db, &sql, &[Param::from(brand_id), Param::from(client_plan_id)]).await?;
    let state = |items: Value, allow_ids: bool| MenuState { brand_id: brand_id.to_owned(), client_plan_id: client_plan_id.map(str::to_owned), items, allow_ids };
    Ok(match row {
        None => LoadedMenu { id: None, state: state(if client_plan_id.is_none() { default_items() } else { json!([]) }, false), version: 0 },
        Some(row) => LoadedMenu { id: row.str("id"), state: state(row.value("items"), row.bool("allow_ids") == Some(true)), version: row.i64("version").unwrap_or(0) },
    })
}

async fn write_menu(db: &Db, id: &str, s: &MenuState) -> Result<i64, Error> {
    let row = one(
        db,
        "INSERT INTO brand_menus (account_id, id, brand_id, client_plan_id, items, allow_ids) VALUES (tenancy.account_id(), $1, $2, $3, $4, $5)
     ON CONFLICT (account_id, id) DO UPDATE SET items = EXCLUDED.items, allow_ids = EXCLUDED.allow_ids, version = brand_menus.version + 1
     RETURNING version::text AS version",
        &[Param::from(id), Param::from(s.brand_id.as_str()), Param::from(s.client_plan_id.as_deref()), Param::json(&s.items), Param::from(s.allow_ids)],
    )
    .await?;
    Ok(row.and_then(|r| r.i64("version")).unwrap_or(1))
}

pub struct MenuUndo;

#[async_trait]
impl RecordUndoTarget for MenuUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some(("brands".to_owned(), RoleAction::ManageSettings))
    }

    async fn lock_version(&self, db: &Db, _place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version::text AS version FROM brand_menus WHERE account_id = tenancy.account_id() AND id = $1 FOR UPDATE", &[Param::from(id)]).await?;
        Ok(row.and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, _place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if state.is_null() {
            let row = one(
                db,
                "UPDATE brand_menus SET items = CASE WHEN client_plan_id IS NULL THEN $2::jsonb ELSE '[]'::jsonb END, allow_ids = false, version = version + 1
          WHERE account_id = tenancy.account_id() AND id = $1 RETURNING version::text AS version",
                &[Param::from(id), Param::json(&default_items())],
            )
            .await?;
            return Ok(Restored { version: row.and_then(|r| r.i64("version")).unwrap_or(0), ..Restored::default() });
        }
        let s = MenuState {
            brand_id: text(state, "brandId").unwrap_or_default(),
            client_plan_id: text(state, "clientPlanId"),
            items: state.get("items").cloned().unwrap_or(Value::Null),
            allow_ids: state.get("allowIds").and_then(Value::as_bool).unwrap_or(false),
        };
        Ok(Restored { version: write_menu(db, id, &s).await?, ..Restored::default() })
    }
}

fn opened(url: &str, pass_ids: bool, allow_ids: bool, user_id: Option<&str>, sub_account_id: &str) -> Result<String, Error> {
    let Some(user_id) = user_id.filter(|_| pass_ids && allow_ids) else { return Ok(url.to_owned()) };
    let mut target = Url::parse(url).map_err(|_| Error::other("Invalid URL"))?;
    let mut pairs: Vec<(String, String)> = target.query_pairs().into_owned().collect();
    for (name, value) in [("userId", user_id), ("subAccountId", sub_account_id)] {
        match pairs.iter().position(|(n, _)| n == name) {
            Some(first) => {
                pairs[first].1 = value.to_owned();
                let mut at = 0;
                pairs.retain(|(n, _)| {
                    let keep = n != name || at == first;
                    at += 1;
                    keep
                });
            }
            None => pairs.push((name.to_owned(), value.to_owned())),
        }
    }
    target.query_pairs_mut().clear().extend_pairs(pairs);
    Ok(target.to_string())
}

fn is_module(key: &str) -> bool {
    MODULES.iter().any(|(k, _)| *k == key)
}

async fn plan_and_switches(ctx: &Ctx, db: &Db, sub: &str) -> Result<(Option<String>, HashSet<String>), Error> {
    let plan = one(db, "SELECT public.running_client_plan(tenancy.account_id(), $1)::text AS id", &[Param::from(sub)]).await?.and_then(|r| r.str("id"));
    let off = match ctx.services.seams().find::<dyn ModuleSwitches>() {
        Some(switches) => switches.off(&ctx.tenant).await?.into_iter().collect(),
        None => HashSet::new(),
    };
    Ok((plan, off))
}

fn acting_user_of(ctx: &Ctx) -> Option<String> {
    let principal = &ctx.tenant.principal;
    if principal.kind == PrincipalKind::User {
        return Some(principal.id.clone());
    }
    principal.on_behalf_of.clone()
}

fn field<'a>(item: &'a Value, key: &str) -> Option<&'a Value> {
    item.get(key)
}

fn get() -> Tool {
    brand_tool(Tool {
        name: "brands.menu.get",
        title: "Read a Brand's menu",
        description: "At Account scope with a brandId (and optionally a Client plan), the menu as set. From a Sub-account session, the caller's own menu there (a brandId may name only its own Brand): the Brand's items then its Client plan's, in order, without hidden items, modules switched off or modules the caller has no right in, each link's url as it opens.",
        input: z::object([("brandId", id().optional()), ("clientPlanId", id().optional())]),
        output: menu(),
        scope: ToolScope::Either,
        principals: PRINCIPALS.to_vec(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "brands", action: RoleAction::View },
        caller_own: true,
        examples: vec![json!({ "brandId": EXAMPLE_ID }), json!({})],
        handler: handler(|input, ctx| async move {
            let hosts = hosts(&ctx)?;
            let db = db_of(&ctx)?;
            let sub = ctx.tenant.sub_account_id.clone();
            let asked_brand = text(&input, "brandId");
            if (sub.is_none() || asked_brand.is_some()) && !ctx.services.may_do("brands", RoleAction::View).await? {
                return Err(forbidden("Your Role does not allow you to see Brands.", None).into());
            }
            let Some(sub) = sub else {
                let Some(brand_id) = asked_brand else {
                    return Err(invalid("brandId", "Name the Brand whose menu to read, or read your own menu from a Sub-account.").into());
                };
                let plan = text(&input, "clientPlanId");
                let brand = load_brand(db, &hosts, &brand_id, false).await?;
                let menu = load_menu(db, &brand_id, plan.as_deref(), false).await?;
                return Ok(json!({ "brandId": brand.id, "clientPlanId": plan, "items": menu.state.items, "allowIds": menu.state.allow_ids, "layout": brand.state.layout }));
            };
            let (brand_id, brand) = look_here(db, &hosts, Some(&sub), None).await?;
            let own = load_menu(db, &brand.id, None, false).await?;
            let (client_plan_id, off) = plan_and_switches(&ctx, db, &sub).await?;
            let plan_items = match &client_plan_id {
                None => Vec::new(),
                Some(plan) => load_menu(db, &brand.id, Some(plan), false).await?.state.items.as_array().cloned().unwrap_or_default(),
            };
            let place = Place::new(sub.clone(), ctx.tenant.account_id.clone());
            let user_id = acting_user_of(&ctx);
            let words = brand.state.words.get(&brand.state.default_locale).cloned().unwrap_or_else(|| json!({}));
            let key_of = |item: &Value| field(item, "key").and_then(Value::as_str).unwrap_or_default().to_owned();
            let listed: Vec<Value> = own
                .state
                .items
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .chain(plan_items)
                .filter(|shown| field(shown, "hidden").and_then(Value::as_bool) != Some(true) && !off.contains(&key_of(shown)))
                .collect();
            let mut asked: Vec<String> = Vec::new();
            for shown in &listed {
                let key = key_of(shown);
                if is_module(&key) && key != "dashboard" && !asked.contains(&key) {
                    asked.push(key);
                }
            }
            let rights: Vec<(String, RoleAction)> = asked.iter().map(String::as_str).chain(["orders"]).map(|module| (module.to_owned(), RoleAction::View)).collect();
            let answers = may_do_all(&ctx, &place, &rights).await?;
            let mut sees: HashSet<&str> = rights.iter().zip(answers.iter()).filter(|(_, yes)| **yes).map(|((module, _), _)| module.as_str()).collect();
            if sees.contains("orders") {
                sees.insert("payments");
            }
            let mut items: Vec<Value> = Vec::new();
            for shown in listed {
                let key = key_of(&shown);
                if is_module(&key) && key != "dashboard" && !sees.contains(key.as_str()) {
                    continue;
                }
                let mut item = shown;
                let word = words.get(format!("module.{key}")).cloned();
                let original = MODULES.iter().find(|(k, _)| *k == key).map(|(_, label)| *label);
                if let Some(word) = word {
                    if original.is_some() && original == field(&item, "label").and_then(Value::as_str) {
                        item["label"] = word;
                    }
                }
                if let Some(Value::Object(link)) = field(&item, "link").cloned() {
                    let url = link.get("url").and_then(Value::as_str).unwrap_or_default();
                    let pass_ids = link.get("passIds").and_then(Value::as_bool) == Some(true);
                    let mut link = link.clone();
                    link.insert("url".into(), json!(opened(url, pass_ids, own.state.allow_ids, user_id.as_deref(), &sub)?));
                    item["link"] = Value::Object(link);
                }
                items.push(item);
            }
            Ok(json!({ "brandId": brand_id, "clientPlanId": client_plan_id, "items": items, "allowIds": own.state.allow_ids, "layout": brand.state.layout }))
        }),
        ..defaults()
    })
}

fn https_link(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| u.scheme() == "https")
}

fn update() -> Tool {
    brand_tool(Tool {
        name: "brands.menu.update",
        for_agencies: true,
        title: "Change a Brand's menu",
        description: "Replaces the menu's items, in order: module pages by key, renamed, hidden or moved, and custom links (https only). A Client plan's menu adds its items after the Brand's. allowIds is the Admin's switch that lets links pass the User's and Sub-account's ids; it is off by default. Hiding an item changes no rights.",
        input: z::object([("brandId", id()), ("clientPlanId", id().optional()), ("items", z::array(menu_item())), ("allowIds", z::boolean().optional())]),
        output: menu(),
        tables: vec!["brand_menus"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "brands", action: RoleAction::ManageSettings },
        examples: vec![json!({ "brandId": EXAMPLE_ID, "items": [{ "key": "contacts", "label": "Clients", "hidden": false }] })],
        handler: handler(|input, ctx| async move {
            require_account_scope(&ctx, BRANDS_BY_ACCOUNT)?;
            let hosts = hosts(&ctx)?;
            let db = db_of(&ctx)?;
            let brand_id = text(&input, "brandId").unwrap_or_default();
            let brand = load_brand(db, &hosts, &brand_id, false).await?;
            let items = input.get("items").cloned().unwrap_or_else(|| json!([]));
            let mut seen: HashSet<String> = HashSet::new();
            for (n, item) in items.as_array().map(Vec::as_slice).unwrap_or_default().iter().enumerate() {
                let key = field(item, "key").and_then(Value::as_str).unwrap_or_default().to_owned();
                if seen.contains(&key) {
                    return Err(invalid(format!("items.{n}.key"), format!("The menu already has an item \"{key}\".")).into());
                }
                seen.insert(key.clone());
                if let Some(link) = field(item, "link") {
                    if !https_link(link.get("url").and_then(Value::as_str).unwrap_or_default()) {
                        return Err(invalid(format!("items.{n}.link.url"), "Custom links must use https, such as https://learn.example.com.").into());
                    }
                } else if !is_module(&key) {
                    return Err(invalid(format!("items.{n}.key"), format!("\"{key}\" is not a module; a custom item needs a link.")).into());
                }
            }
            let client_plan_id = text(&input, "clientPlanId");
            let before = load_menu(db, &brand_id, client_plan_id.as_deref(), true).await?;
            let next = MenuState {
                brand_id: brand_id.clone(),
                client_plan_id: client_plan_id.clone(),
                items,
                allow_ids: input.get("allowIds").and_then(Value::as_bool).unwrap_or(before.state.allow_ids),
            };
            let was = &before.state;
            if was == &next {
                return Ok(kept(&ctx, json!({ "brandId": brand_id, "clientPlanId": client_plan_id, "items": was.items, "allowIds": was.allow_ids, "layout": brand.state.layout })));
            }
            let id = before.id.clone().unwrap_or_else(|| menu_id(&ctx.tenant.account_id, &brand_id, client_plan_id.as_deref()));
            let version = write_menu(db, &id, &next).await?;
            let stored = before.id.is_some();
            ctx.activity.change(ChangeLine::new(
                MENU_KIND,
                id,
                stored.then(|| json_object(&was.to_value())),
                Some(json_object(&next.to_value())),
                stored.then_some(before.version),
                version,
            ));
            Ok(json!({ "brandId": brand_id, "clientPlanId": client_plan_id, "items": next.items, "allowIds": next.allow_ids, "layout": brand.state.layout }))
        }),
        ..defaults()
    })
}

pub fn menu_tools() -> Vec<Tool> {
    vec![get(), update()]
}
