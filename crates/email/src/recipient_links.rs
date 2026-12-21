// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::Platform;
use madops_base::kit::{Api, LinkOutcome, LinkView, RecipientLink, VisitorAnswer, as_visitor};

use crate::tools::recipient::link_state;
use serde_json::{Value, json};

const UNSUBSCRIBE_ROUTE: &str = "/email/unsubscribe";
const PREFERENCES_ROUTE: &str = "/email/preferences/update";

fn text(data: &Value, key: &str) -> String {
    data.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

async fn view_of(platform: &Platform, token: String, unsubscribe_link: bool) -> Result<LinkView, String> {
    let now = platform.now();
    let data = platform.database.system(|db| async move { Ok::<_, madops_base::error::Error>(link_state(&db, &token, now).await) }).await.map_err(|error| error.to_string())??;
    let (business, address) = (text(&data, "sendingBusiness"), text(&data, "address"));
    let pending = data.get("pendingConfirmation") == Some(&Value::Bool(true));
    let topics: Vec<String> = data.get("subscribed").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    let state = text(&data, "state");
    if unsubscribe_link {
        return Ok(if state == "none" {
            LinkView { ask: format!("You're unsubscribed from {business}"), said: None, choices: Vec::new() }
        } else {
            LinkView { ask: format!("Unsubscribe {address} from {business}'s marketing email?"), said: None, choices: choices(&[("unsubscribe", "Unsubscribe")]) }
        });
    }
    let ask = format!("{business} emails you at {address}");
    Ok(match state.as_str() {
        "none" if pending => LinkView { ask, said: Some("Confirm from the email we sent you".to_owned()), choices: choices(&[("all", "Send the email again")]) },
        "none" => LinkView { ask, said: Some("You get none of its marketing email".to_owned()), choices: choices(&[("all", "Get its marketing email again")]) },
        "some" if !topics.is_empty() => LinkView {
            ask,
            said: Some(format!("You get its marketing email about {} only", topics.join(", "))),
            choices: choices(&[("all", "Get all its marketing email"), ("none", "Unsubscribe")]),
        },
        _ => LinkView { ask, said: None, choices: choices(&[("none", "Unsubscribe")]) },
    })
}

fn choices(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter().map(|(value, label)| ((*value).to_owned(), (*label).to_owned())).collect()
}

fn refused(said: String) -> LinkOutcome {
    LinkOutcome { ok: false, said }
}

fn done(said: impl Into<String>) -> LinkOutcome {
    LinkOutcome { ok: true, said: said.into() }
}

pub fn email_recipient_links(api: Api, platform: Platform) -> Vec<RecipientLink> {
    let unsubscribe_api = api.clone();
    let unsubscribe_view = platform.clone();
    let preferences_api = api.clone();
    let preferences_view = platform;
    let confirm_api = api;
    vec![
        RecipientLink {
            path: "/email/unsubscribe".into(),
            ask: "Unsubscribe from this marketing email?".into(),
            choices: choices(&[("unsubscribe", "Unsubscribe")]),
            one_click: true,
            describe: Some(Arc::new(move |_request, token| {
                let platform = unsubscribe_view.clone();
                Box::pin(async move { view_of(&platform, token, true).await })
            })),
            act: Arc::new(move |request, token, _choice| {
                let api = unsubscribe_api.clone();
                Box::pin(async move {
                    match as_visitor(&api, &request, UNSUBSCRIBE_ROUTE, &json!({ "token": token })).await {
                        VisitorAnswer::Refused(message) => refused(message),
                        VisitorAnswer::Ok(_) => done("You're unsubscribed"),
                    }
                })
            }),
        },
        RecipientLink {
            path: "/email/preferences".into(),
            ask: "Your email preferences".into(),
            choices: choices(&[("none", "Unsubscribe from all marketing email"), ("all", "Get marketing email again")]),
            one_click: false,
            describe: Some(Arc::new(move |_request, token| {
                let platform = preferences_view.clone();
                Box::pin(async move { view_of(&platform, token, false).await })
            })),
            act: Arc::new(move |request, token, choice| {
                let api = preferences_api.clone();
                Box::pin(async move {
                    let subscribed = if choice == "all" { json!("all") } else { json!([]) };
                    match as_visitor(&api, &request, PREFERENCES_ROUTE, &json!({ "token": token, "subscribed": subscribed })).await {
                        VisitorAnswer::Refused(message) => refused(message),
                        VisitorAnswer::Ok(data) => {
                            if data.get("pendingConfirmation") == Some(&Value::Bool(true)) {
                                return done("Confirm from the email we just sent");
                            }
                            done(if choice == "all" { "You'll get marketing email again" } else { "You're unsubscribed" })
                        }
                    }
                })
            }),
        },
        RecipientLink {
            path: "/email/confirm".into(),
            ask: "Get marketing email again?".into(),
            choices: choices(&[("confirm", "Subscribe again")]),
            one_click: false,
            describe: None,
            act: Arc::new(move |request, token, _choice| {
                let api = confirm_api.clone();
                Box::pin(async move {
                    match as_visitor(&api, &request, PREFERENCES_ROUTE, &json!({ "token": token, "confirm": true })).await {
                        VisitorAnswer::Refused(message) => refused(message),
                        VisitorAnswer::Ok(_) => done("You're subscribed again"),
                    }
                })
            }),
        },
    ]
}
