// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::Platform;
use madops_base::context::{Ctx, kept};
use madops_base::db::Param;
use madops_base::error::{Error, ErrorCode};
use madops_base::json::js_ordered;
use madops_base::kit::uuidv7;
use madops_base::record::{ACCOUNT_PLAN_LIMIT, EXAMPLE_ID, db_of, invalid, not_found, one, require_account_plan_feature};
use madops_base::shared::css::app_css_problem;
use madops_base::shared::js;
use madops_base::shared::links::neutral_portal_host;
use madops_base::shared::product_name;
use madops_base::shared::system_emails::SystemEmailOverrides;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolScope, VisitorEntry, handler};
use madops_base::z::{self};
use serde_json::{Map, Value, json};

use crate::deps::{BrandHosts, hosts, platform_of};
use crate::domain_store::drop_domains_of;
use crate::shapes::{LAYOUTS, PRINCIPALS, STAFF, brand, brand_tool, brand_values, defaults, id, locale, message_keys, theme};
use crate::store::{
    BRANDS_BY_ACCOUNT, BrandRow, BrandState, brand_image_link, brand_out, brands_out, default_colours, default_layout, domains_of, insert_brand, list_brands, load_brand, log_brand,
    look_here, name_taken, neutral_host_for, remove_brand, require_account_scope, unchanged_brand, write_brand,
};

pub async fn change_brand<F>(ctx: &Ctx, hosts: &BrandHosts, id: &str, change: F) -> Result<Value, Error>
where
    F: FnOnce(&BrandRow) -> BrandState,
{
    let db = db_of(ctx)?;
    let before = load_brand(db, hosts, id, true).await?;
    let next = change(&before);
    if unchanged_brand(&before.state, &next) {
        return Ok(kept(ctx, brand_out(db, hosts, &ctx.tenant.account_id, &before).await?));
    }
    let version = write_brand(db, id, &next).await?;
    log_brand(ctx, id, Some((&before.state, before.version)), (Some(&next), version));
    brand_out(db, hosts, &ctx.tenant.account_id, &load_brand(db, hosts, id, false).await?).await
}

