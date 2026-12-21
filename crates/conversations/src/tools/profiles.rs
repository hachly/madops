// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use madops_base::context::{Ctx, OutsideAgain, OutsideOptions};
use madops_base::error::Error;
use madops_base::record::util::EXAMPLE_ID;
use madops_base::record::{db_of, not_found, place_of, record_tool};
use madops_base::seams::declared::conversations::{ChannelProfile, ChannelProvider, ProfileAsk, channel_provider_for};
use madops_base::shared::js::{slice, to_lower, trim};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use regex::Regex;
use serde_json::{Value, json};
use tokio::sync::OnceCell;

use crate::deps::{Deps, deps_of};
use crate::schemas::{contact_profile, id};
use crate::store::{MODULE, sees_contact};
use crate::tools::channels::account_key;
use crate::util::{arr, id_of, p, rows_of, s, text};

const PROFILE_CHANNELS: [&str; 2] = ["facebook", "instagram"];
const PROFILE_KEPT_MS: i64 = 10 * 60_000;
const PROFILE_RETRY_MS: i64 = 60_000;
const PROFILES_KEPT: usize = 5_000;
const MOST_ASKS: usize = 4;
const PICTURE_HOSTS: [&str; 3] = ["fbcdn.net", "fbsbx.com", "cdninstagram.com"];

static USERNAME: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Za-z0-9._]{1,30}$").expect("username pattern"));

#[derive(Clone)]
enum Asked {
    Profile(ChannelProfile),
    Nothing,
    Unasked,
}

struct KeptProfile {
    until: Mutex<i64>,
    provider: Arc<dyn ChannelProvider>,
    ask: ProfileAsk,
    answer: OnceCell<Asked>,
}

static PROFILES: LazyLock<Mutex<Vec<(String, Arc<KeptProfile>)>>> = LazyLock::new(|| Mutex::new(Vec::new()));

fn until_of(entry: &KeptProfile) -> i64 {
    *entry.until.lock().unwrap_or_else(PoisonError::into_inner)
}

fn held_profile(key: &str, now: i64) -> Option<Arc<KeptProfile>> {
    let kept = PROFILES.lock().unwrap_or_else(PoisonError::into_inner);
    kept.iter().find(|(k, _)| k == key).map(|(_, e)| e.clone()).filter(|e| until_of(e) > now)
}

fn keep_profile(key: &str, now: i64, provider: Arc<dyn ChannelProvider>, ask: ProfileAsk) -> Arc<KeptProfile> {
    let entry = Arc::new(KeptProfile { until: Mutex::new(now + PROFILE_KEPT_MS), provider, ask, answer: OnceCell::new() });
    let mut kept = PROFILES.lock().unwrap_or_else(PoisonError::into_inner);
    kept.retain(|(k, _)| k != key);
    kept.push((key.to_owned(), entry.clone()));
    let mut at = 0;
    while at < kept.len() {
        if kept.len() <= PROFILES_KEPT && until_of(&kept[at].1) > now {
            break;
        }
        if kept[at].0 == key {
            at += 1;
        } else {
            kept.remove(at);
        }
    }
    entry
}

async fn answer_of(entry: &KeptProfile, deps: &Deps) -> Asked {
    entry
        .answer
        .get_or_init(|| async {
            let asked = match entry.provider.profile(&entry.ask).await {
                None | Some(Ok(None)) => Asked::Nothing,
                Some(Ok(Some(profile))) => Asked::Profile(profile),
                Some(Err(_)) => Asked::Unasked,
            };
            if !matches!(asked, Asked::Profile(_)) {
                let mut until = entry.until.lock().unwrap_or_else(PoisonError::into_inner);
                *until = (*until).min(deps.now() + PROFILE_RETRY_MS);
            }
            asked
        })
        .await
        .clone()
}

fn picture(url: Option<&str>) -> Option<String> {
    let parsed = madops_base::front::start::whatwg_url(url?)?;
    let host = to_lower(&parsed.hostname);
    let allowed = PICTURE_HOSTS.iter().any(|h| host == *h || host.ends_with(&format!(".{h}")));
    (parsed.protocol == "https:" && allowed).then_some(parsed.href)
}

fn profile_out(channel: &str, channel_account_id: &str, got: Option<&ChannelProfile>) -> Value {
    let Some(got) = got else {
        return json!({ "channel": channel, "channelAccountId": channel_account_id, "found": false, "name": null, "username": null, "pictureUrl": null, "profileUrl": null, "followerCount": null, "verified": null, "followsYou": null, "youFollow": null });
    };
    let parts: Vec<&str> = [got.first_name.as_deref(), got.last_name.as_deref()].into_iter().flatten().filter(|part| !trim(part).is_empty()).collect();
    let joined = parts.join(" ");
    let name = trim(&joined);
    let username = got.username.clone().filter(|u| channel == "instagram" && USERNAME.is_match(u));
    json!({
        "channel": channel,
        "channelAccountId": channel_account_id,
        "found": true,
        "name": if name.is_empty() { None } else { Some(slice(name, 0, Some(200))) },
        "username": username,
        "pictureUrl": picture(got.picture_url.as_deref()),
        "profileUrl": username.as_ref().map(|u| format!("https://www.instagram.com/{u}/")),
        "followerCount": got.follower_count.map(z::number_value),
        "verified": got.verified,
        "followsYou": got.follows_business,
        "youFollow": got.business_follows,
    })
}

