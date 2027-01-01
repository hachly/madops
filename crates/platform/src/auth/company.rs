// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::front::start::url_host;
use madops_base::identity::provider::{ExternalProvider, SignInError};
use madops_base::identity::{APP_HOST_ORDER, normal_email_domain};
use madops_base::js::date_parse;
use madops_base::kit::not_a_guess;
use madops_base::record::{acting_user, db_of, holds_owner_role, invalid, not_found, one, rows};
use madops_base::seams::edge::{system_dns, txt_holds};
use madops_base::seams::engine::{EventAt, ScheduledEventInput, due_event, schedule_event, take_due};
use madops_base::shared::domain_name::{ENTER_HOST, ZONE, enter_host, is_domain_name, zone_of};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, TakesAway, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::common::{SIGN_IN, passwords, text_of};
use super::texts::{description, title};
use crate::store::{NewObject, PlatformObject, create, decide_company_sign_in, find_here, list, prove_company_sign_in, save};
use crate::util::{EXAMPLE_ID, defaults, id, instant, is_https, migrator, platform_of, platform_tool, require_owner};
use crate::util::permissions as by_a_person;

pub const DISCONNECTED: &str = "auth.sso.disconnected";
const RECHECK: &str = "auth.sso.recheck";
const RECHECK_DUE: &str = "auth.sso.domain-due";
const MINUTE: i64 = 60_000;
const DAY: i64 = 24 * 60 * MINUTE;
const LIVE: &str = "o.data->>'what' = 'sso' AND o.user_id IS NULL";

fn tool(name: &'static str) -> Tool {
    Tool {
        name,
        title: title(name),
        description: description(name),
        scope: ToolScope::Account,
        permission: Permission { module: "settings", action: RoleAction::ManageSettings },
        tables: vec!["platform_objects"],
        owner: true,
        ..defaults()
    }
}

fn connection() -> z::Schema {
    z::object([
        ("id", id()),
        ("brandId", id()),
        ("issuer", z::string()),
        ("enforced", z::boolean()),
        ("emailDomains", z::array(z::string())),
        (
            "domains",
            z::array(z::object([
                ("domain", z::string()),
                ("proven", z::boolean().describe("Whether its record was found in DNS. A domain signs people in once it is, or from before when connectedBefore is set.")),
                ("zone", z::string().describe(ZONE)),
                ("record", z::object([("type", z::literal(json!("TXT"))), ("name", z::string()), ("enterHost", z::string().describe(ENTER_HOST)), ("value", z::string())])),
            ])),
        ),
        ("connectedAt", instant()),
        ("connectedBefore", instant().nullable().describe("Set on a connection made before domains had to be proven: it was there by this time, and keeps working.")),
        ("connectedBy", z::object([("id", id()), ("name", z::string())]).nullable()),
        ("ownerLeft", z::boolean().describe("Whoever connected it is no longer an Owner, and no Owner chose to keep it yet.")),
    ])
}

