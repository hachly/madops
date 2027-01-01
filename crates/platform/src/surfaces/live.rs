// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::json::iso_ms;
use madops_base::kit::reader_as;
use madops_base::record::{Place, RecordInfo, SharedState, db_of, kinds_hidden_from, kinds_narrow, not_found, seen_ids, unseen_ids, unseen_objects};
use madops_base::seams::live::{LIVE_TOKEN_SECONDS, LiveChange, LiveTokensFor, OwnFeedChanges, OwnFeeds, PlaceChanges, live_feed, live_tokens, own_feed};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{ActionClass, Permission, RoleAction, Surface, Tool, ToolScope, handler};
use madops_base::{Platform, z};
use serde_json::{Value, json};
use tokio::sync::OnceCell;

use crate::util::{EXAMPLE_ID, PEOPLE, defaults, id, instant, migrator, not_copied, platform_of, platform_tool};

pub const LIVE_TOKEN: &str = "live-updates.token";
pub const LIVE_NARROW: &str = "live-feeds.narrow";
pub const FOLLOW_SECONDS: i64 = 2 * LIVE_TOKEN_SECONDS;
const CHANGES_PER_CALL: usize = 1000;
const USERS_PER_CALL: usize = 200;

#[derive(Clone, Debug)]
pub struct LiveConfig {
    pub secret: String,
}

#[derive(Default)]
struct LiveState(OnceCell<Option<LiveConfig>>);

async fn load_config(platform: &Platform) -> Result<Option<LiveConfig>, Error> {
    #[cfg(feature = "harness")]
    if let Some(bridge) = madops_base::harness::bridge(&platform.seams) {
        let secret = madops_base::seams::networks::bridge::call(&*bridge, "fakes/live/tokenSecret", Vec::new()).await.map_err(|thrown| Error::other(thrown.message))?;
        return Ok(secret.as_str().map(|secret| LiveConfig { secret: secret.to_owned() }));
    }
    let Some(secret) = platform.env("LIVE_TOKEN_SECRET") else { return Ok(None) };
    Ok(Some(LiveConfig { secret: secret.to_owned() }))
}

pub async fn live_config(platform: &Platform) -> Result<Option<LiveConfig>, Error> {
    let state = match platform.seams.find::<LiveState>() {
        Some(state) => state,
        None => {
            let state = Arc::new(LiveState::default());
            platform.seams.put(state.clone());
            state
        }
    };
    Ok(state.0.get_or_try_init(|| load_config(platform)).await?.clone())
}

async fn own_feed_for(ctx: &Ctx, place: &Place) -> Result<bool, Error> {
    let visibility = &ctx.visibility;
    if visibility.only_assigned || !visibility.hidden_fields.is_empty() || visibility.record_ids.is_some() {
        return Ok(true);
    }
    kinds_narrow(ctx, place).await
}

async fn token(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(sub) = ctx.tenant.sub_account_id.clone() else { return Err(not_found().into()) };
    let user_id = ctx.tenant.principal.id.clone();
    let own = own_feed_for(&ctx, &Place { sub_account_id: sub.clone(), account_id: ctx.tenant.account_id.clone() }).await?;
    let feed = if own { own_feed(&sub, &user_id) } else { live_feed(&sub) };
    if input.get("feed").and_then(Value::as_str).is_some_and(|asked| asked != feed) {
        return Err(not_found().into());
    }
    let Some(live) = live_config(&platform_of(&ctx)?).await? else {
        return Err(Error::other("live-updates.token needs the live updates service (createPlatform live), which this composition does not give"));
    };
    let tokens = live_tokens(LiveTokensFor { secret: &live.secret, subject: &user_id, feed: &feed, now: ctx.now(), seconds: None });
    if own {
        let account_id = ctx.tenant.account_id.clone();
        let (sub, user) = (sub.clone(), user_id.clone());
        ctx.keep(Box::new(move |db: Db| {
            Box::pin(async move {
                db.query(
                    "INSERT INTO live_followers (sub_account_id, account_id, user_id, until) VALUES ($1, $2, $3, now() + make_interval(secs => $4))
             ON CONFLICT (sub_account_id, account_id, user_id) DO UPDATE SET until = EXCLUDED.until",
                    &[Param::from(sub.as_str()), Param::from(account_id.as_str()), Param::from(user.as_str()), Param::from(FOLLOW_SECONDS)],
                )
                .await?;
                Ok(())
            })
        }));
    }
    Ok(json!({ "url": null, "feed": feed, "connectionToken": tokens.connection_token, "feedToken": tokens.feed_token, "expiresAt": iso_ms(tokens.expires_at) }))
}

