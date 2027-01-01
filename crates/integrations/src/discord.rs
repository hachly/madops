// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod commands;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use madops_base::error::{Error, ToolError};
use madops_base::front::log::report_error;
use madops_base::json::JsonObject;
use madops_base::record::{EXAMPLE_ID, ID, record_tool};
use madops_base::seams::networks::{Answer, Call, Method, str as text};
use madops_base::tool::{ActionClass, CopyRule, RoleAction, Tool};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::Setup;
use crate::hub::Hub;
use crate::provider::{About, Approval, Chosen, ClientAuth, Done, Grant, Offered, Places, Provider, Settings, TokenOf, Tokens, slow_down};
use crate::steps::{self, Send, Step, button_input};
use crate::tools::{permission, problems};

pub use commands::routes;

const API: &str = "https://discord.com/api/v10";
const BOT_TOKEN: &str = "MADOS_DISCORD_BOT_TOKEN";

const ADMINISTRATOR: u128 = 1 << 3;
const VIEW_CHANNEL: u128 = 1 << 10;
const SEND_MESSAGES: u128 = 1 << 11;

const TEXT_KINDS: [i64; 2] = [0, 5];
const CATEGORY: i64 = 4;

const POST_TRIES: u32 = 3;
const NO_ACCESS: &str =
    "In Discord, open the channel's settings, choose Permissions, and allow the bot to View Channel and Send Messages.";
const GONE: &str = "The channel was deleted in Discord. Choose another one in Discord's settings here, and in the workflows that post to it.";

static ABOUT: About = About {
    id: "discord",
    name: "Discord",
    settings: Settings {
        client_id: "MADOS_DISCORD_CLIENT_ID",
        client_secret: "MADOS_DISCORD_CLIENT_SECRET",
        signing_secret: Some("MADOS_DISCORD_PUBLIC_KEY"),
    },
    approval: Approval {
        url: "https://discord.com/oauth2/authorize",
        scopes: "bot applications.commands",
        also: &[("response_type", "code"), ("permissions", "3072"), ("integration_type", "0")],
    },
    token_url: "https://discord.com/api/v10/oauth2/token",
    client_auth: ClientAuth::Form,
    hosts: &["discord.com"],
    token_of: TokenOf::Workspace,
    places: Places {
        key: "channel",
        field: "channels",
        one: "channel",
        many: "channels",
        chosen: Chosen::Afterwards,
        name: channel,
        example: &["#sales", "#alerts"],
    },
    events: None,
};

const UNKNOWN_GUILD: i64 = 10004;
const MISSING_ACCESS: i64 = 50001;

static POST: Step = Step {
    tool: "discord.messages.post",
    made: "discord-post",
    event: "integrations.discord.posted",
    verb: "post",
    again: Err("Discord may already have posted this message"),
};

fn channel() -> Schema {
    z::string().min(1).max(300)
}

async fn ask_as_bot(hub: &Hub, method: Method, path: &str, json: Option<Value>) -> Result<Answer, Error> {
    let mut call = Call::new(method, format!("{API}{path}"));
    call.headers.push(("authorization".into(), format!("Bot {}", hub.setting(BOT_TOKEN)?)));
    call.headers.push(("user-agent".into(), format!("DiscordBot ({}, 1)", hub.platform.settings()?.hook_base)));
    call.json = json;
    hub.call(call).await
}

async fn as_bot(hub: &Hub, method: Method, path: &str, json: Option<Value>) -> Result<Answer, Error> {
    let answer = ask_as_bot(hub, method, path, json).await?;
    match answer.status {
        401 => Err(hub.settings_refused(&format!("it refused {BOT_TOKEN}"))),
        429 => Err(slow_down(ABOUT.name, &answer)),
        status @ 500.. => Err(Error::other(format!("Discord answered HTTP {status}."))),
        _ => Ok(answer),
    }
}

