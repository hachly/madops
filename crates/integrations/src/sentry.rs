// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::front::log::report_error;
use madops_base::identity::crypto::{hmac_sha256, random_b64url};
use madops_base::identity::jwt::b64url;
use madops_base::js::{date_parse, encode_uri_component};
use madops_base::json::JsonObject;
use madops_base::kit::{Algorithm, Encoding};
use madops_base::params;
use madops_base::record::{EXAMPLE_ID, Place, ID, db_of, invalid, json_object, not_found, place_of, record_tool};
use madops_base::seams::networks::{Answer, Call, Method, str as text};
use madops_base::tool::{ActionClass, CopyRule, RoleAction, Tool, UndoRule};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::Setup;
use crate::connections::load;
use crate::hub::Hub;
use crate::matches::{COMPANY_GET, Change, change, company_name, matched};
use crate::provider::{
    About, Approval, Chosen, ClientAuth, Events, Grant, News, Places, Provider, Settings, Signed, Told, TokenOf, Tokens, bearer, slow_down,
};
use crate::steps::mark_revoked;
use crate::tokens::{Access, open};
use crate::tools::permission;

const API: &str = "https://sentry.io/api/0";
const APP_SLUG: &str = "MADOS_SENTRY_APP_SLUG";
const CLIENT_SECRET: &str = "MADOS_SENTRY_CLIENT_SECRET";
const TOKEN_MS: i64 = 8 * 3_600_000;
const PAGES: usize = 20;
const FOR_GOOD: i64 = 253_402_300_799_000;

static ABOUT: About = About {
    id: "sentry",
    name: "Sentry",
    settings: Settings { client_id: "MADOS_SENTRY_CLIENT_ID", client_secret: CLIENT_SECRET, signing_secret: Some(CLIENT_SECRET) },
    approval: Approval { url: "https://sentry.io/sentry-apps", scopes: "", also: &[] },
    token_url: "https://sentry.io/api/0/sentry-app-installations",
    client_auth: ClientAuth::Form,
    hosts: &["sentry.io"],
    token_of: TokenOf::Approval,
    places: Places { key: "project", field: "projects", one: "project", many: "projects", chosen: Chosen::Matched, name: project, example: &["northwind-web"] },
    events: Some(Events {
        signed: Signed {
            header: "sentry-hook-signature",
            prefix: "",
            timestamp: None,
            text: |_, body| body.to_owned(),
            algorithm: Algorithm::Sha256,
            encoding: Encoding::Hex,
        },
        input: event,
        says: "A new, returned or resolved issue in a project matched to a Company starts the workflows that start on a Sentry issue, for that Company. An uninstall ends the connection.",
        example: || json!({"action": "created", "installation": {"uuid": EXAMPLE_ID}, "data": {"issue": {"id": "1", "title": "Checkout failed", "level": "error", "project": {"id": "1", "slug": "northwind-web"}}}}),
    }),
};

fn project() -> Schema {
    z::string().min(1).max(100)
}

fn event() -> Schema {
    z::loose_object([
        ("action", z::string()),
        ("installation", z::loose_object([("uuid", z::string().min(1).max(100))])),
        ("data", z::loose_object([("issue", z::loose_object([]).optional()), ("installation", z::loose_object([]).optional())])),
    ])
}

pub struct Sentry;

fn installation_url(installation: &str) -> String {
    format!("{API}/sentry-app-installations/{}/", encode_uri_component(installation))
}

fn unwell(what: &str, answer: &Answer) -> Error {
    if answer.status == 429 {
        return slow_down(ABOUT.name, answer);
    }
    Error::other(format!("Sentry's {what} answered HTTP {}.", answer.status))
}

fn app_proof(hub: &Hub) -> Result<String, Error> {
    let (id, secret) = hub.client()?;
    let now = hub.now() / 1000;
    let head = b64url(json!({"alg": "HS256", "typ": "JWT"}).to_string().as_bytes());
    let claims = b64url(json!({"iss": id, "sub": id, "iat": now, "exp": now + 60, "jti": random_b64url(16)}).to_string().as_bytes());
    let signed = format!("{head}.{claims}");
    let signature = b64url(&hmac_sha256(secret.as_bytes(), signed.as_bytes()));
    Ok(format!("{signed}.{signature}"))
}

fn tokens(hub: &Hub, installation: &str, answer: &Value) -> Result<Tokens, Error> {
    let access = text(&answer["token"]).ok_or_else(|| Error::other("Sentry answered the approval without a token."))?;
    let ends = text(&answer["expiresAt"]).and_then(date_parse).unwrap_or_else(|| hub.now() + TOKEN_MS);
    Ok(Tokens { access: access.to_owned(), refresh: Some(installation.to_owned()), expires_at: Some(ends), person: None })
}

