// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod api;
mod columns;
mod tools;

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::error::{Error, ToolError};
use madops_base::json::JsonObject;
use madops_base::seams::networks::str as text;
use madops_base::tool::Tool;
use madops_base::z::{self, Schema};
use serde_json::Value;

use crate::Setup;
use crate::hub::Hub;
use crate::provider::{About, Approval, Chosen, ClientAuth, Done, Grant, Offered, Places, Provider, Settings, TokenOf, Tokens};
use crate::steps::{Ask, Send};
use columns::Problem;

pub static ABOUT: About = About {
    id: "notion",
    name: "Notion",
    settings: Settings { client_id: "MADOS_NOTION_CLIENT_ID", client_secret: "MADOS_NOTION_CLIENT_SECRET", signing_secret: None },
    approval: Approval { url: "https://api.notion.com/v1/oauth/authorize", scopes: "", also: &[("response_type", "code"), ("owner", "user")] },
    token_url: "https://api.notion.com/v1/oauth/token",
    client_auth: ClientAuth::BasicJson,
    hosts: &["api.notion.com"],
    token_of: TokenOf::Approval,
    places: Places {
        key: "database",
        field: "databases",
        one: "database",
        many: "databases",
        chosen: Chosen::Afterwards,
        name: database_name,
        example: &["Leads"],
    },
    events: None,
};

fn database_name() -> Schema {
    z::string().min(1).max(2000)
}

pub struct Notion;

#[async_trait]
impl Provider for Notion {
    fn about(&self) -> &'static About {
        &ABOUT
    }

    fn headers(&self) -> &'static [(&'static str, &'static str)] {
        &[api::VERSION]
    }

    fn persons_own(&self) -> bool {
        true
    }

    fn picked_there(&self) -> bool {
        true
    }

    fn lists_late(&self) -> bool {
        true
    }

    async fn workspace(&self, hub: &Hub, answer: &Value, tokens: Tokens) -> Result<Grant, Error> {
        let workspace = text(&answer["workspace_id"]).or(answer.is_null().then_some("")).ok_or_else(|| Error::other("Notion answered the approval without a workspace."))?;
        let shown = api::databases(hub, &tokens.access).await?.ok_or_else(|| Error::other("Notion refused our token."))?;
        let places = shown.into_iter().map(|one| Offered { name: one.name, id: Some(one.id) }).collect();
        Ok(Grant { workspace: workspace.to_owned(), name: text(&answer["workspace_name"]).map(str::to_owned), places, own_id: None, tokens })
    }

    async fn refuses(&self, hub: &Hub, tokens: &Tokens) -> Result<bool, Error> {
        Ok(!api::still_good(hub, &tokens.access).await?)
    }

    async fn access_ended(&self, hub: &Hub, refresh: &str) -> Result<bool, Error> {
        Ok(!api::still_good(hub, refresh).await?)
    }

    async fn ready(&self, _hub: &Hub, _tokens: &Tokens, _databases: &JsonObject) -> Result<(), Error> {
        Ok(())
    }

    async fn revoke(&self, hub: &Hub, tokens: &Tokens) -> Result<(), Error> {
        let answer = api::revoke(hub, &tokens.access).await?;
        if answer == 200 {
            return Ok(());
        }
        for token in std::iter::once(&tokens.access).chain(&tokens.refresh) {
            if api::still_good(hub, token).await? && api::revoke(hub, token).await? != 200 {
                return Err(Error::other(format!("Notion's revoke answered HTTP {answer}.")));
            }
        }
        Ok(())
    }

    fn steps(&self, setup: &Setup) -> Vec<Tool> {
        tools::all(setup)
    }
}

fn add(input: Value) -> Send {
    let asked = Arc::new(input["columns"].clone());
    Arc::new(move |ask| {
        let asked = asked.clone();
        Box::pin(async move { add_page(&ask, &asked).await })
    })
}

async fn add_page(ask: &Ask, asked: &Value) -> Result<Done, Error> {
    let Some(found) = api::source(&ask.hub, &ask.token, &ask.place).await? else { return Ok(Done::TokenRefused) };
    let (database, source) = found.ok_or_else(|| api::gone(None))?;
    let properties = columns::fill(&columns::read(&source), asked, &database.name, false).map_err(refusal)?;
    Ok(api::add_page(&ask.hub, &ask.token, &database, properties).await?.map_or(Done::TokenRefused, |link| Done::Made { link }))
}

fn refusal(problems: Vec<Problem>) -> Error {
    let message = problems.iter().map(|problem| problem.message.as_str()).collect::<Vec<_>>().join(" ");
    let setup = problems.iter().any(|problem| problem.setup);
    let refused = problems.into_iter().fold(ToolError::invalid(message), |error, problem| error.with_field(format!("columns.{}", problem.index), problem.message));
    if setup { refused.setup_problem().into() } else { refused.into() }
}
