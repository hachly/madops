// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::error::{Error, ToolError};
use madops_base::js::encode_uri_component;
use madops_base::json::JsonObject;
use madops_base::kit::{Algorithm, Encoding};
use madops_base::record::{EXAMPLE_ID, ID, json_object, record_tool};
use madops_base::seams::networks::{Answer, Call, Method, str as text};
use madops_base::tool::{ActionClass, CopyRule, RoleAction, Tool};
use madops_base::z::{self, Schema};
#[cfg(feature = "harness")]
use serde::Deserialize;
use serde_json::{Value, json};

use crate::Setup;
use crate::hub::Hub;
use crate::provider::{
    About, Approval, Chosen, ClientAuth, Connected, Done, Events, Grant, Offered, News, Places, Provider, Settings, Signed, Told, TokenOf, Tokens, bearer, slow_down,
};
use crate::steps::{Button, Send, Step, button_input};
use crate::tools::{permission, problems};

const SCOPES: &str = "chat:write,channels:read,channels:join,channels:history";

static ABOUT: About = About {
    id: "slack",
    name: "Slack",
    settings: Settings {
        client_id: "MADOS_SLACK_CLIENT_ID",
        client_secret: "MADOS_SLACK_CLIENT_SECRET",
        signing_secret: Some("MADOS_SLACK_SIGNING_SECRET"),
    },
    approval: Approval { url: "https://slack.com/oauth/v2/authorize", scopes: SCOPES, also: &[] },
    token_url: "https://slack.com/api/oauth.v2.access",
    client_auth: ClientAuth::Basic,
    hosts: &["slack.com"],
    token_of: TokenOf::Workspace,
    places: Places {
        key: "channel",
        field: "channels",
        one: "public channel",
        many: "public channels",
        chosen: Chosen::WithApproval,
        name: channel,
        example: &["#sales", "#alerts"],
    },
    events: Some(Events {
        signed: Signed {
            header: "x-slack-signature",
            prefix: "v0=",
            timestamp: Some("x-slack-request-timestamp"),
            text: |timestamp, body| format!("v0:{timestamp}:{body}"),
            algorithm: Algorithm::Sha256,
            encoding: Encoding::Hex,
        },
        input: event,
        says: "A message in a channel the connection allows starts the workflows that start on a Slack message, with its text; it never creates or changes a Contact and never reaches Conversations.",
        example: || json!({"type": "event_callback", "team_id": "example", "event_id": "Ev1", "event": {"type": "message", "channel": "#sales", "user": "U1", "text": "Hello"}}),
    }),
};

static POST: Step = Step {
    tool: "slack.messages.post",
    made: "slack-post",
    event: "integrations.slack.posted",
    verb: "post",
    again: Err("Slack may already have posted this message"),
};

fn channel() -> Schema {
    z::string().regex("^#[a-z0-9._-]+$", None)
}

fn event() -> Schema {
    z::loose_object([
        ("type", z::string()),
        ("team_id", z::string().min(1).max(200).optional()),
        ("event_id", z::string().min(1).max(200).optional()),
        (
            "event",
            z::loose_object([
                ("type", z::string()),
                ("subtype", z::string().optional()),
                ("channel", z::string().optional()),
                ("user", z::string().optional()),
                ("text", z::string().optional()),
                ("bot_id", z::string().optional()),
            ])
            .optional(),
        ),
    ])
}

struct Refusal {
    error: String,
    answer: Answer,
}

impl Refusal {
    fn transient(&self) -> bool {
        matches!(self.error.as_str(), "ratelimited" | "internal_error" | "fatal_error" | "service_unavailable" | "request_timeout")
    }

    fn dead_token(&self) -> bool {
        matches!(self.error.as_str(), "token_revoked" | "invalid_auth" | "account_inactive" | "token_expired")
    }

    fn unwell(self, method: &str) -> Error {
        if self.error == "ratelimited" {
            return slow_down(ABOUT.name, &self.answer);
        }
        Error::other(format!("Slack's {method} failed: {}.", self.error))
    }
}

fn read(method: &str, answer: Answer) -> Result<Result<Value, Refusal>, Error> {
    if answer.status == 429 {
        return Ok(Err(Refusal { error: "ratelimited".to_owned(), answer }));
    }
    let body = answer.json();
    if answer.status != 200 || !body["ok"].is_boolean() {
        return Err(Error::other(format!("Slack's {method} answered HTTP {} without its answer.", answer.status)));
    }
    if body["ok"] == true {
        return Ok(Ok(body));
    }
    Ok(Err(Refusal { error: text(&body["error"]).unwrap_or("unknown_error").to_owned(), answer }))
}