#[async_trait]
impl Provider for Sentry {
    fn about(&self) -> &'static About {
        &ABOUT
    }

    fn installed(&self) -> bool {
        true
    }

    fn also_set(&self) -> &'static [&'static str] {
        &[APP_SLUG]
    }

    fn approval_url(&self, hub: &Hub, state: &str) -> Result<String, Error> {
        let slug = hub.setting(APP_SLUG)?;
        Ok(format!("{}/{}/external-install/?state={}", ABOUT.approval.url, encode_uri_component(&slug), encode_uri_component(state)))
    }

    fn handed_back(&self, asked: &(dyn Fn(&str) -> Option<String> + Sync)) -> Option<String> {
        Some(format!("{}.{}", asked("installationId")?, asked("code")?))
    }

    fn workspace_of<'a>(&self, handed: &'a str) -> Option<&'a str> {
        handed.split_once('.').map(|(installation, _)| installation)
    }

    fn try_again(&self) -> String {
        "In Sentry, uninstall the app if it is installed, then install it again.".to_owned()
    }

    async fn exchange(&self, hub: &Hub, handed: &str) -> Result<Option<Grant>, Error> {
        let Some((installation, code)) = handed.split_once('.').filter(|(id, _)| ID.parse(&json!(id)).is_ok()) else { return Ok(None) };
        let (client_id, client_secret) = hub.client()?;
        let mut call = Call::new(Method::Post, format!("{}authorizations/", installation_url(installation)));
        call.json = Some(json!({"grant_type": "authorization_code", "code": code, "client_id": client_id, "client_secret": client_secret}));
        let answer = hub.call(call).await?;
        match answer.status {
            200 | 201 => {
                let tokens = tokens(hub, installation, &answer.json())?;
                Ok(Some(self.workspace(hub, &json!({"installation": installation}), tokens).await?))
            }
            400 | 401 | 403 | 404 => {
                report_error("a Sentry approval code", &format!("HTTP {}: {}", answer.status, text(&answer.json()["detail"]).unwrap_or("no reason given")));
                Ok(None)
            }
            _ => Err(unwell("code exchange", &answer)),
        }
    }

    async fn workspace(&self, hub: &Hub, answer: &Value, tokens: Tokens) -> Result<Grant, Error> {
        let installation = text(&answer["installation"]).unwrap_or_default();
        let mut call = bearer(Call::new(Method::Put, installation_url(installation)), &tokens.access);
        call.json = Some(json!({"status": "installed"}));
        let answer = hub.call(call).await?;
        if answer.status != 200 {
            return Err(unwell("installation", &answer));
        }
        let said = answer.json();
        let organisation = text(&said["organization"]["slug"]).ok_or_else(|| Error::other("Sentry's installation named no organisation."))?;
        Ok(Grant { workspace: installation.to_owned(), name: Some(organisation.to_owned()), places: Vec::new(), own_id: None, tokens })
    }

    async fn refresh(&self, hub: &Hub, installation: &str) -> Result<Option<Tokens>, Error> {
        let mut call = bearer(Call::new(Method::Post, format!("{}authorizations/", installation_url(installation))), &app_proof(hub)?);
        call.json = Some(json!({"grant_type": "urn:sentry:params:oauth:grant-type:jwt-bearer"}));
        let answer = hub.call(call).await?;
        match answer.status {
            200 | 201 => Ok(Some(tokens(hub, installation, &answer.json())?)),
            404 => Ok(None),
            409 => Err(ToolError::new(ErrorCode::QuotaExceeded, "Sentry is already renewing our access; try again shortly.").into()),
            400 | 401 | 403 => Err(hub.settings_refused(&format!("HTTP {}", answer.status))),
            _ => Err(unwell("token refresh", &answer)),
        }
    }

    async fn ready(&self, _hub: &Hub, _tokens: &Tokens, _projects: &JsonObject) -> Result<(), Error> {
        Ok(())
    }

    async fn revoke(&self, _hub: &Hub, _tokens: &Tokens) -> Result<(), Error> {
        Ok(())
    }

    fn challenge(&self, event: &Value) -> Option<String> {
        self.hands_secret(event).then(String::new)
    }

    fn hands_secret(&self, event: &Value) -> bool {
        event["data"]["installation"]["code"].is_string()
    }

    fn starts(&self) -> Option<&'static str> {
        Some("sentry.issue")
    }

    fn hear(&self, input: &Value) -> Option<Told> {
        let workspace = text(&input["installation"]["uuid"])?.to_owned();
        let action = input["action"].as_str()?;
        let data = &input["data"];
        if data["installation"].is_object() {
            let news = if action == "deleted" { News::AccessEnded { at: FOR_GOOD } } else { News::Nothing };
            return Some(Told { workspace, event_id: format!("installation-{action}"), news });
        }
        let issue = &data["issue"];
        let id = said(&issue["id"])?;
        let change = match (action, issue["substatus"].as_str()) {
            ("created", _) => Some("new"),
            ("resolved", _) => Some("resolved"),
            ("unresolved", Some("regressed" | "escalating") | None) => Some("returned"),
            _ => None,
        };
        let hour = issue["lastSeen"].as_str().and_then(|at| at.get(..13)).unwrap_or_default();
        let event_id = if action == "created" { format!("issue-{id}-created") } else { format!("issue-{id}-{}-{hour}", change.unwrap_or(action)) };
        let news = change.zip(said(&issue["project"]["id"])).map_or(News::Nothing, |(change, project)| News::InPlace {
            place: project,
            event: "integrations.sentry.issue",
            facts: json_object(&json!({
                "title": issue["title"].as_str().unwrap_or_default(),
                "level": issue["level"],
                "link": text(&issue["web_url"]).or_else(|| text(&issue["permalink"])),
                "people": issue["userCount"].as_i64().unwrap_or(0),
                "change": change,
                "issueId": id,
            })),
        });
        Some(Told { workspace, event_id, news })
    }

    fn steps(&self, setup: &Setup) -> Vec<Tool> {
        let listed = || z::object([
            ("project", project()),
            ("name", z::string()),
            ("companyId", ID.clone().nullable()),
            ("companyName", z::string().nullable()),
        ]);
        vec![
            record_tool(Tool {
                name: "sentry.projects.list",
                title: "List Sentry projects",
                description: "The projects of a connected Sentry organisation, read from Sentry now, each with the Company it is matched to. Only issues of matched projects are heard. A companyId without a companyName is a Company that was deleted or that you may not see: match the project again. A project renamed in Sentry keeps, in sentry.connections.list and for the sentry.issue trigger, the name it was matched under.",
                input: z::object([("connectionId", ID.clone())]),
                output: z::object([("projects", z::array(listed()))]),
                action_class: ActionClass::Read,
                permission: permission(RoleAction::ManageSettings),
                includes: vec![COMPANY_GET],
                copy: CopyRule::not_applicable("A read."),
                examples: vec![json!({"connectionId": EXAMPLE_ID})],
                handler: setup.bind(list),
                ..Tool::default()
            }),
            record_tool(Tool {
                name: "sentry.projects.match",
                title: "Match Sentry projects to Companies",
                description: "Matches each named project of a connected Sentry organisation to a Company, so its issues start workflows for that Company. A null companyId stops hearing the project. Projects not named stay as they are, and several projects may share one Company.",
                input: z::object([
                    ("connectionId", ID.clone()),
                    ("projects", z::array(z::object([("project", project()), ("companyId", ID.clone().nullable())])).min(1).max(200)),
                ]),
                output: z::object([("projects", z::array(z::object([("project", project()), ("companyId", ID.clone())])))]),
                tables: vec!["integration_connections"],
                action_class: ActionClass::Compensatable,
                undo: UndoRule::none("Match the projects again to the Companies they had; the Activity log names them."),
                permission: permission(RoleAction::ManageSettings),
                includes: vec![COMPANY_GET],
                copy: CopyRule::not_applicable("A connection belongs to one Sub-account."),
                examples: vec![json!({"connectionId": EXAMPLE_ID, "projects": [{"project": "northwind-web", "companyId": EXAMPLE_ID}]})],
                handler: setup.bind(rematch),
                ..Tool::default()
            }),
        ]
    }
}