fn domains_of(o: &PlatformObject, key: &str) -> Vec<String> {
    o.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

pub fn working_domains(o: &PlatformObject) -> Vec<String> {
    domains_of(o, if o.get("connectedBefore").is_some() { "emailDomains" } else { "provenDomains" })
}

fn unproven(o: &PlatformObject) -> Vec<String> {
    let proven = domains_of(o, "provenDomains");
    domains_of(o, "emailDomains").into_iter().filter(|d| !proven.contains(d)).collect()
}

fn record_name(domain: &str) -> String {
    format!("_sign-in-verify.{domain}")
}

fn record_value(id: &str) -> String {
    format!("sign-in-verify={id}")
}

async fn shown(ctx: &Ctx, found: &[PlatformObject]) -> Result<Vec<Value>, Error> {
    let makers: Vec<String> = found.iter().filter_map(|o| o.text("connectedBy")).map(str::to_owned).collect();
    let people = rows(
        db_of(ctx)?,
        "SELECT u.id::text AS id, u.name, u.deactivated_at IS NULL AND EXISTS (
            SELECT 1 FROM account_user_roles r WHERE r.account_id = u.account_id AND r.user_id = u.id AND r.built_in = 'owner') AS owner
           FROM users u WHERE u.account_id = tenancy.account_id() AND u.id::text = ANY ($1::text[])",
        &[Param::array(&makers)],
    )
    .await?;
    let field = |o: &PlatformObject, key: &str| o.get(key).cloned().unwrap_or(Value::Null);
    Ok(found
        .iter()
        .map(|o| {
            let waiting = unproven(o);
            let domains: Vec<Value> = domains_of(o, "emailDomains")
                .into_iter()
                .map(|domain| {
                    let (zone, name) = (zone_of(&domain), record_name(&domain));
                    json!({ "domain": domain, "proven": !waiting.contains(&domain), "zone": zone, "record": { "type": "TXT", "name": name, "enterHost": enter_host(&name, &zone), "value": record_value(&o.id) } })
                })
                .collect();
            let maker = people.iter().find(|p| p.str("id").as_deref() == o.text("connectedBy"));
            json!({
                "id": o.id,
                "brandId": field(o, "brandId"),
                "issuer": field(o, "issuer"),
                "enforced": field(o, "enforced"),
                "emailDomains": field(o, "emailDomains"),
                "domains": domains,
                "connectedAt": o.created_at,
                "connectedBefore": field(o, "connectedBefore"),
                "connectedBy": maker.map(|p| json!({ "id": p.string("id"), "name": p.string("name") })),
                "ownerLeft": maker.is_some_and(|p| p.bool("owner") != Some(true)) && o.get("kept") != Some(&Value::Bool(true)),
            })
        })
        .collect())
}

async fn one_shown(ctx: &Ctx, o: &PlatformObject) -> Result<Value, Error> {
    Ok(shown(ctx, std::slice::from_ref(o)).await?.remove(0))
}

async fn here(ctx: &Ctx, input: &Value) -> Result<PlatformObject, Error> {
    let found = find_here(ctx, SIGN_IN, text_of(input, "id").unwrap_or_default(), true, false).await?;
    found.filter(|f| f.text("what") == Some("sso")).ok_or_else(|| not_found().into())
}

async fn brand_app_host(m: &Db, account_id: &str, brand_id: &str) -> Result<Option<String>, Error> {
    let found = m
        .query(
            &format!("SELECT h.host FROM identity.hosts h WHERE h.account_id = $1 AND h.brand_id = $2 AND h.kind = 'app' AND h.removed_at IS NULL ORDER BY {APP_HOST_ORDER} LIMIT 1"),
            &[Param::from(account_id), Param::from(brand_id)],
        )
        .await?;
    Ok(found.first().and_then(|row| row.str("host")))
}

async fn look_again(ctx: &Ctx, id: &str, after: i64) -> Result<(), Error> {
    let event = ScheduledEventInput {
        record_kind: Some(SIGN_IN.to_owned()),
        record_id: Some(id.to_owned()),
        now: Some(ctx.now()),
        tool: Some(RECHECK.to_owned()),
        ..ScheduledEventInput::new(format!("company-sign-in:{id}"), RECHECK_DUE, EventAt::Ms(ctx.now() + after))
    };
    schedule_event(db_of(ctx)?, &event).await
}

