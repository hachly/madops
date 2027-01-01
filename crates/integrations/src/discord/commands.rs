// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use axum::http::Method;
use madops_base::Platform;
use madops_base::error::Error;
use madops_base::front::log::report_error;
use madops_base::front::{Answer, Incoming, Reply, routes::routes as front_routes, start::url_host};
use madops_base::identity::ed25519::ed25519_verify;
use madops_base::kit::ingress::is_recent_timestamp;
use madops_base::seams::declared::brands::brands;
use madops_base::shared::domain_name;
use serde_json::{Value, json};

use crate::hub::Hub;
use crate::tokens::holders;

const PATH: &str = "/discord/interactions";
const COMMAND: &str = "madops";
const MOST_BYTES: usize = 256 * 1024;
const MOST_BUTTONS: usize = 5;

const PING: i64 = 1;
const COMMAND_USED: i64 = 2;
const PONG: i64 = 1;
const MESSAGE: i64 = 4;
const TO_THEM_ALONE: i64 = 1 << 6;

pub fn routes(platform: &Platform, hub: Option<Arc<Hub>>) -> axum::Router {
    let routes = front_routes(platform);
    let Some(hub) = hub.filter(|hub| hub.has_app()) else { return routes.done() };
    let host = platform.settings().ok().and_then(|settings| url_host(&settings.hook_base));
    routes.on(Method::POST, PATH, Some(Arc::new(move |given| host.as_deref() == Some(given))), move |request| answer(hub.clone(), request)).done()
}

fn bytes_of(hex: &str) -> Option<Vec<u8>> {
    let digits: Vec<u32> = hex.chars().map(|digit| digit.to_digit(16)).collect::<Option<_>>()?;
    (digits.len() % 2 == 0).then(|| digits.chunks(2).map(|pair| (pair[0] * 16 + pair[1]) as u8).collect())
}

fn genuine(request: &Incoming, body: &[u8], public_key: &str, now: i64) -> bool {
    let (Some(signature), Some(sent)) = (request.header("x-signature-ed25519"), request.header("x-signature-timestamp")) else { return false };
    let (Some(key), Some(signature)) = (bytes_of(public_key), bytes_of(&signature)) else { return false };
    ed25519_verify(&key, &[sent.as_bytes(), body].concat(), &signature) && is_recent_timestamp(&sent, now)
}

async fn answer(hub: Arc<Hub>, request: Incoming) -> Answer {
    let body = request.body.clone().map(|body| body.to_vec()).unwrap_or_default();
    if body.len() > MOST_BYTES {
        return Reply::default().empty(413);
    }
    let key = hub.signing_secret().await.ok().flatten().unwrap_or_default();
    if !genuine(&request, &body, &key, hub.now()) {
        return Reply::default().empty(401);
    }
    let Ok(used) = serde_json::from_slice::<Value>(&body) else { return Reply::default().empty(400) };
    match used["type"].as_i64() {
        Some(PING) => Reply::default().json(200, &json!({"type": PONG})),
        Some(COMMAND_USED) if used["data"]["name"] == COMMAND => match command(&hub, &used).await {
            Ok(said) => Reply::default().json(200, &said),
            Err(error) => {
                report_error("answering Discord's command", &error.to_string());
                Reply::default().empty(500)
            }
        },
        _ => Reply::default().empty(400),
    }
}

async fn command(hub: &Hub, used: &Value) -> Result<Value, Error> {
    let mut hosts: Vec<String> = Vec::new();
    let mut connected = false;
    if let (Some(guild), Some(brands)) = (used["guild_id"].as_str(), brands(&hub.platform.seams)) {
        for holder in holders(hub, guild).await? {
            connected = true;
            let host = brands.app_host(&holder.place.account_id, Some(&holder.place.sub_account_id), true).await?;
            if let Some(host) = host.filter(|host| domain_name::routable(host) && !hosts.contains(host)) {
                hosts.push(host);
            }
            if hosts.len() == MOST_BUTTONS {
                break;
            }
        }
    }
    if hosts.is_empty() {
        let settings = hub.platform.settings()?;
        let host = settings.app_hosts.first().cloned().or_else(|| url_host(&settings.hook_base));
        hosts.push(host.ok_or_else(|| Error::other("This server has no app address for Discord's command."))?);
    }
    let link = |label: &str, url: String| json!({"type": 2, "style": 5, "label": label, "url": url});
    let (said, buttons) = match hosts.as_slice() {
        [host, ..] if !connected => (
            "This Discord server isn't connected yet. Connect it, choose its channels, and workflows can post here.",
            vec![link("Connect Discord", format!("https://{host}/connect/discord"))],
        ),
        [host] => ("This Discord server is connected. Open the app to see your workflows and Contacts.", vec![link("Open the app", format!("https://{host}/"))]),
        many => ("This Discord server is connected to more than one app. Open yours.", many.iter().map(|host| link(&host.chars().take(80).collect::<String>(), format!("https://{host}/"))).collect()),
    };
    Ok(json!({"type": MESSAGE, "data": {
        "content": said,
        "flags": TO_THEM_ALONE,
        "allowed_mentions": {"parse": []},
        "components": [{"type": 1, "components": buttons}],
    }}))
}