async fn call(hub: &Hub, method: &str, form: &[(&str, &str)], token: &str) -> Result<Result<Value, Refusal>, Error> {
    let mut call = bearer(Call::new(Method::Post, format!("https://slack.com/api/{method}")), token);
    call.form = Some(form.iter().map(|&(key, value)| (key.to_owned(), value.to_owned())).collect());
    read(method, hub.call(call).await?)
}

pub struct Slack;

#[async_trait]
impl Provider for Slack {
    fn about(&self) -> &'static About {
        &ABOUT
    }

    fn starts(&self) -> Option<&'static str> {
        Some("slack.message")
    }

    async fn exchange(&self, hub: &Hub, code: &str) -> Result<Option<Grant>, Error> {
        #[cfg(feature = "harness")]
        if hub.is_bridged() {
            let granted: Option<BridgedGrant> = hub.fake("exchange", vec![code.into()]).await?;
            return Ok(granted.map(Into::into));
        }
        let redirect = hub.redirect_uri()?;
        let answer = hub.call_as_app(ABOUT.token_url, &[("code", code), ("redirect_uri", &redirect)]).await?;
        let granted = match read("oauth.v2.access", answer)? {
            Ok(body) => body,
            Err(failure) if failure.transient() => return Err(failure.unwell("oauth.v2.access")),
            Err(failure)
                if matches!(
                    failure.error.as_str(),
                    "bad_client_secret" | "invalid_client_id" | "bad_redirect_uri" | "oauth_authorization_url_mismatch"
                ) =>
            {
                return Err(hub.settings_refused(&failure.error));
            }
            Err(_) => return Ok(None),
        };
        let (Some(token), Some("bot")) = (text(&granted["access_token"]), text(&granted["token_type"])) else {
            return Err(Error::other("Slack's oauth.v2.access answered no workspace bot token."));
        };
        Ok(Some(self.workspace(hub, &granted, Tokens::lasting(token)).await?))
    }

    async fn workspace(&self, hub: &Hub, granted: &Value, tokens: Tokens) -> Result<Grant, Error> {
        let team = &granted["team"];
        let workspace = text(&team["id"]).ok_or_else(|| Error::other("Slack's oauth.v2.access answered no workspace bot token."))?;
        let mut places = Vec::new();
        let mut cursor = String::new();
        for _ in 0..50 {
            let mut form = vec![("types", "public_channel"), ("exclude_archived", "true"), ("limit", "200")];
            if !cursor.is_empty() {
                form.push(("cursor", &cursor));
            }
            let listed = call(hub, "conversations.list", &form, &tokens.access).await?.map_err(|e| e.unwell("conversations.list"))?;
            for channel in listed["channels"].as_array().into_iter().flatten() {
                if let (Some(name), Some(id)) = (text(&channel["name"]), text(&channel["id"]))
                    && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
                {
                    places.push(Offered { name: format!("#{name}"), id: Some(id.to_owned()) });
                }
            }
            let Some(next) = text(&listed["response_metadata"]["next_cursor"]) else { break };
            cursor = next.to_owned();
        }
        Ok(Grant { workspace: workspace.into(), name: text(&team["name"]).map(str::to_owned), places, own_id: None, tokens })
    }

    async fn ready(&self, hub: &Hub, tokens: &Tokens, channels: &JsonObject) -> Result<(), Error> {
        #[cfg(feature = "harness")]
        if hub.is_bridged() {
            return Ok(());
        }
        for (name, id) in channels {
            let form = [("channel", id.as_str().unwrap_or_default())];
            if let Err(refused) = call(hub, "conversations.join", &form, &tokens.access).await? {
                if refused.transient() {
                    return Err(refused.unwell("conversations.join"));
                }
                return Err(ToolError::invalid(format!("Slack did not let our Slack app join {name} ({}).", refused.error))
                    .with_field("channels", format!("Slack did not let our Slack app join {name}."))
                    .into());
            }
        }
        Ok(())
    }

    async fn revoke(&self, hub: &Hub, tokens: &Tokens) -> Result<(), Error> {
        #[cfg(feature = "harness")]
        if hub.is_bridged() {
            return hub.fake("revoke", vec![tokens.access.clone().into()]).await;
        }
        match call(hub, "auth.revoke", &[], &tokens.access).await? {
            Ok(body) if body["revoked"] == true => Ok(()),
            Ok(_) => Err(Error::other("Slack's auth.revoke did not say it revoked the token.")),
            Err(e) if e.dead_token() => Ok(()),
            Err(e) => Err(e.unwell("auth.revoke")),
        }
    }

    async fn greet(&self, hub: &Hub, tokens: &Tokens, channel: &str, connected: &Connected) -> Result<(), Error> {
        let [person, brand, sub_account] = [&connected.person, &connected.brand, &connected.sub_account].map(|name| escaped(name));
        let hello = format!("{person} connected this channel to {sub_account} in {brand}. Workflows there can post here, and messages here can start them.");
        match send_message(hub, &tokens.access, channel, &hello, None).await? {
            Done::Made { .. } | Done::Linked(_) => Ok(()),
            Done::PlaceLost { why } => Err(Error::other(why)),
            Done::TokenRefused => Err(Error::other("Slack refused the token it had just given.")),
        }
    }

    fn challenge(&self, event: &Value) -> Option<String> {
        if event["type"] == "block_actions" {
            return Some(String::new());
        }
        let challenge = event["challenge"].as_str().filter(|challenge| !challenge.is_empty() && challenge.len() <= 500)?;
        (event["type"] == "url_verification").then(|| challenge.to_owned())
    }

    fn hear(&self, input: &Value) -> Option<Told> {
        let event = &input["event"];
        let news = match event["type"].as_str() {
            _ if input["type"] != "event_callback" => News::Nothing,
            Some("message") => heard_message(event),
            Some("app_uninstalled") => access_ended(input),
            Some("tokens_revoked") if event["tokens"]["bot"].as_array().is_some_and(|bots| !bots.is_empty()) => access_ended(input),
            _ => News::Nothing,
        };
        Some(Told { workspace: input["team_id"].as_str()?.to_owned(), event_id: input["event_id"].as_str()?.to_owned(), news })
    }

    fn steps(&self, setup: &Setup) -> Vec<Tool> {
        vec![
            record_tool(Tool {
                name: "slack.messages.check",
                title: "Check a saved Slack post",
                description: "Says what is wrong with a Slack post saved to go later (a workflow step), as things are set up now: a channel the Sub-account's Slack connection does not allow. Merge fields are left to when it posts. Nothing is posted.",
                input: z::object([
                    ("connectionId", z::string().max(200).optional()),
                    ("channel", z::string().max(200).optional()),
                    ("text", z::string().max(4000).optional()),
                    ("button", z::string().max(200).optional()),
                ]),
                output: problems(),
                action_class: ActionClass::Read,
                permission: permission(RoleAction::View),
                copy: CopyRule::not_applicable("A check, not configuration."),
                examples: vec![json!({"connectionId": EXAMPLE_ID, "channel": "#alerts"})],
                handler: setup.check(),
                ..Tool::default()
            }),
            record_tool(Tool {
                name: POST.tool,
                title: "Post to Slack",
                description: "Posts a message to one of the channels the Sub-account's Slack connection allows, with a button that opens a Record if you name one, and answers the message's link.",
                input: z::object([("connectionId", ID.clone()), ("channel", channel()), ("text", z::string().min(1).max(4000)), ("button", button_input())]),
                output: z::object([("channel", channel()), ("link", z::string()), ("postedAt", z::bounded_offset_instant())]),
                tables: vec!["integration_results"],
                action_class: ActionClass::Irreversible,
                permission: permission(RoleAction::Send),
                copy: CopyRule::not_applicable("A message, not configuration."),
                checked_by: Some("slack.messages.check"),
                examples: vec![json!({"connectionId": EXAMPLE_ID, "channel": "#alerts", "text": "New sign-up"})],
                answer_replay: Some(setup.replay(&POST)),
                handler: setup.make(&POST, post),
                ..Tool::default()
            }),
        ]
    }

    #[cfg(feature = "harness")]
    fn bridged(&self) -> bool {
        true
    }
}

