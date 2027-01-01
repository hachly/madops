// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod hooks;
mod making;

use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::db::Db;
use madops_base::error::{Error, ToolError};
use madops_base::front::hosts::FrontFirst;
use madops_base::js::encode_uri_component;
use madops_base::json::JsonObject;
use madops_base::seams::networks::{Call, Method, str as text};
use madops_base::tool::Tool;
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::Setup;
use crate::hub::Hub;
use crate::provider::{
    About, Approval, Chosen, ClientAuth, Grant, Listener, Offered, Offers, Places, Provider, Refusal, Refused, Settings, TokenOf, Tokens, bearer, slow_down,
};

const SCOPES: &str = "projects:read projects:write project_templates:read jobs:read tasks:read tasks:write teams:read users:read workspaces:read webhooks:read webhooks:write webhooks:delete";
const NAME: usize = 200;
const PAGE: usize = 100;
const PAGES: usize = 10;

static ABOUT: About = About {
    id: "asana",
    name: "Asana",
    settings: Settings { client_id: "MADOS_ASANA_CLIENT_ID", client_secret: "MADOS_ASANA_CLIENT_SECRET", signing_secret: None },
    approval: Approval { url: "https://app.asana.com/-/oauth_authorize", scopes: SCOPES, also: &[("response_type", "code")] },
    token_url: "https://app.asana.com/-/oauth_token",
    client_auth: ClientAuth::Form,
    hosts: &["app.asana.com"],
    token_of: TokenOf::Person,
    places: Places { key: "project", field: "projects", one: "project", many: "projects", chosen: Chosen::Afterwards, name: place, example: &["Acme onboarding"] },
    events: None,
};

static ALSO: [Places; 2] = [
    Places { key: "template", field: "templates", one: "project template", many: "project templates", chosen: Chosen::Afterwards, name: place, example: &["Client onboarding"] },
    Places { key: "team", field: "teams", one: "team", many: "teams", chosen: Chosen::Afterwards, name: place, example: &["Delivery"] },
];

fn place() -> Schema {
    z::string().min(1).max(NAME)
}

pub struct Asana;

async fn call(hub: &Hub, token: &str, method: Method, path: &str, data: Option<Value>) -> Result<Result<Value, Refusal>, Error> {
    let mut call = bearer(Call::new(method, format!("https://app.asana.com/api/1.0{path}")), token);
    call.headers.push(("accept".into(), "application/json".into()));
    call.json = data.map(|data| json!({"data": data}));
    let answer = hub.call(call).await?;
    match answer.status {
        200..=299 => Ok(Ok(answer.json())),
        429 => Err(slow_down(ABOUT.name, &answer)),
        status @ 400..=499 => {
            let message = text(&answer.json()["errors"][0]["message"]).map_or_else(|| format!("HTTP {status}"), |said| said.chars().take(300).collect());
            Ok(Err(Refusal { status, message }))
        }
        status => Err(Error::other(format!("Asana answered HTTP {status} to {}.", path.split('?').next().unwrap_or_default()))),
    }
}

fn gid(value: &Value) -> Option<String> {
    text(&value["gid"]).map(str::to_owned)
}

async fn list(hub: &Hub, token: &str, path: &str, pages: usize) -> Result<Result<(Vec<Value>, bool), Refusal>, Error> {
    let (mut rows, mut offset) = (Vec::new(), String::new());
    for _ in 0..pages {
        let from = if offset.is_empty() { String::new() } else { format!("&offset={}", encode_uri_component(&offset)) };
        let page = match call(hub, token, Method::Get, &format!("{path}&limit={PAGE}{from}"), None).await? {
            Ok(page) => page,
            Err(refusal) => return Ok(Err(refusal)),
        };
        rows.extend(page["data"].as_array().cloned().unwrap_or_default());
        match text(&page["next_page"]["offset"]) {
            Some(next) => offset = next.to_owned(),
            None => return Ok(Ok((rows, false))),
        }
    }
    Ok(Ok((rows, true)))
}

async fn picks(hub: &Hub, token: &str, path: &str) -> Result<(Vec<Offered>, bool), Error> {
    let (rows, more) = match list(hub, token, path, PAGES).await? {
        Ok(found) => found,
        Err(refusal) if refusal.dead_token() => return Err(refusal.of_read(ABOUT.name)),
        Err(_) => return Ok((Vec::new(), false)),
    };
    let mut seen = BTreeSet::new();
    let twice: BTreeSet<_> = rows.iter().filter_map(|row| text(&row["name"])).filter(|name| !seen.insert(*name)).collect();
    let named = rows.iter().filter_map(|row| {
        let name = text(&row["name"])?;
        let name = match text(&row["team"]["name"]).filter(|_| twice.contains(name)) {
            Some(team) => format!("{name} ({team})"),
            None => name.to_owned(),
        };
        Some(Offered { id: Some(gid(row)?), name: name.chars().take(NAME).collect() })
    });
    Ok((named.collect(), more))
}