fn change_of(value: &Value) -> (String, String) {
    let text = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    (text("kind"), text("id"))
}

async fn as_before(db: &Db, place: &Place, changes: &[Value]) -> Result<Vec<RecordInfo>, Error> {
    let found = db
        .query(
            "SELECT l.record_kind, l.record_id, l.before FROM jsonb_to_recordset($3::jsonb) AS x(kind text, id uuid, version bigint, since bigint)
         JOIN activity_log_lines l ON l.account_id = $2 AND l.sub_account_id = $1 AND l.record_kind = x.kind AND l.record_id = x.id
          AND l.version_after BETWEEN coalesce(x.since, x.version) AND x.version
        WHERE jsonb_typeof(l.before->'followerIds') = 'array'",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::json(&Value::Array(changes.to_vec()))],
        )
        .await?;
    Ok(found
        .iter()
        .map(|row| {
            let was = SharedState::from_json(&row.value("before"));
            RecordInfo { id: row.string("record_id"), kind: row.string("record_kind"), owner_id: was.owner_id, follower_ids: was.follower_ids, ..RecordInfo::default() }
        })
        .collect())
}

async fn narrow(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(sub) = ctx.tenant.sub_account_id.clone() else { return Err(not_found().into()) };
    let place = Place { sub_account_id: sub, account_id: ctx.tenant.account_id.clone() };
    let changes: Vec<Value> = input.get("changes").and_then(Value::as_array).cloned().unwrap_or_default();
    let users: IndexSet<String> = input.get("userIds").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    let ids: Vec<String> = changes.iter().map(|c| change_of(c).1).collect();
    let kinds: Vec<String> = changes.iter().map(|c| change_of(c).0).collect();
    let mut feeds: Vec<Value> = Vec::new();
    let mut before: Option<Vec<RecordInfo>> = None;
    for user_id in users {
        let Some(reader) = reader_as(&ctx, Principal::new(PrincipalKind::User, user_id.clone()), LIVE_TOKEN).await? else { continue };
        let mut hidden = unseen_ids(&reader, &place, &ids).await?;
        let mut lost = IndexSet::new();
        if !hidden.is_empty() {
            if before.is_none() {
                before = Some(as_before(db_of(&ctx)?, &place, &changes).await?);
            }
            let were: Vec<RecordInfo> = before.iter().flatten().filter(|was| hidden.contains(&was.id)).cloned().collect();
            let seen = seen_ids(&reader, &place, &were).await?;
            lost.extend(were.into_iter().filter(|was| seen.contains(&was.id)).map(|was| (was.kind, was.id)));
        }
        let objects: Vec<(String, String)> = changes.iter().map(change_of).filter(|(_, id)| !hidden.contains(id)).collect();
        for id in unseen_objects(&reader, Some(&place), &objects).await? {
            hidden.insert(id);
        }
        let quiet = kinds_hidden_from(&reader.visibility, &kinds);
        let told: Vec<Value> = changes
            .iter()
            .filter_map(|c| {
                let (kind, id) = change_of(c);
                if quiet.contains(&kind) {
                    return None;
                }
                if !hidden.contains(&id) {
                    return Some(json!({ "kind": kind, "id": id, "version": c["version"], "tombstone": c["tombstone"] }));
                }
                let gone = json!({ "kind": kind, "id": id, "version": 0, "tombstone": true });
                lost.contains(&(kind, id)).then_some(gone)
            })
            .collect();
        feeds.push(json!({ "userId": user_id, "changes": told }));
    }
    Ok(json!({ "feeds": feeds }))
}