fn heard_message(event: &Value) -> News {
    let from_a_person =
        event.get("bot_id").is_none() && matches!(event["subtype"].as_str().unwrap_or(""), "" | "me_message" | "thread_broadcast" | "file_share");
    match event["channel"].as_str().filter(|_| from_a_person) {
        Some(channel) => News::InPlace {
            place: channel.to_owned(),
            event: "integrations.slack.message",
            facts: json_object(&json!({"text": event["text"].as_str().unwrap_or(""), "user": event["user"]})),
        },
        None => News::Nothing,
    }
}

fn access_ended(input: &Value) -> News {
    input["event_time"].as_i64().map_or(News::Nothing, |seconds| News::AccessEnded { at: seconds * 1000 })
}

fn post(input: Value) -> Send {
    let message = input["text"].as_str().unwrap_or_default().to_owned();
    Arc::new(move |ask| {
        let message = message.clone();
        Box::pin(async move { send_message(&ask.hub, &ask.token, &ask.place, &message, ask.button.as_ref()).await })
    })
}

fn escaped(name: &str) -> String {
    name.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn with_button(message: &str, button: &Button) -> Value {
    const SECTION: usize = 3000;
    let mut blocks = Vec::new();
    let mut rest = message;
    while let Some((most, _)) = rest.char_indices().nth(SECTION) {
        let cut = rest[..most].rfind('\n').or_else(|| rest[..most].rfind(' ')).filter(|at| *at > 0).unwrap_or(most);
        blocks.push(&rest[..cut]);
        rest = &rest[cut..];
    }
    blocks.push(rest);
    let sections = blocks.into_iter().filter(|part| !part.trim().is_empty());
    let mut blocks: Vec<Value> = sections.map(|part| json!({"type": "section", "expand": true, "text": {"type": "mrkdwn", "text": part}})).collect();
    blocks.push(json!({"type": "actions", "elements": [
        {"type": "button", "action_id": "open-record", "text": {"type": "plain_text", "text": button.label}, "url": button.url}
    ]}));
    blocks.into()
}

async fn send_message(hub: &Hub, token: &str, channel: &str, message: &str, button: Option<&Button>) -> Result<Done, Error> {
    #[cfg(feature = "harness")]
    if hub.is_bridged() {
        let mut args: Vec<Value> = vec![token.into(), channel.into(), message.into()];
        args.extend(button.map(|button| json!({"label": button.label, "url": button.url})));
        let sent: Value = hub.fake("post", args).await?;
        return Ok(if sent.get("revoked").is_some() { Done::TokenRefused } else { Done::Made { link: serde_json::from_value(sent["link"].clone())? } });
    }
    let blocks = button.map(|button| with_button(message, button).to_string());
    let mut form = vec![("channel", channel), ("text", message)];
    form.extend(blocks.as_deref().map(|blocks| ("blocks", blocks)));
    let sent = match call(hub, "chat.postMessage", &form, token).await? {
        Ok(body) => body,
        Err(e) if e.dead_token() => return Ok(Done::TokenRefused),
        Err(e) if e.transient() => return Err(e.unwell("chat.postMessage")),
        Err(e) => {
            let message = format!("Slack refused the post ({}).", e.error);
            return Err(ToolError::invalid(format!("{message} Check the channel in Slack, or connect Slack again."))
                .with_field("channel", message)
                .setup_problem()
                .into());
        }
    };
    let at = text(&sent["ts"]).unwrap_or("");
    let posted_to = text(&sent["channel"]).unwrap_or(channel);
    let found = call(hub, "chat.getPermalink", &[("channel", posted_to), ("message_ts", at)], token).await;
    if let Ok(Ok(body)) = found
        && let Some(link) = text(&body["permalink"]).filter(|v| v.starts_with("https://"))
    {
        return Ok(Done::Made { link: link.into() });
    }
    Ok(Done::Made { link: format!("https://slack.com/archives/{}/p{}", encode_uri_component(posted_to), at.replacen('.', "", 1)) })
}

#[cfg(feature = "harness")]
#[derive(Deserialize)]
struct BridgedGrant {
    workspace: String,
    name: Option<String>,
    channels: Vec<String>,
    #[serde(default)]
    ids: std::collections::BTreeMap<String, String>,
    token: String,
}

#[cfg(feature = "harness")]
impl From<BridgedGrant> for Grant {
    fn from(granted: BridgedGrant) -> Self {
        let places = granted.channels.into_iter().map(|name| Offered { id: granted.ids.get(&name).cloned(), name }).collect();
        Self { workspace: granted.workspace, name: granted.name, places, own_id: None, tokens: Tokens::lasting(granted.token) }
    }
}