pub fn text(input: &Value, key: &str) -> Option<String> {
    input.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn manage() -> Permission {
    Permission { module: "brands", action: RoleAction::ManageSettings }
}

fn view() -> Permission {
    Permission { module: "brands", action: RoleAction::View }
}

fn with_values(mut fields: Vec<(&'static str, z::Schema)>) -> z::Schema {
    fields.extend(brand_values());
    z::object(fields)
}

fn https_setting(value: Option<&str>) -> Option<String> {
    let text = js::trim(value.unwrap_or_default());
    let parsed = madops_base::front::start::whatwg_url(text)?;
    (parsed.protocol == "https:" && js::len16(text) <= 2000).then(|| text.to_owned())
}

struct InstallLinks {
    terms_url: Option<String>,
    privacy_url: Option<String>,
}

fn install_links(platform: &Platform) -> InstallLinks {
    InstallLinks { terms_url: https_setting(platform.env("MADOS_TERMS_URL")), privacy_url: https_setting(platform.env("MADOS_PRIVACY_URL")) }
}

fn create() -> Tool {
    brand_tool(Tool {
        name: "brands.create",
        for_agencies: true,
        title: "Add a Brand",
        description: "Adds a Brand to the Account, with its own name, logo, favicon, colours, language, help link and links to its terms of service and privacy policy (https), which the sign-up page on its host shows. It answers on a neutral host that never shows our name until an app domain of its own is verified. The Account's team, console and Wallet stay shared across its Brands. Another Brand needs a Plan with every Brand feature (Agency): on another it is refused, naming the Plan.",
        input: with_values(vec![("name", z::string().trim().min(1))]),
        output: brand(),
        tables: vec!["brands", "brand_settings"],
        action_class: ActionClass::Reversible,
        permission: manage(),
        includes: vec![ACCOUNT_PLAN_LIMIT],
        examples: vec![json!({ "name": "Bay" }), json!({ "name": "Bay Studio", "colours": { "primary": "#0a5c8a", "accent": "#f2b705" }, "defaultLocale": "en-GB" })],
        handler: handler(|input, ctx| async move {
            require_account_scope(&ctx, BRANDS_BY_ACCOUNT)?;
            require_account_plan_feature(&ctx, "branding", "name").await?;
            let hosts = hosts(&ctx)?;
            let db = db_of(&ctx)?;
            let name = text(&input, "name").unwrap_or_default();
            if name_taken(db, &name, None).await? {
                return Err(invalid("name", format!("Another Brand of the Account is already named {name}.")).into());
            }
            let id = uuidv7();
            let state = BrandState {
                is_default: false,
                logo: input.get("logo").cloned().unwrap_or(Value::Null),
                favicon: input.get("favicon").cloned().unwrap_or(Value::Null),
                colours: input.get("colours").cloned().unwrap_or_else(default_colours),
                default_locale: text(&input, "defaultLocale").unwrap_or_else(|| "en".to_owned()),
                help_url: text(&input, "helpUrl"),
                terms_url: text(&input, "termsUrl"),
                privacy_url: text(&input, "privacyUrl"),
                neutral_host: neutral_host_for(&hosts.neutral_domain, &id, &name),
                link_host: None,
                email_domain: None,
                email_from_name: None,
                layout: default_layout(),
                payment_account_id: None,
                css: String::new(),
                words: json!({}),
                system_emails: SystemEmailOverrides::default(),
                name,
            };
            let version = insert_brand(db, &id, &state).await?;
            log_brand(&ctx, &id, None, (Some(&state), version));
            brand_out(db, &hosts, &ctx.tenant.account_id, &load_brand(db, &hosts, &id, false).await?).await
        }),
        ..defaults()
    })
}

fn update() -> Tool {
    brand_tool(Tool {
        name: "brands.update",
        for_agencies: true,
        title: "Change a Brand's look",
        description: "Changes a Brand's name, logo, favicon, colours, default language, help link, or its links to its terms of service and privacy policy (https addresses; null takes one away), which the sign-up page on the Brand's host shows where whoever signs up agrees to both. Everything a Sub-account of the Brand shows follows at once. Only Account staff change Brands.",
        input: with_values(vec![("id", id()), ("name", z::string().trim().min(1).optional())]),
        output: brand(),
        tables: vec!["brands", "brand_settings"],
        action_class: ActionClass::Reversible,
        permission: manage(),
        examples: vec![
            json!({ "id": EXAMPLE_ID, "name": "Bay Studio" }),
            json!({ "id": EXAMPLE_ID, "colours": { "primary": "#aa0000" } }),
            json!({ "id": EXAMPLE_ID, "termsUrl": "https://baystudio.example/terms", "privacyUrl": "https://baystudio.example/privacy" }),
        ],
        handler: handler(|input, ctx| async move {
            require_account_scope(&ctx, BRANDS_BY_ACCOUNT)?;
            let hosts = hosts(&ctx)?;
            let db = db_of(&ctx)?;
            let brand_id = text(&input, "id").unwrap_or_default();
            if let Some(name) = text(&input, "name") {
                if name_taken(db, &name, Some(&brand_id)).await? {
                    return Err(invalid("name", format!("Another Brand of the Account is already named {name}.")).into());
                }
            }
            change_brand(&ctx, &hosts, &brand_id, |b| {
                let mut s = b.state.clone();
                if let Some(name) = text(&input, "name") {
                    s.name = name;
                }
                if let Some(logo) = input.get("logo") {
                    s.logo = logo.clone();
                }
                if let Some(favicon) = input.get("favicon") {
                    s.favicon = favicon.clone();
                }
                if let Some(colours) = input.get("colours") {
                    s.colours = colours.clone();
                }
                if let Some(locale) = text(&input, "defaultLocale") {
                    s.default_locale = locale;
                }
                if input.get("helpUrl").is_some() {
                    s.help_url = text(&input, "helpUrl");
                }
                if input.get("termsUrl").is_some() {
                    s.terms_url = text(&input, "termsUrl");
                }
                if input.get("privacyUrl").is_some() {
                    s.privacy_url = text(&input, "privacyUrl");
                }
                s
            })
            .await
        }),
        ..defaults()
    })
}

fn remove() -> Tool {
    brand_tool(Tool {
        name: "brands.delete",
        for_agencies: true,
        title: "Delete a Brand",
        description: "Deletes a Brand that holds no Sub-accounts; move each one to another Brand first. One in the trash still holds it, and the refusal names it so: restore it to move it, or delete the Brand once it is purged. The default Brand cannot be deleted. Undo brings it back with its settings.",
        input: z::object([("id", id())]),
        output: brand(),
        tables: vec!["brands", "brand_settings", "brand_domains"],
        action_class: ActionClass::Reversible,
        permission: manage(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(|input, ctx| async move {
            require_account_scope(&ctx, BRANDS_BY_ACCOUNT)?;
            let hosts = hosts(&ctx)?;
            let db = db_of(&ctx)?;
            let brand_id = text(&input, "id").unwrap_or_default();
            let before = load_brand(db, &hosts, &brand_id, true).await?;
            if before.state.is_default {
                return Err(invalid("id", format!("{} is the Account's default Brand, so it cannot be deleted.", before.state.name)).into());
            }
            let mut out = brand_out(db, &hosts, &ctx.tenant.account_id, &before).await?;
            drop_domains_of(&ctx, db, &brand_id).await?;
            let version = remove_brand(db, &brand_id, "id").await?;
            log_brand(&ctx, &brand_id, Some((&before.state, before.version)), (None, version));
            out["domains"] = json!([]);
            Ok(out)
        }),
        ..defaults()
    })
}

fn list() -> Tool {
    let mut principals = STAFF.to_vec();
    principals.extend([PrincipalKind::Visitor, PrincipalKind::Provider]);
    brand_tool(Tool {
        name: "brands.list",
        title: "List the Account's Brands",
        description: "Every Brand of the Account, the default first, with its hosts, domains, look (its scoped CSS and its own words for the interface included) and Sub-accounts. Only Account staff list Brands.",
        input: z::object([]),
        output: z::object([("brands", z::array(brand()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        principals,
        permission: view(),
        examples: vec![json!({})],
        handler: handler(|_input, ctx| async move {
            let hosts = hosts(&ctx)?;
            let db = db_of(&ctx)?;
            let visitor = ctx.tenant.principal.kind == PrincipalKind::Visitor;
            if visitor && ctx.via.is_empty() {
                return Err(not_found().into());
            }
            let mut brands = list_brands(db, &hosts).await?;
            if visitor {
                brands.retain(|b| Some(&b.id) == ctx.tenant.brand_id.as_ref());
            }
            Ok(json!({ "brands": brands_out(db, &hosts, &ctx.tenant.account_id, &brands).await? }))
        }),
        ..defaults()
    })
}

fn layout_set() -> Tool {
    brand_tool(Tool {
        name: "brands.layout.set",
        for_agencies: true,
        title: "Pick a Brand's navigation layout",
        description: "The menu's layout for every Sub-account of the Brand: on the side or along the top, and whether it starts collapsed. Each User may still collapse it for themselves.",
        input: z::object([("brandId", id()), ("kind", z::string()), ("collapsed", z::boolean().optional())]),
        output: brand(),
        tables: vec!["brand_settings"],
        action_class: ActionClass::Reversible,
        permission: manage(),
        examples: vec![json!({ "brandId": EXAMPLE_ID, "kind": "top" })],
        handler: handler(|input, ctx| async move {
            let kind = text(&input, "kind").unwrap_or_default();
            if !LAYOUTS.contains(&kind.as_str()) {
                return Err(invalid("kind", format!("There is no layout \"{kind}\"; choose {}.", LAYOUTS.join(" or "))).into());
            }
            let hosts = hosts(&ctx)?;
            let brand_id = text(&input, "brandId").unwrap_or_default();
            change_brand(&ctx, &hosts, &brand_id, |b| {
                let mut layout = Map::new();
                layout.insert("kind".into(), json!(kind));
                if let Some(collapsed) = input.get("collapsed").cloned().or_else(|| b.state.layout.get("collapsed").cloned()) {
                    layout.insert("collapsed".into(), collapsed);
                }
                BrandState { layout: Value::Object(layout), ..b.state.clone() }
            })
            .await
        }),
        ..defaults()
    })
}

fn payment_account_set() -> Tool {
    brand_tool(Tool {
        name: "brands.payment-account.set",
        for_agencies: true,
        title: "Choose a Brand's Payment account",
        description: "The Payment account of the Account's own that the Brand sells Client plans, resold products and Sub-account Wallet top-ups through. It must be able to take payments.",
        input: z::object([("brandId", id()), ("paymentAccountId", id())]),
        output: brand(),
        tables: vec!["brand_settings"],
        action_class: ActionClass::Reversible,
        sensitive: Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments)),
        permission: Permission { module: "client-plans", action: RoleAction::ManageSettings },
        examples: vec![json!({ "brandId": EXAMPLE_ID, "paymentAccountId": EXAMPLE_ID })],
        handler: handler(|input, ctx| async move {
            let found = match ctx.tools().call("payments.accounts.list", json!({})).await?.into_result() {
                Ok(data) => data,
                Err(error) if error.code == ErrorCode::ApprovalRequired => return Err(error.into()),
                Err(_) => return Err(not_found().into()),
            };
            let wanted = text(&input, "paymentAccountId").unwrap_or_default();
            let accounts = found.get("accounts").and_then(Value::as_array).cloned().unwrap_or_default();
            let Some(account) = accounts.iter().find(|a| a.get("id").and_then(Value::as_str) == Some(wanted.as_str()) && a.get("subAccountId").is_some_and(Value::is_null)) else {
                return Err(not_found().into());
            };
            if account.get("canTakePayments").and_then(Value::as_bool) != Some(true) {
                let provider = account.get("provider").and_then(Value::as_str).unwrap_or_default();
                let named = format!("The {provider} Payment account {}", account.get("id").and_then(Value::as_str).unwrap_or_default());
                let message = if account.get("status").and_then(Value::as_str) == Some("disconnected") {
                    format!("{named} was disconnected, so it cannot take payments: connect one again with payments.accounts.connect, or choose another.")
                } else {
                    format!(
                        "{named} cannot take payments yet: its setup at {provider} is not finished. payments.accounts.list shows its status and what {provider} still asks for; a person finishes the setup at {provider}."
                    )
                };
                return Err(invalid("paymentAccountId", message).into());
            }
            let hosts = hosts(&ctx)?;
            let brand_id = text(&input, "brandId").unwrap_or_default();
            change_brand(&ctx, &hosts, &brand_id, |b| BrandState { payment_account_id: Some(wanted.clone()), ..b.state.clone() }).await
        }),
        ..defaults()
    })
}

fn css_set() -> Tool {
    brand_tool(Tool {
        name: "brands.css.set",
        for_agencies: true,
        title: "Set a Brand's scoped CSS",
        description: "CSS applied to the Brand's pages only, inside its own scope. CSS that does not parse, or that loads anything (@import, image-set(), or any address but a data: one), is refused with the line, and the CSS saved before stays. CSS needs a Plan with every Brand feature (Agency): on another, setting it is refused, naming the Plan; clearing it never is.",
        input: z::object([("brandId", id()), ("css", z::string().max(100_000))]),
        output: brand(),
        tables: vec!["brand_settings"],
        action_class: ActionClass::Reversible,
        permission: manage(),
        includes: vec![ACCOUNT_PLAN_LIMIT],
        examples: vec![json!({ "brandId": EXAMPLE_ID, "css": ".menu { color: #0a5c8a; }" })],
        handler: handler(|input, ctx| async move {
            require_account_scope(&ctx, BRANDS_BY_ACCOUNT)?;
            let css = text(&input, "css").unwrap_or_default();
            if !js::trim(&css).is_empty() {
                require_account_plan_feature(&ctx, "branding", "css").await?;
            }
            if let Some(problem) = app_css_problem(&css) {
                return Err(invalid("css", format!("The CSS cannot be used at {problem}; the CSS saved before stays.")).into());
            }
            let hosts = hosts(&ctx)?;
            let brand_id = text(&input, "brandId").unwrap_or_default();
            change_brand(&ctx, &hosts, &brand_id, |b| BrandState { css: css.clone(), ..b.state.clone() }).await
        }),
        ..defaults()
    })
}

fn wording_set() -> Tool {
    brand_tool(Tool {
        name: "brands.wording.set",
        for_agencies: true,
        title: "Change the product's wording for a Brand",
        description: "Replaces words of the interface for the Brand, by message key, in one language (absent: the Brand's default language). A module's name is \"module.<menu key>\", so \"module.conversations\" names Conversations in the menu and in staff emails. Values are plain text, kept as written and always shown as text (markup such as <b> shows as those characters); an empty value puts the original back. Own words need a Plan with every Brand feature (Agency): on another they are refused, naming the Plan; putting originals back never is.",
        input: z::object([("brandId", id()), ("words", z::record(z::string(), z::string())), ("locale", locale().optional())]),
        output: brand(),
        tables: vec!["brand_settings"],
        action_class: ActionClass::Reversible,
        permission: manage(),
        includes: vec![ACCOUNT_PLAN_LIMIT],
        examples: vec![json!({ "brandId": EXAMPLE_ID, "words": { "module.conversations": "Inbox" } })],
        handler: handler(|input, ctx| async move {
            require_account_scope(&ctx, BRANDS_BY_ACCOUNT)?;
            let words = match js_ordered(input.get("words").cloned().unwrap_or(Value::Null)) {
                Value::Object(words) => words,
                _ => Map::new(),
            };
            if words.is_empty() {
                return Err(invalid("words", "Give at least one message key to replace.").into());
            }
            let known = message_keys();
            if let Some(unknown) = words.keys().find(|k| !known.contains(k)) {
                return Err(invalid("words", format!("There is no message key \"{unknown}\"; nothing is saved.")).into());
            }
            if words.values().any(|v| !js::trim(v.as_str().unwrap_or_default()).is_empty()) {
                require_account_plan_feature(&ctx, "branding", "words").await?;
            }
            let hosts = hosts(&ctx)?;
            let brand_id = text(&input, "brandId").unwrap_or_default();
            let asked_locale = text(&input, "locale");
            change_brand(&ctx, &hosts, &brand_id, |b| {
                let locale = asked_locale.unwrap_or_else(|| b.state.default_locale.clone());
                let mut all = b.state.words.as_object().cloned().unwrap_or_default();
                let mut current = all.get(&locale).and_then(Value::as_object).cloned().unwrap_or_default();
                for (key, value) in &words {
                    let value = js::trim(value.as_str().unwrap_or_default());
                    if value.is_empty() {
                        current.shift_remove(key);
                    } else {
                        current.insert(key.clone(), json!(value));
                    }
                }
                let emptied = current.is_empty();
                all.insert(locale.clone(), Value::Object(current));
                if emptied {
                    all.shift_remove(&locale);
                }
                BrandState { words: Value::Object(all), ..b.state.clone() }
            })
            .await
        }),
        ..defaults()
    })
}

fn theme_get() -> Tool {
    let mut principals = PRINCIPALS.to_vec();
    principals.push(PrincipalKind::Visitor);
    brand_tool(Tool {
        name: "brands.theme.get",
        title: "Read the Brand's look here",
        description: "The look of the Brand of the place the call is in: in a Sub-account, its Brand's; at Account scope, the Brand whose host the call came to, or the default Brand. Its name, colours, logo and favicon links, language, its terms of service and privacy policy links (null when it has none) and the install's own privacy policy (null when none), the name Google's own screens show the install's Google app by (googleAppName), its own words for the interface, its scoped CSS for the app's main area, the host its pages are served on and the host its Client Portal is served on, for what a page or an email of that place shows. Every signed-in User may read it, whatever their Role, and so may a visitor on the Brand's own app or Client Portal host, for the pages it sees before signing in: that host's Brand alone, without its id.",
        input: z::object([]),
        output: theme(),
        scope: ToolScope::Either,
        principals,
        visitor: Some(VisitorEntry {
            turnstile: false,
            token: Arc::new(|_| None),
            host: true,
            portal_host: true,
            form_on: None,
            may_call: Vec::new(),
            own_object: false,
            proves: None,
            allowed_hosts: None,
        }),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        caller_own: true,
        examples: vec![json!({})],
        handler: handler(|_input, ctx| async move {
            let platform = platform_of(&ctx)?;
            let hosts = hosts(&ctx)?;
            let db = db_of(&ctx)?;
            let sub = ctx.tenant.sub_account_id.clone();
            let host_brand = ctx.tenant.brand_id.clone();
            let visitor = ctx.tenant.principal.kind == PrincipalKind::Visitor;
            if sub.is_none() && host_brand.is_none() && !visitor && !ctx.services.may_do("brands", RoleAction::View).await? {
                return Err(not_found().into());
            }
            if sub.is_none() && host_brand.is_none() && visitor {
                return Err(not_found().into());
            }
            let (brand_id, b) = look_here(db, &hosts, sub.as_deref(), host_brand.as_deref()).await?;
            let s = &b.state;
            let links = install_links(&platform);
            let missing = (s.terms_url.is_none() && links.terms_url.is_some()) || (s.privacy_url.is_none() && links.privacy_url.is_some());
            let install = missing && one(db, "SELECT kind::text AS kind FROM accounts WHERE id = tenancy.account_id()", &[] as &[Param]).await?.and_then(|r| r.str("kind")).as_deref() == Some("install");
            let own = domains_of(db, std::slice::from_ref(&brand_id), None).await?.remove(&brand_id).unwrap_or_default();
            let verified = |purpose: &str| own.iter().find(|d| d["purpose"] == purpose && d["status"] == "verified").and_then(|d| d["host"].as_str()).map(str::to_owned);
            let portal_host = verified("portal").unwrap_or_else(|| neutral_portal_host(&s.neutral_host));
            let mut out = Map::new();
            if !visitor {
                out.insert("brandId".into(), json!(brand_id));
            }
            out.insert("name".into(), json!(s.name));
            out.insert("colours".into(), s.colours.clone());
            out.insert("logoUrl".into(), if s.logo.is_null() { Value::Null } else { json!(brand_image_link(&hosts, &ctx.tenant.account_id, &b.id, "logo")) });
            out.insert("faviconUrl".into(), if s.favicon.is_null() { Value::Null } else { json!(brand_image_link(&hosts, &ctx.tenant.account_id, &b.id, "favicon")) });
            out.insert("defaultLocale".into(), json!(s.default_locale));
            out.insert("termsUrl".into(), json!(s.terms_url.clone().or_else(|| if install { links.terms_url.clone() } else { None })));
            out.insert("privacyUrl".into(), json!(s.privacy_url.clone().or_else(|| if install { links.privacy_url.clone() } else { None })));
            out.insert("platformPrivacyUrl".into(), json!(if s.privacy_url.is_none() { links.privacy_url.clone() } else { None }));
            out.insert("googleAppName".into(), json!(product_name(platform.env("MADOS_GOOGLE_APP_NAME"))));
            out.insert("appHost".into(), json!(verified("app").unwrap_or_else(|| s.neutral_host.clone())));
            out.insert("portalHost".into(), json!(portal_host));
            out.insert("words".into(), s.words.clone());
            out.insert("css".into(), json!(if app_css_problem(&s.css).is_none() { s.css.clone() } else { String::new() }));
            Ok(Value::Object(out))
        }),
        ..defaults()
    })
}

pub fn brand_tools() -> Vec<Tool> {
    vec![create(), update(), remove(), list(), layout_set(), payment_account_set(), css_set(), wording_set(), theme_get()]
}