async fn me(hub: &Hub, token: &str) -> Result<(String, Vec<Offered>), Error> {
    let me = call(hub, token, Method::Get, "/users/me?opt_fields=workspaces.name", None).await?.map_err(|refusal| refusal.of_read(ABOUT.name))?;
    let person = gid(&me["data"]).ok_or_else(|| Error::other("Asana did not say who approved."))?;
    let workspaces = me["data"]["workspaces"].as_array().into_iter().flatten();
    Ok((person, workspaces.filter_map(|one| Some(Offered { id: Some(gid(one)?), name: text(&one["name"])?.to_owned() })).collect()))
}

#[async_trait]
impl Provider for Asana {
    fn about(&self) -> &'static About {
        &ABOUT
    }

    async fn workspace(&self, hub: &Hub, _answer: &Value, tokens: Tokens) -> Result<Grant, Error> {
        let (person, workspaces) = me(hub, &tokens.access).await?;
        let first = workspaces.into_iter().next().ok_or_else(|| ToolError::invalid("This Asana login is in no workspace yet. Make one in Asana, then connect again."))?;
        Ok(Grant { workspace: first.id.unwrap_or_default(), name: Some(first.name), places: Vec::new(), own_id: None, tokens: Tokens { person: Some(person), ..tokens } })
    }

    async fn ready(&self, hub: &Hub, tokens: &Tokens, _places: &JsonObject) -> Result<(), Error> {
        me(hub, &tokens.access).await.map(|_| ())
    }

    fn person(&self, answer: &Value) -> Option<String> {
        gid(&answer["data"])
    }

    async fn revoke(&self, hub: &Hub, tokens: &Tokens) -> Result<(), Error> {
        let token = tokens.refresh.as_deref().unwrap_or(&tokens.access);
        let answer = hub.call_as_app("https://app.asana.com/-/oauth_revoke", &[("token", token)]).await?;
        match answer.status {
            200..=299 => Ok(()),
            429 => Err(slow_down(ABOUT.name, &answer)),
            400 | 401 if text(&answer.json()["error"]).is_some_and(|why| !Refused(why.to_owned()).ours()) && self.refuses(hub, tokens).await? => Ok(()),
            status => Err(Error::other(format!("Asana answered HTTP {status} when we gave the access back."))),
        }
    }

    fn steps(&self, setup: &Setup) -> Vec<Tool> {
        let mut tools = making::tools(setup);
        tools.push(hooks::tool(setup));
        tools
    }

    fn also_places(&self) -> &'static [Places] {
        &ALSO
    }

    fn named_by(&self, step: &str) -> Vec<&'static Places> {
        if step == making::PROJECT.tool { ALSO.iter().collect() } else { vec![&ABOUT.places] }
    }

    fn persons_own(&self) -> bool {
        true
    }

    fn lists_late(&self) -> bool {
        true
    }

    async fn refuses(&self, hub: &Hub, tokens: &Tokens) -> Result<bool, Error> {
        Ok(call(hub, &tokens.access, Method::Get, "/users/me?opt_fields=gid", None).await?.is_err_and(|refusal| refusal.dead_token()))
    }

    async fn workspaces(&self, hub: &Hub, tokens: &Tokens) -> Result<Vec<Offered>, Error> {
        Ok(me(hub, &tokens.access).await?.1)
    }

    async fn offers(&self, hub: &Hub, tokens: &Tokens, workspace: &str) -> Result<Offers, Error> {
        let (workspace, token) = (encode_uri_component(workspace), tokens.access.as_str());
        let (projects, templates, teams) = (
            format!("/projects?workspace={workspace}&archived=false&opt_fields=name,team.name"),
            format!("/project_templates?workspace={workspace}&opt_fields=name,team.name"),
            format!("/workspaces/{workspace}/teams?opt_fields=name"),
        );
        let (projects, templates, teams) = futures::try_join!(picks(hub, token, &projects), picks(hub, token, &templates), picks(hub, token, &teams))?;
        Ok(Offers { more: projects.1 || templates.1 || teams.1, lists: vec![projects.0, templates.0, teams.0] })
    }

    fn starts(&self) -> Option<&'static str> {
        Some("asana.task-completed")
    }

    fn listens(&self) -> bool {
        true
    }

    async fn listen(&self, hub: &Hub, db: &Db, listener: &Listener, tokens: &Tokens, new: &[String]) -> Result<JsonObject, Error> {
        hooks::listen(hub, db, listener, &tokens.access, new).await
    }

    async fn dropped(&self, hub: &Hub, listener: &Listener, tokens: &Tokens) -> Result<JsonObject, Error> {
        hooks::dropped(hub, listener, &tokens.access).await
    }

    async fn stop(&self, hub: &Hub, db: &Db, listener: &Listener, tokens: Option<&Tokens>) -> Result<(), Error> {
        hooks::stop(hub, db, listener, tokens.map(|tokens| tokens.access.as_str())).await
    }

    fn front(&self, hub: &Arc<Hub>) -> Option<Arc<dyn FrontFirst>> {
        Some(Arc::new(hooks::Handshake { hub: hub.clone() }))
    }
}