async fn connect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_owner(&ctx).await?;
    let brand_id = text_of(&input, "brandId").unwrap_or_default().to_owned();
    if one(db_of(&ctx)?, "SELECT 1 FROM brands WHERE account_id = tenancy.account_id() AND id = $1", &[Param::from(brand_id.as_str())]).await?.is_none() {
        return Err(not_found().into());
    }
    let issuer = text_of(&input, "issuer").unwrap_or_default().to_owned();
    if !is_https(&issuer) {
        return Err(invalid("issuer", "The provider must be reached over https.").into());
    }
    let mut email_domains: Vec<String> = Vec::new();
    for domain in input.get("emailDomains").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        let normal = normal_email_domain(domain);
        if normal.is_empty() || email_domains.contains(&normal) {
            continue;
        }
        if !is_domain_name(&normal) {
            return Err(invalid("emailDomains", format!("{domain} is not a domain name, such as example.com.")).into());
        }
        email_domains.push(normal);
    }
    if email_domains.is_empty() {
        return Err(invalid("emailDomains", "Name the email domains whose people may sign in through this connection (at least one, such as your own work email's domain).").into());
    }
    let p = platform_of(&ctx)?;
    let m = migrator(&p).await?;
    let host = brand_app_host(&m, &ctx.tenant.account_id, &brand_id).await?;
    let (Some(service), Some(host)) = (passwords(&ctx), host) else {
        return Err(invalid("brandId", "Single sign-on needs the sign-in service on one of the Brand's app hosts, which is not set up here.").into());
    };
    let client_id = text_of(&input, "clientId").unwrap_or_default().to_owned();
    let client_secret = text_of(&input, "clientSecret").unwrap_or_default().to_owned();
    let provider = ExternalProvider { issuer: issuer.clone(), client_id: client_id.clone(), client_secret };
    let idp = match service.add_identity_provider(&host, &provider).await {
        Ok(idp) => idp,
        Err(SignInError::Refused(refusal)) => return Err(invalid("issuer", format!("The identity provider could not be added: {}", refusal.0)).into()),
        Err(SignInError::Failed(error)) => return Err(error),
    };
    let data = json!({
        "what": "sso", "brandId": brand_id, "issuer": issuer, "clientId": client_id, "idpId": idp, "enforced": false,
        "emailDomains": email_domains, "provenDomains": [], "connectedBy": acting_user(&ctx.tenant),
    });
    let made = create(&ctx, NewObject::new(SIGN_IN, data).account()).await?;
    look_again(&ctx, &made.id, 10 * MINUTE).await?;
    one_shown(&ctx, &made).await
}

pub fn connect_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([
            ("brandId", id()),
            ("issuer", z::url()),
            ("clientId", z::string()),
            ("clientSecret", not_a_guess(z::string())),
            ("emailDomains", z::array(z::string()).default(json!([]))),
        ]),
        output: connection(),
        action_class: ActionClass::Reversible,
        sensitive: by_a_person(),
        examples: vec![json!({ "brandId": EXAMPLE_ID, "issuer": "https://login.example.com", "clientId": "madops", "clientSecret": "secret-value", "emailDomains": ["example.com"] })],
        handler: handler(connect),
        ..tool("auth.sso.connect")
    })
}

async fn check_domains(ctx: &Ctx, o: &PlatformObject) -> Result<Option<PlatformObject>, Error> {
    let dns = system_dns(&ctx.services.seams())?;
    let mut found: Vec<String> = Vec::new();
    for domain in unproven(o) {
        if txt_holds(dns.as_ref(), &record_name(&domain), &record_value(&o.id)).await.unwrap_or(false) {
            found.push(domain);
        }
    }
    if found.is_empty() { Ok(None) } else { prove_company_sign_in(ctx, o, &found).await.map(Some) }
}

async fn check(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_owner(&ctx).await?;
    let found = here(&ctx, &input).await?;
    match check_domains(&ctx, &found).await? {
        Some(saved) => one_shown(&ctx, &saved).await,
        None => Ok(kept(&ctx, one_shown(&ctx, &found).await?)),
    }
}

pub fn check_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([("id", id())]),
        output: connection(),
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("What DNS holds is read again at the next check."),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(check),
        ..tool("auth.sso.check")
    })
}

async fn recheck(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let nothing = || kept(&ctx, json!({ "found": false }));
    if !take_due(db_of(&ctx)?, text_of(&input, "eventId").unwrap_or_default()).await? {
        return Ok(nothing());
    }
    let found = find_here(&ctx, SIGN_IN, text_of(&input, "recordId").unwrap_or_default(), false, false).await?;
    let Some(found) = found.filter(|f| f.text("what") == Some("sso")) else { return Ok(nothing()) };
    let saved = check_domains(&ctx, &found).await?;
    let age = ctx.now() - date_parse(&found.created_at).unwrap_or(0);
    if !unproven(saved.as_ref().unwrap_or(&found)).is_empty() && age < 14 * DAY {
        look_again(&ctx, &found.id, if age < DAY { 10 * MINUTE } else { 60 * MINUTE }).await?;
    }
    Ok(if saved.is_some() { json!({ "found": true }) } else { nothing() })
}

