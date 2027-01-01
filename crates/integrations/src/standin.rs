// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::OutsideAgain;
use madops_base::error::Error;
use madops_base::json::JsonObject;
use madops_base::kit::{Algorithm, Encoding};
use madops_base::record::{EXAMPLE_ID, ID, json_object, record_tool};
use madops_base::seams::networks::{Answer, Call, Method, str as text};
use madops_base::tool::{ActionClass, CopyRule, RoleAction, Tool};
use madops_base::z;
use serde_json::{Value, json};

use crate::Setup;
use crate::hub::Hub;
use crate::provider::{About, Approval, Chosen, ClientAuth, Done, Events, Grant, News, Offered, Places, Provider, Settings, Signed, Told, TokenOf, Tokens, bearer, slow_down};
use crate::steps::{Send, Step};
use crate::tools::{permission, problems};

const fn about(token_of: TokenOf) -> About {
    About {
        id: "standin",
        name: "Stand-in",
        settings: Settings {
            client_id: "MADOS_STANDIN_CLIENT_ID",
            client_secret: "MADOS_STANDIN_CLIENT_SECRET",
            signing_secret: Some("MADOS_STANDIN_SIGNING_SECRET"),
        },
        approval: Approval { url: "https://standin.example/approve", scopes: "tasks", also: &[("response_type", "code")] },
        token_url: "https://standin.example/token",
        client_auth: ClientAuth::Form,
        hosts: &["standin.example"],
        token_of,
        places: Places { key: "project", field: "projects", one: "project", many: "projects", chosen: Chosen::WithApproval, name: || z::string().min(1).max(100), example: &["Launch"] },
        events: Some(Events {
            signed: Signed {
                header: "x-standin-signature",
                prefix: "",
                timestamp: Some("x-standin-timestamp"),
                text: |timestamp, body| format!("{timestamp}.{body}"),
                algorithm: Algorithm::Sha256,
                encoding: Encoding::Hex,
            },
            input: || z::loose_object([("workspace", z::string()), ("id", z::string()), ("type", z::string())]),
            says: "A task made in a project the connection allows is told on.",
            example: || json!({"workspace": "example", "id": "1", "type": "task", "project": "Launch", "title": "Hello"}),
        }),
    }
}

static SHARED: About = about(TokenOf::Workspace);
static OWN: About = about(TokenOf::Approval);

static CREATE: Step = Step {
    tool: "standin.tasks.create",
    made: "standin-task",
    event: "integrations.standin.created",
    verb: "create tasks",
    again: Ok(OutsideAgain::KeptAnswers),
};

pub fn asked_for() -> Option<Arc<dyn Provider>> {
    match std::env::var("MADOS_STANDIN_PROVIDER").ok()?.as_str() {
        "workspace" => Some(Arc::new(StandIn(&SHARED))),
        "approval" => Some(Arc::new(StandIn(&OWN))),
        _ => None,
    }
}

struct StandIn(&'static About);

async fn ask(hub: &Hub, path: &str, token: &str, json: Value) -> Result<Answer, Error> {
    let mut call = bearer(Call::new(Method::Post, format!("https://standin.example{path}")), token);
    call.json = Some(json);
    let answer = hub.call(call).await?;
    match answer.status {
        429 => Err(slow_down(hub.about.name, &answer)),
        200..=204 | 401 => Ok(answer),
        status => Err(Error::other(format!("The stand-in answered HTTP {status}."))),
    }
}

#[async_trait]
impl Provider for StandIn {
    fn about(&self) -> &'static About {
        self.0
    }

    async fn workspace(&self, hub: &Hub, _answer: &Value, tokens: Tokens) -> Result<Grant, Error> {
        let found = ask(hub, "/workspace", &tokens.access, json!({})).await?.json();
        let places = found["projects"].as_object().into_iter().flatten().map(|(name, id)| Offered { name: name.clone(), id: text(id).map(str::to_owned) }).collect();
        let workspace = text(&found["id"]).ok_or_else(|| Error::other("The stand-in named no workspace."))?;
        Ok(Grant { workspace: workspace.into(), name: text(&found["name"]).map(str::to_owned), places, own_id: None, tokens })
    }

    async fn ready(&self, hub: &Hub, tokens: &Tokens, _places: &JsonObject) -> Result<(), Error> {
        match ask(hub, "/workspace", &tokens.access, json!({})).await?.status {
            401 => Err(Error::other("The stand-in took the token back at once.")),
            _ => Ok(()),
        }
    }

    async fn revoke(&self, hub: &Hub, tokens: &Tokens) -> Result<(), Error> {
        ask(hub, "/revoke", &tokens.access, json!({"refresh": tokens.refresh})).await.map(|_| ())
    }

    fn hear(&self, event: &Value) -> Option<Told> {
        let news = match event["type"].as_str()? {
            "task" => News::InPlace { place: text(&event["project"])?.to_owned(), event: "integrations.standin.task", facts: json_object(&json!({"title": event["title"]})) },
            "removed" => News::AccessEnded { at: event["at"].as_i64()? },
            _ => News::Nothing,
        };
        Some(Told { workspace: text(&event["workspace"])?.to_owned(), event_id: text(&event["id"])?.to_owned(), news })
    }

    fn steps(&self, setup: &Setup) -> Vec<Tool> {
        vec![
            record_tool(Tool {
                name: "standin.tasks.check",
                title: "Check a saved stand-in task",
                description: "Says what is wrong with a stand-in task saved to be made later.",
                input: z::object([("connectionId", z::string().max(200).optional()), ("project", z::string().max(200).optional()), ("title", z::string().max(200).optional())]),
                output: problems(),
                action_class: ActionClass::Read,
                permission: permission(RoleAction::View),
                copy: CopyRule::not_applicable("A check, not configuration."),
                examples: vec![json!({"connectionId": EXAMPLE_ID, "project": "Launch"})],
                handler: setup.check(),
                ..Tool::default()
            }),
            record_tool(Tool {
                name: CREATE.tool,
                title: "Make a stand-in task",
                description: "Makes a task in one of the projects the Sub-account's stand-in connection allows, and answers its link.",
                input: z::object([("connectionId", ID.clone()), ("project", (self.0.places.name)()), ("title", z::string().min(1).max(200))]),
                output: z::object([("project", z::string()), ("link", z::string()), ("postedAt", z::bounded_offset_instant())]),
                tables: vec!["integration_results"],
                action_class: ActionClass::Irreversible,
                permission: permission(RoleAction::Send),
                copy: CopyRule::not_applicable("A task elsewhere, not configuration."),
                checked_by: Some("standin.tasks.check"),
                examples: vec![json!({"connectionId": EXAMPLE_ID, "project": "Launch", "title": "Call Ada"})],
                answer_replay: Some(setup.replay(&CREATE)),
                handler: setup.make(&CREATE, create),
                ..Tool::default()
            }),
        ]
    }
}

fn create(input: Value) -> Send {
    Arc::new(move |asked| {
        let title = input["title"].clone();
        Box::pin(async move {
            let answer = ask(&asked.hub, "/tasks", &asked.token, json!({"project": asked.place, "title": title, "key": asked.key})).await?;
            if answer.status == 401 {
                return Ok(Done::TokenRefused);
            }
            let link = text(&answer.json()["link"]).ok_or_else(|| Error::other("The stand-in gave no link."))?.to_owned();
            Ok(Done::Made { link })
        })
    })
}