async fn seen(hub: &Hub, path: &str) -> Result<Option<Value>, Error> {
    let answer = as_bot(hub, Method::Get, path, None).await?;
    match answer.status {
        200 => Ok(Some(answer.json())),
        403 | 404 => Ok(None),
        status => Err(Error::other(format!("Discord answered HTTP {status} (code {}).", answer.json()["code"]))),
    }
}

async fn left(hub: &Hub, guild: &str) -> Result<bool, Error> {
    let answer = as_bot(hub, Method::Get, &format!("/guilds/{guild}"), None).await?;
    match (answer.status, answer.json()["code"].as_i64()) {
        (200, _) => Ok(false),
        (403 | 404, Some(MISSING_ACCESS | UNKNOWN_GUILD)) => Ok(true),
        (status, code) => Err(Error::other(format!("Discord answered HTTP {status} (code {code:?})."))),
    }
}

fn id_of(value: &Value) -> &str {
    text(&value["id"]).unwrap_or_default()
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn bits(value: &Value) -> u128 {
    text(value).and_then(|bits| bits.parse().ok()).unwrap_or(0)
}

fn may(guild: &Value, member: &Value, bot: &str, channel: &Value) -> u128 {
    let everyone = id_of(guild);
    let held: Vec<&str> = list(&member["roles"]).filter_map(Value::as_str).collect();
    let base = list(&guild["roles"]).filter(|role| id_of(role) == everyone || held.contains(&id_of(role))).fold(0, |all, role| all | bits(&role["permissions"]));
    if base & ADMINISTRATOR != 0 {
        return u128::MAX;
    }
    let steps: [&dyn Fn(&str) -> bool; 3] = [&|id| id == everyone, &|id| id != everyone && held.contains(&id), &|id| id == bot];
    steps.iter().fold(base, |now, applies| {
        let (deny, allow) = list(&channel["permission_overwrites"])
            .filter(|rule| applies(id_of(rule)))
            .fold((0, 0), |(deny, allow), rule| (deny | bits(&rule["deny"]), allow | bits(&rule["allow"])));
        now & !deny | allow
    })
}

fn named(channels: &Value) -> Vec<(String, &Value)> {
    let mut found: Vec<&Value> = list(channels).filter(|channel| channel["type"].as_i64().is_some_and(|kind| TEXT_KINDS.contains(&kind))).collect();
    let position = |channel: &Value| channel["position"].as_i64().unwrap_or(0);
    let categories: HashMap<&str, &Value> = list(channels).filter(|channel| channel["type"] == CATEGORY).map(|channel| (id_of(channel), channel)).collect();
    let category = |channel: &Value| categories.get(text(&channel["parent_id"]).unwrap_or_default()).copied();
    found.sort_by_key(|channel| (category(channel).map_or(-1, position), position(channel)));
    let plain = |channel: &Value| format!("#{}", text(&channel["name"]).unwrap_or_default());
    let full = |channel: &Value| match category(channel).and_then(|category| text(&category["name"])) {
        Some(category) => format!("{} ({category})", plain(channel)),
        None => plain(channel),
    };
    let count = |name: &dyn Fn(&Value) -> String| found.iter().fold(HashMap::new(), |mut all, channel| {
        *all.entry(name(channel)).or_insert(0) += 1;
        all
    });
    let (plains, fulls) = (count(&plain), count(&full));
    found
        .iter()
        .map(|&channel| {
            let name = if plains[&plain(channel)] == 1 {
                plain(channel)
            } else if fulls[&full(channel)] == 1 {
                full(channel)
            } else {
                format!("{} ({})", plain(channel), id_of(channel))
            };
            (name, channel)
        })
        .collect()
}

pub struct Discord;

#[async_trait]
impl Provider for Discord {
    fn about(&self) -> &'static About {
        &ABOUT
    }

    fn also_set(&self) -> &'static [&'static str] {
        &[BOT_TOKEN]
    }

    async fn workspace(&self, hub: &Hub, answer: &Value, tokens: Tokens) -> Result<Grant, Error> {
        let guild = &answer["guild"];
        let connecting = !answer.is_null();
        let id = if connecting {
            text(&guild["id"]).ok_or_else(|| ToolError::invalid("Discord did not say which server the bot was added to. Connect again and choose a server on Discord's screen."))?
        } else {
            &tokens.access
        };
        let channels = match seen(hub, &format!("/guilds/{id}/channels")).await? {
            Some(channels) => channels,
            None if connecting => return Err(ToolError::invalid("The bot is not in that Discord server any more. Connect again.").into()),
            None => return Err(Error::other("Discord does not show our bot this server.")),
        };
        let places = named(&channels).into_iter().map(|(name, channel)| Offered { name, id: Some(id_of(channel).to_owned()) }).collect();
        Ok(Grant { workspace: id.to_owned(), name: text(&guild["name"]).map(str::to_owned), places, own_id: None, tokens: Tokens::lasting(id) })
    }

    async fn refuses(&self, hub: &Hub, tokens: &Tokens) -> Result<bool, Error> {
        left(hub, &tokens.access).await
    }

    async fn closed(&self, hub: &Hub, tokens: &Tokens) -> Result<JsonObject, Error> {
        let id = &tokens.access;
        let me = seen(hub, "/users/@me").await?.ok_or_else(|| Error::other("Discord did not say who our bot is."))?;
        let bot = id_of(&me);
        let (guild, member, channels) = (format!("/guilds/{id}"), format!("/guilds/{id}/members/{bot}"), format!("/guilds/{id}/channels"));
        let (Some(guild), Some(member), Some(channels)) = (seen(hub, &guild).await?, seen(hub, &member).await?, seen(hub, &channels).await?) else {
            return Err(ToolError::invalid("The bot left that Discord server at the same moment. Connect again.").into());
        };
        let needed = VIEW_CHANNEL | SEND_MESSAGES;
        let shut = named(&channels).into_iter().filter(|(_, channel)| may(&guild, &member, bot, channel) & needed != needed);
        Ok(shut.map(|(_, channel)| (id_of(channel).to_owned(), format!("The bot can't post here yet. {NO_ACCESS}").into())).collect())
    }

    async fn ready(&self, hub: &Hub, tokens: &Tokens, _channels: &JsonObject) -> Result<(), Error> {
        match seen(hub, &format!("/guilds/{}", tokens.access)).await? {
            Some(_) => Ok(()),
            None => Err(ToolError::invalid("The bot left that Discord server at the same moment. Connect again.").into()),
        }
    }

    async fn revoke(&self, hub: &Hub, tokens: &Tokens) -> Result<(), Error> {
        self.leave(hub, tokens, "").await.map(|_| ())
    }

    async fn leave(&self, hub: &Hub, tokens: &Tokens, workspace: &str) -> Result<Option<String>, Error> {
        let still_there = || Some(format!("Discord did not let us take the bot out, so it may still be in {workspace}. Remove it in Discord, under Server Settings, Integrations."));
        if hub.setting(BOT_TOKEN).is_err() {
            return Ok(still_there());
        }
        match ask_as_bot(hub, Method::Delete, &format!("/users/@me/guilds/{}", tokens.access), None).await?.status {
            200..=204 | 404 => Ok(None),
            401 => Ok(still_there()),
            status => Err(Error::other(format!("Discord did not let the bot leave its server (HTTP {status})."))),
        }
    }

    fn steps(&self, setup: &Setup) -> Vec<Tool> {
        vec![
            record_tool(Tool {
                name: "discord.messages.check",
                title: "Check a saved Discord post",
                description: "Says what is wrong with a Discord post saved to go later (a workflow step), as things are set up now: a channel the Sub-account's Discord connection does not allow. Merge fields are left to when it posts. Nothing is posted.",
                input: z::object([
                    ("connectionId", z::string().max(200).optional()),
                    ("channel", z::string().max(300).optional()),
                    ("text", z::string().max(2000).optional()),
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
                title: "Post to Discord",
                description: "Posts a message to one of the channels the Sub-account's Discord connection allows, and answers the message's link. The text can mention nobody: an @everyone, a role or a person in it is shown as words and notifies no one. An optional button under it opens one Record in the app.",
                input: z::object([("connectionId", ID.clone()), ("channel", channel()), ("text", z::string().min(1).max(2000)), ("button", button_input())]),
                output: z::object([("channel", channel()), ("link", z::string()), ("postedAt", z::bounded_offset_instant())]),
                tables: vec!["integration_results"],
                action_class: ActionClass::Irreversible,
                permission: permission(RoleAction::Send),
                copy: CopyRule::not_applicable("A message, not configuration."),
                checked_by: Some("discord.messages.check"),
                examples: vec![json!({"connectionId": EXAMPLE_ID, "channel": "#alerts", "text": "New sign-up", "button": EXAMPLE_ID})],
                answer_replay: Some(setup.replay(&POST)),
                handler: setup.bind(|hub, input, ctx| async move {
                    let send = post(&input);
                    steps::make(hub, &POST, input, ctx, send).await
                }),
                ..Tool::default()
            }),
        ]
    }
}

fn post(input: &Value) -> Send {
    let message = json!({
        "content": input["text"],
        "allowed_mentions": {"parse": []},
        "enforce_nonce": true,
    });
    Arc::new(move |ask| {
        let mut message = message.clone();
        message["nonce"] = ask.key[..25].into();
        if let Some(button) = &ask.button {
            message["components"] = json!([{"type": 1, "components": [{"type": 2, "style": 5, "label": button.label, "url": button.url}]}]);
        }
        Box::pin(async move { send_message(&ask.hub, &ask.token, &ask.place, message).await })
    })
}

fn unposted(error: Error) -> Error {
    match error {
        Error::Tool(refusal) => refusal.into(),
        other => {
            report_error("asking Discord about a channel", &other.to_string());
            ToolError::internal("Discord did not answer. Try again shortly.").into()
        }
    }
}

async fn lost(hub: &Hub, guild: &str, why: &str) -> Result<Done, Error> {
    Ok(if left(hub, guild).await.map_err(unposted)? { Done::TokenRefused } else { Done::PlaceLost { why: why.to_owned() } })
}

async fn send_message(hub: &Hub, guild: &str, channel: &str, message: Value) -> Result<Done, Error> {
    let found = as_bot(hub, Method::Get, &format!("/channels/{channel}"), None).await.map_err(unposted)?;
    match found.status {
        200 if text(&found.json()["guild_id"]) == Some(guild) => {}
        200 | 404 => return lost(hub, guild, GONE).await,
        403 => return lost(hub, guild, NO_ACCESS).await,
        status => return Err(unposted(Error::other(format!("Discord answered HTTP {status} about a channel.")))),
    }
    let mut unheard = None;
    for tried in 0..POST_TRIES {
        if tried > 0 {
            tokio::time::sleep(Duration::from_millis(500 << tried)).await;
        }
        let answer = match as_bot(hub, Method::Post, &format!("/channels/{channel}/messages"), Some(message.clone())).await {
            Ok(answer) => answer,
            Err(Error::Tool(refusal)) if unheard.is_none() => return Err(refusal.into()),
            Err(error) => {
                unheard.get_or_insert(error);
                continue;
            }
        };
        let said = answer.json();
        if !matches!(answer.status, 200 | 201)
            && let Some(unheard) = unheard
        {
            return Err(unheard);
        }
        return match answer.status {
            200 | 201 => Ok(Done::Made { link: format!("https://discord.com/channels/{guild}/{channel}/{}", id_of(&said)) }),
            403 => lost(hub, guild, NO_ACCESS).await,
            404 => lost(hub, guild, GONE).await,
            status => {
                let why = format!("Discord refused the post (code {}).", said["code"].as_i64().unwrap_or(status.into()));
                Err(ToolError::invalid(format!("{why} Check the text of the message.")).with_field("text", why).into())
            }
        };
    }
    Err(unheard.unwrap_or_else(|| Error::other("Discord did not answer.")))
}