pub fn recheck_tool() -> Tool {
    platform_tool(Tool {
        input: due_event(),
        output: z::object([("found", z::boolean())]),
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("What DNS holds is read again at the next check."),
        principals: vec![PrincipalKind::System],
        owner: false,
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": RECHECK_DUE, "recordKind": SIGN_IN, "recordId": EXAMPLE_ID, "data": {}, "activityId": null, "occurredAt": "2027-01-04T09:00:00.000Z" })],
        handler: handler(recheck),
        ..tool(RECHECK)
    })
}

async fn enforce(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_owner(&ctx).await?;
    let found = here(&ctx, &input).await?;
    let mut data = found.data_map();
    data.insert("enforced".into(), input.get("enforced").cloned().unwrap_or(Value::Bool(false)));
    let saved = save(&ctx, &found, Value::Object(data)).await?;
    if saved.version == found.version {
        ctx.activity.keep();
    }
    one_shown(&ctx, &saved).await
}

pub fn enforce_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([("id", id()), ("enforced", z::boolean())]),
        output: connection(),
        action_class: ActionClass::Reversible,
        sensitive: by_a_person(),
        examples: vec![json!({ "id": EXAMPLE_ID, "enforced": true })],
        handler: handler(enforce),
        ..tool("auth.sso.enforce")
    })
}

async fn decide(ctx: &Ctx, found: &PlatformObject, disconnect: bool) -> Result<PlatformObject, Error> {
    let saved = decide_company_sign_in(ctx, found, disconnect).await?;
    if disconnect {
        let mut data = Map::new();
        data.insert("connectionId".into(), json!(found.id));
        for key in ["brandId", "issuer", "emailDomains"] {
            data.insert(key.into(), found.get(key).cloned().unwrap_or(Value::Null));
        }
        ctx.activity.event(BusinessEventInput::new(DISCONNECTED, data));
    }
    Ok(saved)
}

async fn disconnect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_owner(&ctx).await?;
    let found = here(&ctx, &input).await?;
    decide(&ctx, &found, true).await?;
    Ok(json!({ "id": found.id, "disconnected": true }))
}

pub fn disconnect_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([("id", id())]),
        output: z::object([("id", id()), ("disconnected", z::literal(json!(true)))]),
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        ends_access: Some(("journaled", DISCONNECTED)),
        sensitive: by_a_person(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(disconnect),
        ..tool("auth.sso.disconnect")
    })
}

async fn keep(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_owner(&ctx).await?;
    let found = here(&ctx, &input).await?;
    let now = one_shown(&ctx, &found).await?;
    if now.get("ownerLeft") != Some(&Value::Bool(true)) {
        return Ok(kept(&ctx, now));
    }
    one_shown(&ctx, &decide(&ctx, &found, false).await?).await
}

pub fn keep_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([("id", id())]),
        output: connection(),
        action_class: ActionClass::Reversible,
        sensitive: by_a_person(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(keep),
        ..tool("auth.sso.keep")
    })
}

async fn list_connections(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let brand = text_of(&input, "brandId");
    let found: Vec<PlatformObject> = list(db_of(&ctx)?, SIGN_IN, LIVE, &[]).await?.into_iter().filter(|o| brand.is_none() || o.text("brandId") == brand).collect();
    Ok(json!({ "connections": shown(&ctx, &found).await? }))
}

