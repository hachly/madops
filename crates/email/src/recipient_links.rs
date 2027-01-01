// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::Platform;
use madops_base::kit::{Api, LinkOutcome, LinkRequest, LinkView, RecipientLink, VisitorAnswer, as_visitor};
use madops_base::shared::words::{language_of, words};

use crate::tools::recipient::{at_its_business, link_language, link_state, stop_while_away, NOT_VALID};
use serde_json::{Value, json};

const UNSUBSCRIBE_ROUTE: &str = "/email/unsubscribe";
const PREFERENCES_ROUTE: &str = "/email/preferences/update";

fn text(data: &Value, key: &str) -> String {
    data.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

async fn view_of(platform: &Platform, token: String, unsubscribe_link: bool) -> Result<LinkView, String> {
    let data = link_state(platform, &token).await?;
    let (business, address) = (text(&data, "sendingBusiness"), text(&data, "address"));
    let language = language_of(data.get("language").and_then(Value::as_str));
    let pending = data.get("pendingConfirmation") == Some(&Value::Bool(true));
    let topics: Vec<String> = data.get("subscribed").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    let state = text(&data, "state");
    let topics = topics.join(", ");
    let say = |key: &str| words(language, key, &[("business", &business), ("address", &address), ("topics", &topics)]);
    let view = |ask: &str, said: Option<&str>, options: &[(&str, &str)]| LinkView { ask: say(ask), said: said.map(say), choices: options.iter().map(|(value, label)| ((*value).to_owned(), say(label))).collect(), language };
    if state == "stop-only" {
        return Ok(view("server.email.unsubscribeAskFrom", None, &[(if unsubscribe_link { "unsubscribe" } else { "none" }, "server.email.unsubscribe")]));
    }
    if unsubscribe_link {
        return Ok(if state == "none" && !pending {
            view("server.email.unsubscribedFrom", None, &[])
        } else {
            view("server.email.unsubscribeAskFrom", None, &[("unsubscribe", "server.email.unsubscribe")])
        });
    }
    let ask = "server.email.emailsYou";
    Ok(match state.as_str() {
        "none" if pending => view(ask, Some("server.email.confirmSent"), &[("all", "server.email.sendAgain")]),
        "none" => view(ask, Some("server.email.getsNone"), &[("all", "server.email.getItsAgain")]),
        "some" if !topics.is_empty() => view(ask, Some("server.email.getsAbout"), &[("all", "server.email.getAll"), ("none", "server.email.unsubscribe")]),
        _ => view(ask, None, &[("none", "server.email.unsubscribe")]),
    })
}

fn choices(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter().map(|(value, label)| ((*value).to_owned(), (*label).to_owned())).collect()
}

fn refused(said: String) -> LinkOutcome {
    LinkOutcome { ok: false, said, language: "en" }
}

async fn stop(api: &Api, platform: &Platform, request: &LinkRequest, token: &str) -> VisitorAnswer {
    match as_visitor(api, request, UNSUBSCRIBE_ROUTE, &json!({ "token": token })).await {
        VisitorAnswer::Refused(message) if message == NOT_VALID && stop_while_away(platform, token).await => VisitorAnswer::Ok(Value::Null),
        answer => answer,
    }
}

async fn done(platform: &Platform, token: &str, key: &str) -> LinkOutcome {
    let language = link_language(platform, token).await;
    LinkOutcome { ok: true, said: words(language, key, &[]), language }
}

pub fn email_recipient_links(api: Api, platform: Platform) -> Vec<RecipientLink> {
    let unsubscribe_api = api.clone();
    let unsubscribe_view = platform.clone();
    let (unsubscribe_done, preferences_done, confirm_view, confirm_done) = (platform.clone(), platform.clone(), platform.clone(), platform.clone());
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
                let (api, platform) = (unsubscribe_api.clone(), unsubscribe_done.clone());
                Box::pin(async move {
                    match stop(&api, &platform, &at_its_business(&platform, request, &token).await, &token).await {
                        VisitorAnswer::Refused(message) => refused(message),
                        VisitorAnswer::Ok(_) => done(&platform, &token, "server.email.unsubscribed").await,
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
                let (api, platform) = (preferences_api.clone(), preferences_done.clone());
                Box::pin(async move {
                    let subscribed = if choice == "all" { json!("all") } else { json!([]) };
                    let request = at_its_business(&platform, request, &token).await;
                    let mut answer = as_visitor(&api, &request, PREFERENCES_ROUTE, &json!({ "token": token, "subscribed": subscribed })).await;
                    if choice != "all" && matches!(answer, VisitorAnswer::Refused(_)) {
                        answer = stop(&api, &platform, &request, &token).await;
                    }
                    match answer {
                        VisitorAnswer::Refused(message) => refused(message),
                        VisitorAnswer::Ok(data) => {
                            if data.get("pendingConfirmation") == Some(&Value::Bool(true)) {
                                return done(&platform, &token, "server.email.confirmJustSent").await;
                            }
                            done(&platform, &token, if choice == "all" { "server.email.willGet" } else { "server.email.unsubscribed" }).await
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
            describe: Some(Arc::new(move |_request, token| {
                let platform = confirm_view.clone();
                Box::pin(async move {
                    let language = link_language(&platform, &token).await;
                    let say = |key: &str| words(language, key, &[]);
                    Ok(LinkView { ask: say("server.email.getAgainAsk"), said: None, choices: vec![("confirm".into(), say("server.email.subscribeAgain"))], language })
                })
            })),
            act: Arc::new(move |request, token, _choice| {
                let (api, platform) = (confirm_api.clone(), confirm_done.clone());
                Box::pin(async move {
                    match as_visitor(&api, &at_its_business(&platform, request, &token).await, PREFERENCES_ROUTE, &json!({ "token": token, "confirm": true })).await {
                        VisitorAnswer::Refused(message) => refused(message),
                        VisitorAnswer::Ok(_) => done(&platform, &token, "server.email.subscribedAgain").await,
                    }
                })
            }),
        },
    ]
}