fn said(value: &Value) -> Option<String> {
    text(value).map(str::to_owned).or_else(|| value.as_i64().map(|id| id.to_string()))
}

struct Project {
    id: String,
    slug: String,
    name: String,
}

fn next_cursor(answer: &Answer) -> Option<String> {
    let next = answer.headers.get("link")?.split(',').find(|link| link.contains("rel=\"next\"") && link.contains("results=\"true\""))?;
    Some(next.split("cursor=\"").nth(1)?.split('"').next()?.to_owned())
}

enum Listed {
    All(Vec<Project>),
    TokenRefused,
    NoSuchOrganisation,
}

async fn projects_with(hub: &Hub, organisation: &str, token: &str) -> Result<Listed, Error> {
    let mut found = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..PAGES {
        let mut url = format!("{API}/organizations/{}/projects/?per_page=100", encode_uri_component(organisation));
        if let Some(cursor) = &cursor {
            url.push_str(&format!("&cursor={}", encode_uri_component(cursor)));
        }
        let answer = hub.call(bearer(Call::new(Method::Get, url), token)).await?;
        match answer.status {
            200 => {}
            401 => return Ok(Listed::TokenRefused),
            404 => return Ok(Listed::NoSuchOrganisation),
            403 => return Err(ToolError::invalid("Sentry does not let our app read this organisation's projects.").setup_problem().into()),
            _ => return Err(unwell("project list", &answer)),
        }
        found.extend(answer.json().as_array().into_iter().flatten().filter_map(|one| {
            let slug = text(&one["slug"])?.to_owned();
            Some(Project { id: said(&one["id"])?, name: text(&one["name"]).unwrap_or(&slug).to_owned(), slug })
        }));
        cursor = next_cursor(&answer);
        if cursor.is_none() {
            break;
        }
    }
    found.sort_by_key(|one| one.slug.to_lowercase());
    Ok(Listed::All(found))
}