pub fn list_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([("brandId", id().optional())]),
        output: z::object([("connections", z::array(connection()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        owner: false,
        examples: vec![json!({})],
        handler: handler(list_connections),
        ..tool("auth.sso.list")
    })
}

pub struct Connection {
    pub idp: String,
    pub domains: Vec<String>,
}

pub async fn connection_for_sign_in(m: &Db, account_id: &str, brand_id: &str, id: &str) -> Result<Option<Connection>, Error> {
    let found = m
        .query(
            "SELECT data->>'idpId' AS idp, public.platform_company_sign_in_domains(data) AS domains FROM platform_objects
              WHERE account_id = $1 AND kind = 'sign-in' AND deleted_at IS NULL AND data->>'what' = 'sso' AND data->>'brandId' = $2::text AND id::text = $3
                AND public.platform_company_sign_in_domains(data) <> '[]'::jsonb FOR SHARE",
            &[Param::from(account_id), Param::from(brand_id), Param::from(id)],
        )
        .await?;
    Ok(found.first().map(|row| Connection {
        idp: row.string("idp"),
        domains: row.value("domains").as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect(),
    }))
}

pub async fn on_the_sign_in_page(m: &Db, account_id: &str, brand_id: Option<&str>) -> Result<Vec<Value>, Error> {
    let Some(brand_id) = brand_id else { return Ok(Vec::new()) };
    let found = m
        .query(
            "SELECT id::text AS id, data->>'issuer' AS issuer FROM platform_objects WHERE account_id = $1 AND kind = 'sign-in' AND deleted_at IS NULL AND data->>'what' = 'sso' AND data->>'brandId' = $2::text
                AND public.platform_company_sign_in_domains(data) <> '[]'::jsonb ORDER BY created_at, id",
            &[Param::from(account_id), Param::from(brand_id)],
        )
        .await?;
    Ok(found.iter().map(|row| json!({ "id": row.string("id"), "issuerHost": row.str("issuer").and_then(|issuer| url_host(&issuer)).unwrap_or_default() })).collect())
}

pub fn decision_input() -> z::Schema {
    z::enumeration(&["disconnect", "keep"]).optional().describe("When they are an Owner who connected a company sign-in (auth.sso.list): disconnect it, which is the default, or keep it. Only an Owner decides; otherwise it stays, and Needs attention asks the Owners.")
}

pub fn decision_output() -> z::Schema {
    z::array(z::object([("id", id()), ("issuer", z::string()), ("emailDomains", z::array(z::string())), ("disconnected", z::boolean())]))
        .optional()
        .describe("The company sign-ins they connected, and whether each was disconnected now.")
}

pub async fn made_by(db: &Db, users: &[String]) -> Result<Vec<PlatformObject>, Error> {
    let undecided = format!(
        "{LIVE} AND o.data->>'connectedBy' = ANY ($2::text[]) AND (NOT o.data ? 'kept' OR EXISTS (
            SELECT 1 FROM account_user_roles r WHERE r.account_id = o.account_id AND r.user_id::text = o.data->>'connectedBy' AND r.built_in = 'owner'))"
    );
    list(db, SIGN_IN, &undecided, &[Param::array(users)]).await
}

pub async fn decide_made_by(ctx: &Ctx, user_id: &str, asked: Option<&Value>) -> Result<Vec<Value>, Error> {
    let db = db_of(ctx)?;
    let mut made = made_by(db, &[user_id.to_owned()]).await?;
    if asked.is_none() {
        made.retain(|o| o.get("kept") != Some(&Value::Bool(true)));
    }
    if made.is_empty() {
        return Ok(Vec::new());
    }
    let disconnect = asked.and_then(|input| text_of(input, "companySignIn")) != Some("keep");
    let owner = holds_owner_role(db, &ctx.tenant, None).await?;
    let mut out = Vec::new();
    for found in &made {
        if owner {
            decide(ctx, found, disconnect).await?;
        }
        out.push(json!({ "id": found.id, "issuer": found.get("issuer"), "emailDomains": found.get("emailDomains"), "disconnected": owner && disconnect }));
    }
    Ok(out)
}

pub async fn left_by_their_owner(ctx: &Ctx) -> Result<Vec<Value>, Error> {
    let db = db_of(ctx)?;
    if !holds_owner_role(db, &ctx.tenant, None).await? {
        return Ok(Vec::new());
    }
    let found = list(db, SIGN_IN, &format!("{LIVE} AND o.data ? 'connectedBy' AND NOT o.data ? 'kept'"), &[]).await?;
    Ok(shown(ctx, &found).await?.into_iter().filter(|c| c.get("ownerLeft") == Some(&Value::Bool(true))).collect())
}