async fn get_profiles(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = input.get("contactId").and_then(Value::as_str).unwrap_or("").to_owned();
    if !sees_contact(&ctx, db, &place, &contact_id).await? {
        return Err(not_found().into());
    }
    let handles = rows_of(
        db,
        "SELECT a.*, h.handle AS person FROM channel_handles h
           JOIN channel_accounts a ON a.sub_account_id = h.sub_account_id AND a.account_id = h.account_id AND a.id = h.channel_account_id
          WHERE h.sub_account_id = $1 AND h.account_id = $2 AND h.contact_id = $3 AND a.channel = ANY ($4::text[]) AND a.status <> 'disconnected' AND a.deleted_at IS NULL
          ORDER BY a.created_at, a.id, h.created_at DESC LIMIT 10",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(contact_id.as_str()), arr(&PROFILE_CHANNELS)],
    )
    .await?;
    let mut asks: Vec<(String, String, Arc<KeptProfile>)> = Vec::new();
    for h in &handles {
        if asks.len() >= MOST_ASKS {
            break;
        }
        let channel = s(h, "channel");
        let provider = channel_provider_for(&deps.providers().await?, &channel, &s(h, "sub_account_id"));
        let Some(provider) = provider else { continue };
        if !deps.can(&channel, "profile").await? {
            continue;
        }
        let key = format!("{}\u{0}{}\u{0}{}\u{0}{}", place.account_id, place.sub_account_id, id_of(h), s(h, "person"));
        let entry = match held_profile(&key, deps.now()) {
            Some(entry) => entry,
            None => {
                let token = account_key(db, h).await?;
                let ask = ProfileAsk { account: text(h, "external_id").unwrap_or_else(|| s(h, "name")), person: s(h, "person"), key: token };
                keep_profile(&key, deps.now(), provider, ask)
            }
        };
        asks.push((channel, id_of(h), entry));
    }
    let entries: Vec<Arc<KeptProfile>> = asks.iter().map(|(_, _, e)| e.clone()).collect();
    let clock = deps.clone();
    let answers = ctx
        .services
        .outside(
            Box::new(move |_caller| {
                Box::pin(async move {
                    let all = futures::future::join_all(entries.iter().map(|e| answer_of(e, &clock))).await;
                    Ok(Value::Array(
                        all.into_iter()
                            .map(|a| match a {
                                Asked::Profile(profile) => serde_json::to_value(profile).unwrap_or(Value::Null),
                                Asked::Nothing | Asked::Unasked => Value::Null,
                            })
                            .collect(),
                    ))
                })
            }),
            Some(OutsideOptions { limit_seconds: Some(30), again: Ok(OutsideAgain::Reads) }),
        )
        .await?;
    let answers = answers.as_array().cloned().unwrap_or_default();
    let mut out: Vec<(String, Value)> = Vec::new();
    for (i, (channel, channel_account_id, _)) in asks.iter().enumerate() {
        let got: Option<ChannelProfile> = answers.get(i).filter(|a| !a.is_null()).and_then(|a| serde_json::from_value(a.clone()).ok());
        let shown = profile_out(channel, channel_account_id, got.as_ref());
        let found = |v: &Value| v.get("found") == Some(&Value::Bool(true));
        match out.iter_mut().find(|(id, _)| id == channel_account_id) {
            None => out.push((channel_account_id.clone(), shown)),
            Some(before) if !found(&before.1) && found(&shown) => before.1 = shown,
            Some(_) => {}
        }
    }
    Ok(json!({ "profiles": out.into_iter().map(|(_, v)| v).collect::<Vec<_>>() }))
}

pub fn tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: "conversations.contact-profiles.get",
        title: "Read who a Contact is on Instagram and Messenger",
        description: "Who the Contact is on each Instagram and Messenger account they wrote to, as the network shows them now, read with the Channel account's own token: their name and picture, and on Instagram their username, profile address, follower count, whether they are verified, follow you or are followed by you, where the network gives them. Messenger gives no profile address. A network that refuses or does not know them answers found false. The network's answer is kept for a few minutes; the picture's address expires at the network and is never stored.",
        input: z::object([("contactId", id())]),
        output: z::object([("profiles", z::array(contact_profile()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "contactId": EXAMPLE_ID })],
        handler: handler(get_profiles),
        ..Tool::default()
    })]
}