pub fn own_feeds_of(platform: Platform, on_error: Arc<dyn Fn(&Error) + Send + Sync>) -> OwnFeeds {
    Arc::new(move |places: Vec<PlaceChanges>| {
        let platform = platform.clone();
        let on_error = on_error.clone();
        Box::pin(async move {
            let subs: Vec<String> = places.iter().map(|p| p.sub_account_id.clone()).collect();
            let found = migrator(&platform)
                .await?
                .query("SELECT sub_account_id, user_id FROM live_followers WHERE sub_account_id = ANY($1::uuid[]) AND until > now()", &[Param::array(&subs)])
                .await?;
            let mut followers: IndexMap<String, Vec<String>> = IndexMap::new();
            for row in &found {
                followers.entry(row.string("sub_account_id")).or_default().push(row.string("user_id"));
            }
            let mut out: Vec<OwnFeedChanges> = Vec::new();
            'places: for place in &places {
                let Some(users) = followers.get(&place.sub_account_id) else { continue };
                if place.changes.is_empty() {
                    continue;
                }
                let mut told: IndexMap<String, Vec<LiveChange>> = IndexMap::new();
                let mut failed: Option<Error> = None;
                'calls: for user_ids in users.chunks(USERS_PER_CALL) {
                    for changes in place.changes.chunks(CHANGES_PER_CALL) {
                        let tenant = TenantContext::new(place.account_id.clone(), Some(place.sub_account_id.clone()), Principal::new(PrincipalKind::System, "live.updates"), 1);
                        let input = json!({ "userIds": user_ids, "changes": changes });
                        let data = match platform.runtime().run(LIVE_NARROW, input, madops_base::kit::CallOptions::new(tenant, Surface::Workflow)).await.into_result() {
                            Ok(data) => data,
                            Err(error) if error.code == ErrorCode::NotFound => continue 'places,
                            Err(error) => {
                                failed = Some(Error::other(format!("{LIVE_NARROW} in {}: {} {}", place.sub_account_id, error.code.as_str(), error.message)));
                                break 'calls;
                            }
                        };
                        for feed in data.get("feeds").and_then(Value::as_array).into_iter().flatten() {
                            let user = feed.get("userId").and_then(Value::as_str).unwrap_or_default().to_owned();
                            let more: Vec<LiveChange> = match serde_json::from_value(feed.get("changes").cloned().unwrap_or(Value::Null)) {
                                Ok(more) => more,
                                Err(error) => {
                                    failed = Some(Error::other(error.to_string()));
                                    break 'calls;
                                }
                            };
                            told.entry(user).or_default().extend(more);
                        }
                    }
                }
                if let Some(error) = failed {
                    on_error(&error);
                    continue;
                }
                for (user, changes) in told {
                    out.push(OwnFeedChanges { sub_account_id: place.sub_account_id.clone(), feed: own_feed(&place.sub_account_id, &user), changes });
                }
            }
            Ok(out)
        })
    })
}

fn change() -> [(&'static str, z::Schema); 4] {
    [("kind", z::string().min(1).max(200)), ("id", z::string().min(1).max(200)), ("version", z::number().int().min(0)), ("tombstone", z::boolean())]
}

pub fn tools() -> Vec<Tool> {
    vec![
        platform_tool(Tool {
            name: LIVE_TOKEN,
            title: "Get a live updates token",
            description: "Short-lived tokens to follow this Sub-account's live updates: its feed, or, for a User whose Role limits what they see, a feed of their own naming only what they see. Each notice names the kind, id and version of the Records that changed (or that one was deleted), never their data: read them again through their tools. Ask again before the tokens expire.",
            input: z::object([("feed", z::string().optional())]),
            output: z::object([("url", z::string().nullable()), ("feed", z::string()), ("connectionToken", z::string()), ("feedToken", z::string()), ("expiresAt", instant())]),
            tables: vec![],
            answers_credential: Some(Some("a live-updates token that hears the caller's changes as they happen")),
            action_class: ActionClass::Read,
            scope: ToolScope::SubAccount,
            principals: PEOPLE.to_vec(),
            permission: Permission { module: "contacts", action: RoleAction::View },
            any_role: true,
            examples: vec![json!({})],
            handler: handler(token),
            ..defaults()
        }),
        platform_tool(Tool {
            name: LIVE_NARROW,
            title: "Narrow a live notice to each follower's own feed",
            description: "For the live updates relay only: of a Sub-account's changes in one batch, those each named User following a feed of their own may be told of, as their read would show it now: never a Record their Role keeps from them, nor an object its kind's own rule hides. Someone who loses sight of a Record by one of these changes gets its kind and id as gone, and nothing about it. A User who may no longer follow the feed gets nothing.",
            input: z::object([("userIds", z::array(id()).min(1).max(200)), ("changes", z::array(z::object(change().into_iter().chain([("since", z::number().int().min(0).optional())]))).min(1).max(1000))]),
            output: z::object([("feeds", z::array(z::object([("userId", id()), ("changes", z::array(z::object(change())))])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            scope: ToolScope::SubAccount,
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "contacts", action: RoleAction::View },
            copy: not_copied(),
            examples: vec![json!({ "userIds": [EXAMPLE_ID], "changes": [{ "kind": "contact", "id": EXAMPLE_ID, "version": 2, "tombstone": false }] })],
            handler: handler(narrow),
            ..defaults()
        }),
    ]
}