async fn projects_of(hub: &Arc<Hub>, ctx: &Ctx, connection: &str) -> Result<(madops_base::db::Row, Vec<Project>), Error> {
    let place = place_of(&ctx.tenant)?;
    let row = load(db_of(ctx)?, hub, &place, connection, false).await?.ok_or_else(not_found)?;
    let (id, workspace) = (row.string("id"), row.string("workspace"));
    let gone = || Error::from(invalid("connectionId", "Sentry is not connected here any more. Install it again in Sentry, then match its projects."));
    let mut organisation = row.string("workspace_name");
    let mut refused: Option<String> = None;
    for _ in 0..3 {
        let held = match open(hub, &place, &workspace, &id, refused.as_deref()).await? {
            Access::Open(held) => held,
            Access::Closed => return Err(gone()),
            Access::Ended { secret } => {
                let (hub, place) = (hub.clone(), place.clone());
                ctx.keep(Box::new(move |db| Box::pin(async move { mark_revoked(&db, &hub, &place, &workspace, &id, &secret).await.map(|_| ()) })));
                return Err(gone());
            }
        };
        match projects_with(hub, &organisation, &held.tokens.access).await? {
            Listed::All(projects) => return Ok((row, projects)),
            Listed::TokenRefused => refused = Some(held.tokens.access),
            Listed::NoSuchOrganisation => {
                let now = hub.provider.workspace(hub, &json!({"installation": workspace}), held.tokens).await?.name.unwrap_or_default();
                if now == organisation {
                    break;
                }
                organisation.clone_from(&now);
                let (place, id) = (place.clone(), id.clone());
                ctx.keep(Box::new(move |db| Box::pin(async move { renamed(&db, &place, &id, &now).await })));
            }
        }
    }
    Err(Error::other("Sentry did not list the projects of an organisation it says we are installed in."))
}

async fn renamed(db: &Db, place: &Place, id: &str, name: &str) -> Result<(), Error> {
    db.execute(
        "UPDATE integration_connections SET workspace_name = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![&place.sub_account_id, &place.account_id, id, name],
    )
    .await?;
    Ok(())
}

async fn list(hub: Arc<Hub>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (row, projects) = projects_of(&hub, &ctx, input["connectionId"].as_str().unwrap_or_default()).await?;
    let matches = matched(&row);
    let mut names = BTreeMap::new();
    for company in matches.values().map(|one| &one.company).collect::<BTreeSet<_>>() {
        names.insert(company.clone(), company_name(&ctx, company).await?);
    }
    let listed: Vec<Value> = projects
        .iter()
        .map(|one| {
            let company = matches.get(&one.id).map(|found| &found.company);
            json!({"project": one.slug, "name": one.name, "companyId": company, "companyName": company.and_then(|id| names.get(id)?.as_ref())})
        })
        .collect();
    Ok(json!({"projects": listed}))
}

async fn rematch(hub: Arc<Hub>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let connection = input["connectionId"].as_str().unwrap_or_default();
    let (_, projects) = projects_of(&hub, &ctx, connection).await?;
    let mut changes = Vec::new();
    for (index, asked) in input["projects"].as_array().into_iter().flatten().enumerate() {
        let slug = asked["project"].as_str().unwrap_or_default();
        let company = asked["companyId"].as_str().map(str::to_owned);
        let Some(project) = projects.iter().find(|one| one.slug == slug) else {
            return Err(invalid(format!("projects.{index}.project"), format!("{slug} is not a project of this Sentry organisation.")).into());
        };
        if let Some(company) = &company
            && company_name(&ctx, company).await?.is_none()
        {
            return Err(invalid(format!("projects.{index}.companyId"), "There is no such Company here.").into());
        }
        changes.push(Change { id: project.id.clone(), name: project.slug.clone(), company });
    }
    let named: BTreeMap<String, String> = projects.into_iter().map(|one| (one.id, one.slug)).collect();
    let row = change(&hub, &ctx, connection, changes, &named).await?;
    let kept: Vec<Value> = matched(&row).into_iter().map(|(id, one)| json!({"project": named.get(&id).unwrap_or(&one.name), "companyId": one.company})).collect();
    Ok(json!({"projects": kept}))
}
