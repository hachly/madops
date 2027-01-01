// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use futures::future::join_all;
use madops_base::context::{BusinessEventInput, ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::front::log::report_error;
use madops_base::ids::new_id;
use madops_base::indexmap::IndexMap;
use madops_base::json::{JsonObject, iso_ms};
use madops_base::kit::{
    ConnectionGate, NewProviderConnection, add_provider_connection, find_provider_connection, revoke_provider_connection, secrets,
};
use madops_base::params;
use madops_base::record::{Place, acting_user, db_of, forbidden, invalid, json_object, kept, not_found, one, place_of, uses_seen};
use madops_base::seams::networks::SignInPlace;
use madops_base::url::Url;
use serde_json::{Value, json};

use crate::hub::Hub;
use crate::provider::{Chosen, Connected, Grant, Listener, Offered, Offers, Places, TokenOf, Tokens, slowed};
use crate::steps;
use crate::tokens::{Access, holders, lock_person, lock_workspace, open, person_needed, seal, share, sharers, tenant};

pub const USAGE_FIND: &str = "workflows.usage.find";
pub const COLUMNS: &str = "id, sub_account_id, workspace, workspace_name, places, place_ids, place_records, lost_places, unheard_places, more_places, status, token_secret_id, token_turn::text AS token_turn, connected_by, connected_at, version::text AS version, own_id";

pub async fn load(db: &Db, hub: &Hub, place: &Place, id: &str, lock: bool) -> Result<Option<Row>, Error> {
    let lock = if lock { "FOR UPDATE" } else { "" };
    one(
        db,
        &format!(
            "SELECT {COLUMNS} FROM integration_connections
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND provider = $4 {lock}"
        ),
        params![&place.sub_account_id, &place.account_id, id, hub.about.id],
    )
    .await
}

fn out(hub: &Hub, row: &Row) -> Value {
    let mut problems: Vec<Value> = Vec::new();
    for kind in hub.provider.kinds() {
        let lost = kept_of(hub, row, kind).lost;
        let unheard = if kind.field == hub.about.places.field { row.value("unheard_places") } else { Value::Null };
        problems.extend(allowed_of(hub, row, kind).iter().filter_map(|one| lost[&one.name].as_str().or(unheard[&one.name].as_str()).map(|why| json!({"place": one.name, "message": why}))));
    }
    let mut out = json!({
        "id": row.value("id"),
        "subAccountId": row.value("sub_account_id"),
        "workspace": row.value("workspace"),
        "workspaceName": row.value("workspace_name"),
        "status": row.value("status"),
        "connectedBy": row.value("connected_by"),
        "connectedAt": row.value("connected_at"),
        "problems": problems,
    });
    for kind in hub.provider.kinds() {
        out[kind.field] = json!(names(&allowed_of(hub, row, kind)));
    }
    out
}

fn names(places: &[Allowed]) -> Vec<&str> {
    places.iter().map(|one| one.name.as_str()).collect()
}

pub fn snapshot(hub: &Hub, row: &Row) -> JsonObject {
    let mut line = json_object(&json!({"workspace": row.value("workspace"), "status": row.value("status")}));
    line.extend(hub.provider.kinds().into_iter().map(|kind| (kind.field.to_owned(), json!(names(&allowed_of(hub, row, kind))))));
    line
}

async fn used_by(ctx: &Ctx, db: &Db, hub: &Hub, place: &Place, id: &str) -> Result<Value, Error> {
    let left = one(
        db,
        "SELECT 1 FROM integration_connections WHERE sub_account_id = $1 AND account_id = $2 AND provider = $3 AND status = 'connected' AND id <> $4 LIMIT 1",
        params![&place.sub_account_id, &place.account_id, hub.about.id, id],
    )
    .await?;
    let started = hub.provider.starts().filter(|_| left.is_none()).map(|kind| json!({"kind": "trigger", "ref": kind}));
    let mut workflows = IndexMap::new();
    for asked in [Some(json!({"kind": "connection", "ref": id})), started].into_iter().flatten() {
        let found = uses_seen(ctx.tools().call(USAGE_FIND, asked).await?)?;
        for usage in found.as_ref().and_then(|data| data["uses"].as_array()).into_iter().flatten() {
            workflows.insert(usage["workflowId"].clone(), usage["workflowName"].clone());
        }
    }
    Ok(Value::Array(workflows.into_iter().map(|(id, name)| json!({"id": id, "name": name})).collect()))
}

pub async fn match_events(db: &Db, place: &Place, hub: &Hub, workspace: &str) -> Result<(), Error> {
    if hub.about.events.is_none() {
        return Ok(());
    }
    let Some(secret) = hub.signing_secret().await? else { return Ok(()) };
    let provider = hub.about.id;
    let own_ref = format!("{workspace} {}", place.sub_account_id);
    let first = find_provider_connection(db, provider, workspace).await?;
    let first_is_free = first.is_none();
    let here = [first, find_provider_connection(db, provider, &own_ref).await?]
        .into_iter()
        .flatten()
        .find(|live| live.sub_account_id.as_ref() == Some(&place.sub_account_id) && live.account_id == place.account_id);
    let connected = one(db,
        "SELECT count(*)::text AS n FROM integration_connections WHERE sub_account_id = $1 AND account_id = $2 AND provider = $3 AND workspace = $4 AND status = 'connected'",
        params![&place.sub_account_id, &place.account_id, provider, workspace]).await?;
    let connected = connected.and_then(|row| row.i64("n")).unwrap_or(0) > 0;
    let gate = gate();
    match here {
        None if connected => {
            let reference = if first_is_free { workspace.to_owned() } else { own_ref };
            let connection = NewProviderConnection { id: None, provider: provider.into(), reference, secrets: vec![secret] };
            add_provider_connection(db, &connection, Some(&gate)).await?;
        }
        Some(live) if !connected => {
            revoke_provider_connection(db, &live.id, Some(&gate)).await?;
        }
        _ => {}
    }
    Ok(())
}

pub fn gate() -> ConnectionGate {
    ConnectionGate { add: "public.integrations_connection_add".into(), change: "public.integrations_connection_change".into() }
}

fn give_back_unused(ctx: &Ctx, place: Place, hub: Arc<Hub>) {
    let services = ctx.services.clone();
    ctx.keep(Box::new(move |db| {
        Box::pin(async move {
            let purpose = hub.token_purpose();
            let unused = db.query(
                "SELECT s.id FROM secrets.secrets s
                 WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.purpose = $3
                   AND NOT EXISTS (SELECT 1 FROM integration_connections c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.token_secret_id = s.id)
                 FOR UPDATE SKIP LOCKED",
                params![&place.sub_account_id, &place.account_id, &purpose],
            ).await?;
            if unused.is_empty() {
                return Ok(());
            }
            let mut in_use = false;
            if hub.about.token_of == TokenOf::Workspace {
                let known = db.query(
                    "SELECT DISTINCT workspace FROM integration_connections WHERE sub_account_id = $1 AND account_id = $2 AND provider = $3 ORDER BY workspace",
                    params![&place.sub_account_id, &place.account_id, hub.about.id],
                ).await?;
                for row in known {
                    let workspace = row.string("workspace");
                    lock_workspace(&db, &hub, &workspace).await?;
                    in_use |= !holders(&hub, &workspace).await?.is_empty();
                }
            }
            for row in unused {
                let id = row.string("id");
                if let Some(tokens) = secrets::get(&db, &id, &purpose).await?.map(Tokens::opened)
                    && !in_use
                    && !person_needed(&db, &hub, &tokens, "").await?
                    && let Err(error) = hub.provider.revoke(&hub, &tokens).await
                {
                    services.report(&error.to_string());
                    continue;
                }
                secrets::delete(&db, &id).await?;
            }
            Ok(())
        })
    }));
}

fn new_places(earlier: Option<&Row>, chosen: &[Allowed]) -> Vec<String> {
    let had = earlier.map(allowed).unwrap_or_default();
    let known = |one: &Allowed| had.iter().any(|old| (old.id.is_some() && old.id == one.id) || (old.name == one.name && (old.id.is_none() || old.id == one.id)));
    chosen.iter().filter(|one| !known(one)).map(|one| one.there().to_owned()).collect()
}

fn greet(ctx: &Ctx, hub: Arc<Hub>, place: Place, id: String, secret: String, tokens: Tokens, places: Vec<String>) {
    if places.is_empty() {
        return;
    }
    let services = ctx.services.clone();
    ctx.keep(Box::new(move |db| {
        Box::pin(async move {
            let saved = one(
                &db,
                "SELECT u.name AS person, b.name AS brand, s.name AS sub_account FROM integration_connections c
                   JOIN users u ON u.account_id = c.account_id AND u.id = c.connected_by
                   JOIN sub_accounts s ON s.account_id = c.account_id AND s.id = c.sub_account_id
                   JOIN brands b ON b.account_id = s.account_id AND b.id = s.brand_id
                  WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.id = $3 AND c.status = 'connected' AND c.token_secret_id = $4",
                params![&place.sub_account_id, &place.account_id, &id, &secret],
            )
            .await?;
            let Some(row) = saved else { return Ok(()) };
            let connected = Connected { person: row.string("person"), brand: row.string("brand"), sub_account: row.string("sub_account") };
            for greeted in join_all(places.iter().map(|to| hub.provider.greet(&hub, &tokens, to, &connected))).await {
                if let Err(error) = greeted {
                    services.report(&format!("The first message after connecting {} was not posted: {error}", hub.about.name));
                }
            }
            Ok(())
        })
    }));
}

fn user(hub: &Hub, ctx: &Ctx) -> Result<String, ToolError> {
    acting_user(&ctx.tenant).ok_or_else(|| forbidden(format!("Only a User, or an agent acting for one, connects {}.", hub.about.name), None))
}

fn sign_in_place(place: &Place, user: &str) -> SignInPlace {
    SignInPlace { sub_account_id: place.sub_account_id.clone(), user_id: Some(user.into()), started_by: None }
}

pub async fn approval(hub: Arc<Hub>, _input: Value, ctx: Ctx) -> Result<Value, Error> {
    let user = user(&hub, &ctx)?;
    if !hub.has_app() {
        return Err(hub.not_configured().into());
    }
    let sign_in = hub.sign_in()?;
    let row = one(db_of(&ctx)?, "SELECT current_setting('mados.request_host', true) AS host", &[]).await?;
    let origin = row.and_then(|row| row.str("host")).filter(|host| !host.is_empty()).map(|host| format!("https://{host}"));
    let place = sign_in_place(&place_of(&ctx.tenant)?, &user);
    let state = sign_in.state(&place, hub.about.id, origin.as_deref(), None);
    let callback = Url::parse(&hub.redirect_uri()?).map_err(|error| Error::other(error.to_string()))?;
    Ok(json!({"url": hub.provider.approval_url(&hub, &state)?, "state": state, "callbackOrigin": callback.origin().ascii_serialization()}))
}

pub async fn connect(hub: Arc<Hub>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let user = user(&hub, &ctx)?;
    let name = hub.about.name;
    let try_again = hub.provider.try_again();
    let Some(code) = input["code"].as_str().filter(|_| input.get("error").is_none()) else {
        let said = input["error"].as_str().filter(|s| !s.is_empty()).map(|error| format!(": {name} said \"{error}\"")).unwrap_or_default();
        return Err(invalid("code", format!("{name} was not connected{said}. {try_again}")).into());
    };
    if !hub.available() {
        return Err(hub.not_configured().into());
    }
    let began_there = hub.provider.installed() && input["state"].is_null();
    if hub.has_app() && !began_there {
        let sign_in = hub.sign_in()?;
        if !input["state"].as_str().is_some_and(|state| sign_in.check(state, &sign_in_place(&place, &user), hub.about.id, None)) {
            return Err(invalid("state", format!("{name} was not connected: this approval was not started here, or it expired. {try_again}")).into());
        }
    }
    let Some(grant) = hub.provider.exchange(&hub, code).await? else {
        if let Some(workspace) = hub.provider.workspace_of(code) {
            let made = one(db_of(&ctx)?, &format!("SELECT {COLUMNS} FROM integration_connections WHERE sub_account_id = $1 AND account_id = $2 AND provider = $3 AND workspace = $4 AND status = 'connected'"),
                params![&place.sub_account_id, &place.account_id, hub.about.id, workspace]).await?;
            if let Some(row) = made {
                return Ok(kept(&ctx, out(&hub, &row)));
            }
        }
        return Err(invalid("code", format!("{name} was not connected: it refused the approval code. {try_again}")).into());
    };
    let connected = async {
        let grant = known_workspace(&hub, &ctx, &place, &grant).await?;
        keep_connection(&hub, &input, &ctx, &place, &user, &grant).await
    }
    .await;
    if connected.is_err() {
        match hub.about.token_of {
            TokenOf::Workspace => hand_on(&hub, &grant).await,
            TokenOf::Approval => hub.give_back(&grant.tokens).await,
            TokenOf::Person => {
                tokio::spawn(async move { hub.give_back(&grant.tokens).await });
            }
        }
    }
    connected
}

async fn known_workspace(hub: &Hub, ctx: &Ctx, place: &Place, grant: &Grant) -> Result<Grant, Error> {
    let reached = hub.provider.workspaces(hub, &grant.tokens).await?;
    let ids: Vec<String> = reached.iter().filter_map(|one| one.id.clone()).collect();
    let sql = "SELECT workspace FROM integration_connections WHERE sub_account_id = $1 AND account_id = $2 AND provider = $3 AND workspace = ANY ($4)
                ORDER BY status = 'revoked' DESC, status = 'connected' DESC, connected_at DESC, id DESC LIMIT 1";
    let earlier = if ids.is_empty() { None } else { one(db_of(ctx)?, sql, params![&place.sub_account_id, &place.account_id, hub.about.id, &ids]).await? };
    let known = earlier.and_then(|row| reached.iter().find(|one| one.id == row.str("workspace")));
    Ok(match known {
        Some(Offered { name, id: Some(id) }) => Grant { workspace: id.clone(), name: Some(name.clone()), ..grant.clone() },
        _ => grant.clone(),
    })
}

async fn hand_on(hub: &Hub, grant: &Grant) {
    if grant.tokens.refresh.is_none() {
        return;
    }
    match sharers(hub, &grant.workspace, "").await {
        Ok(others) => {
            let turn = others.iter().map(|holder| holder.turn).max().unwrap_or(0) + 1;
            share(hub, &others, turn, &grant.tokens).await;
        }
        Err(error) => report_error("sharing a workspace's new tokens", &error.to_string()),
    }
}

#[derive(Clone, PartialEq)]
pub struct Allowed {
    pub name: String,
    pub id: Option<String>,
}

impl Allowed {
    pub fn is(&self, asked: &str) -> bool {
        self.id.as_deref() == Some(asked) || self.name == asked
    }

    pub fn there(&self) -> &str {
        self.id.as_deref().unwrap_or(&self.name)
    }
}

impl From<Offered> for Allowed {
    fn from(one: Offered) -> Self {
        Self { name: one.name, id: one.id }
    }
}

struct KeptPlaces {
    names: Value,
    ids: Value,
    lost: Value,
}

fn kept_of(hub: &Hub, row: &Row, kind: &Places) -> KeptPlaces {
    if kind.field == hub.about.places.field {
        return KeptPlaces { names: row.value("places"), ids: row.value("place_ids"), lost: row.value("lost_places") };
    }
    let mut more = row.value("more_places")[kind.field].take();
    KeptPlaces { names: more["places"].take(), ids: more["ids"].take(), lost: more["lost"].take() }
}

pub fn allowed_of(hub: &Hub, row: &Row, kind: &Places) -> Vec<Allowed> {
    let kept = kept_of(hub, row, kind);
    with_ids(&kept.names, &kept.ids)
}

pub fn lost_there(hub: &Hub, row: &Row, kind: &Places, name: &str) -> bool {
    kept_of(hub, row, kind).lost[name].is_string()
}

pub fn allowed(row: &Row) -> Vec<Allowed> {
    with_ids(&row.value("places"), &row.value("place_ids"))
}

fn with_ids(names: &Value, ids: &Value) -> Vec<Allowed> {
    let names = names.as_array().into_iter().flatten().filter_map(Value::as_str);
    names.map(|name| Allowed { name: name.to_owned(), id: ids[name].as_str().map(str::to_owned) }).collect()
}

pub fn named<'a>(places: &'a [Allowed], asked: &str) -> Option<&'a Allowed> {
    places.iter().find(|one| one.id.as_deref() == Some(asked)).or_else(|| places.iter().find(|one| one.is(asked)))
}

fn asked_for<'a>(kind: &Places, input: &'a Value) -> impl Iterator<Item = &'a str> {
    input[kind.field].as_array().into_iter().flatten().filter_map(Value::as_str)
}

fn choose(hub: &Hub, about: &Places, input: &Value, places: &[(Allowed, String)], workspace: &str) -> Result<Vec<Allowed>, Error> {
    let kept: Vec<Allowed> = places.iter().map(|(one, _)| one.clone()).collect();
    let mut chosen: Vec<Allowed> = Vec::new();
    for (index, asked) in asked_for(about, input).enumerate() {
        let now = places.iter().find(|(_, now)| now == asked).map(|(one, _)| one);
        let kept = named(&kept, asked);
        let by_id = kept.filter(|one| one.id.as_deref() == Some(asked));
        let place = if about.chosen == Chosen::WithApproval { by_id.or(now).or(kept) } else { kept.or(now) };
        let Some(place) = place else {
            let message = format!("{asked} is not a {} of the {} workspace {workspace}.", about.one, hub.about.name);
            return Err(invalid(format!("{}.{index}", about.field), message).into());
        };
        if !chosen.iter().any(|one| one.name == place.name) {
            chosen.push(place.clone());
        }
    }
    Ok(chosen)
}

fn keep_names(hub: &Hub, kept: &[Allowed], mut offered: Vec<Offered>) -> Vec<(Allowed, String)> {
    offered.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
    let known = |one: &Offered| kept.iter().find(|old| one.id.is_some() && old.id == one.id);
    let mut taken: Vec<String> = offered.iter().filter_map(known).map(|old| old.name.clone()).collect();
    if hub.provider.lists_late() {
        taken.extend(kept.iter().filter(|old| old.id.is_some()).map(|old| old.name.clone()));
    }
    let mut places: Vec<_> = offered
        .iter()
        .map(|one| {
            let name = known(one).map(|old| old.name.clone()).unwrap_or_else(|| {
                let numbered = (2..).map(|n| format!("{} ({n})", one.name));
                let free = std::iter::once(one.name.clone()).chain(numbered).find(|name| !taken.contains(name)).unwrap_or_default();
                taken.push(free.clone());
                free
            });
            (Allowed { name, id: one.id.clone() }, one.name.clone())
        })
        .collect();
    places.sort_by(|a, b| a.0.name.cmp(&b.0.name));
    places
}

fn same(old: &Allowed, now: &Allowed) -> bool {
    if old.id.is_some() { old.id == now.id } else { old.name == now.name }
}

fn still_offered(before: &[Allowed], offered: &[(Allowed, String)]) -> Vec<Allowed> {
    offered.iter().map(|(place, _)| place).filter(|place| before.iter().any(|old| same(old, place))).cloned().collect()
}

async fn picked_here(hub: &Hub, place: &Place, workspace: &str, offered: &[(Allowed, String)]) -> Result<Vec<Allowed>, Error> {
    let values = params![hub.about.id, workspace, &place.sub_account_id];
    let elsewhere = hub
        .platform
        .database
        .system(|db| async move {
            Ok(db
                .query(
                    "SELECT DISTINCT coalesce(place_ids ->> name, name) AS place
                       FROM public.integration_connections, jsonb_array_elements_text(places) AS name
                      WHERE provider = $1 AND workspace = $2 AND status <> 'disconnected' AND sub_account_id <> $3",
                    values,
                )
                .await?)
        })
        .await?;
    let elsewhere: Vec<String> = elsewhere.iter().map(|row| row.string("place")).collect();
    Ok(offered.iter().map(|(one, _)| one).filter(|one| !elsewhere.iter().any(|used| used == one.there())).cloned().collect())
}

async fn unsaid(hub: &Hub, place: &Place, grant: &Grant, earlier: Option<&Row>, offered: &[(Allowed, String)]) -> Result<Vec<Allowed>, Error> {
    let before = earlier.map(allowed).unwrap_or_default();
    let mut chosen = match hub.about.places.chosen {
        Chosen::Matched => before,
        Chosen::WithApproval | Chosen::Afterwards if hub.provider.lists_late() => before,
        Chosen::WithApproval | Chosen::Afterwards => still_offered(&before, offered),
    };
    if hub.provider.picked_there() {
        let shown = earlier.map(|row| row.value("place_ids")).unwrap_or_default();
        let shown: Vec<&Value> = shown.as_object().into_iter().flatten().map(|(_, id)| id).collect();
        let picked = picked_here(hub, place, &grant.workspace, offered).await?;
        chosen.extend(picked.into_iter().filter(|one| !shown.iter().any(|id| *id == one.there())));
    }
    Ok(chosen)
}

fn ids_by_name(places: &[Allowed]) -> JsonObject {
    places.iter().filter_map(|one| Some((one.name.clone(), Value::from(one.id.clone()?)))).collect()
}

fn ids_of(hub: &Hub, chosen: &[Allowed], earlier: Option<&Row>, offered: &[(Allowed, String)]) -> JsonObject {
    let mut ids = ids_by_name(chosen);
    if hub.provider.picked_there() {
        let before = earlier.map(|row| row.value("place_ids")).unwrap_or_default();
        let before = before.as_object().into_iter().flatten().filter_map(|(_, id)| id.as_str());
        for id in before.chain(offered.iter().filter_map(|(one, _)| one.id.as_deref())) {
            if !chosen.iter().any(|one| one.id.as_deref() == Some(id)) {
                ids.insert(id.to_owned(), id.into());
            }
        }
    }
    ids
}

pub async fn tokens_of(hub: &Arc<Hub>, place: &Place, row: &Row, refused: Option<&str>) -> Result<Tokens, Error> {
    let id = row.string("id");
    if row.string("status") == "connected"
        && let Access::Open(held) = open(hub, place, &row.string("workspace"), &id, refused).await?
    {
        return Ok(held.tokens);
    }
    Err(invalid("id", format!("{} is not connected here any more. Connect it again.", hub.about.name)).into())
}

struct Offering {
    lists: Vec<Vec<(Allowed, String)>>,
    more: bool,
    closed: JsonObject,
    workspaces: Vec<Offered>,
}

async fn offered(hub: &Arc<Hub>, ctx: &Ctx, row: &Row, workspace: Option<&str>) -> Result<Offering, Error> {
    let current = row.string("workspace");
    let there = workspace.unwrap_or(&current).to_owned();
    let same = there == current;
    let see = format!("see its {}", hub.about.places.many);
    let (workspaces, offers, closed): (Vec<Offered>, Offers, JsonObject) = steps::read(hub, ctx, row, &see, move |hub, tokens| {
        let there = there.clone();
        async move {
            let seen = async {
                let workspaces = hub.provider.workspaces(&hub, &tokens).await?;
                let offers = hub.provider.offers(&hub, &tokens, &there).await?;
                Ok((workspaces, offers, hub.provider.closed(&hub, &tokens).await?))
            };
            steps::unless_refused(&hub, &tokens, seen.await).await
        }
    })
    .await?;
    let kept = |kind| if same { allowed_of(hub, row, kind) } else { Vec::new() };
    let lists = hub.provider.kinds().into_iter().zip(offers.lists).map(|(kind, list)| keep_names(hub, &kept(kind), list)).collect();
    Ok(Offering { lists, more: offers.more, closed, workspaces })
}

fn may_allow(hub: &Hub, ctx: &Ctx, row: &Row) -> bool {
    !hub.provider.persons_own() || acting_user(&ctx.tenant).is_some_and(|user| user == row.string("connected_by"))
}

pub async fn places(hub: Arc<Hub>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = load(db_of(&ctx)?, &hub, &place_of(&ctx.tenant)?, input["id"].as_str().unwrap_or_default(), false).await?.ok_or_else(not_found)?;
    let current = row.string("workspace");
    let may_allow = may_allow(&hub, &ctx, &row);
    let workspace = input["workspace"].as_str().filter(|_| may_allow).unwrap_or(&current);
    let offering = offered(&hub, &ctx, &row, Some(workspace)).await?;
    let mut answer = json!({"mayAllow": may_allow});
    for (kind, offered) in hub.provider.kinds().into_iter().zip(&offering.lists) {
        let before = if workspace == current { allowed_of(&hub, &row, kind) } else { Vec::new() };
        let is_allowed = |place: &Allowed| before.iter().any(|old| same(old, place));
        let mut list: Vec<Value> = offered
            .iter()
            .filter(|(place, _)| may_allow || is_allowed(place))
            .map(|(place, now)| {
                let mut one = json!({"id": place.there(), "name": place.name, "allowed": is_allowed(place)});
                if before.iter().any(|old| old.name == place.name) && *now != place.name {
                    one["nameNow"] = now.clone().into();
                }
                if let Some(why) = offering.closed.get(place.there()) {
                    one["problem"] = why.clone();
                }
                one
            })
            .collect();
        if hub.provider.lists_late() {
            let missing = before.iter().filter(|old| !offered.iter().any(|(place, _)| same(old, place)));
            list.extend(missing.map(|one| json!({"id": one.there(), "name": one.name, "allowed": true, "missing": true})));
        }
        answer[kind.field] = list.into();
    }
    if hub.about.token_of == TokenOf::Person {
        let shown = offering.workspaces.iter().filter(|one| may_allow || one.id.as_ref() == Some(&current));
        answer["workspaces"] = shown.map(|one| json!({"id": one.id, "name": one.name})).collect::<Vec<_>>().into();
        answer["workspace"] = workspace.into();
        answer["more"] = offering.more.into();
    }
    Ok(answer)
}

struct Choice {
    kind: &'static Places,
    had: Vec<Allowed>,
    places: Vec<Allowed>,
    ids: JsonObject,
    lost: JsonObject,
}

impl Choice {
    fn is_kept(&self, hub: &Hub, row: &Row) -> bool {
        let kept = kept_of(hub, row, self.kind);
        let ids = |ids: &Value| ids.as_object().cloned().unwrap_or_default();
        json!(names(&with_ids(&kept.names, &kept.ids))) == json!(names(&self.places)) && ids(&kept.ids) == self.ids && ids(&kept.lost) == self.lost
    }

    fn new(&self) -> Vec<String> {
        self.places.iter().filter(|one| !self.had.iter().any(|old| same(old, one))).map(|one| one.there().to_owned()).collect()
    }

}

fn unheard(places: &[Allowed], refused: &JsonObject) -> JsonObject {
    places.iter().filter_map(|one| Some((one.name.clone(), refused.get(one.there())?.clone()))).collect()
}

fn listener(place: &Place, id: &str, places: &[Allowed]) -> Listener {
    let places = places.iter().map(|one| Offered { name: one.name.clone(), id: one.id.clone() }).collect();
    Listener { place: place.clone(), id: id.to_owned(), places }
}

fn more_of(choices: &[Choice]) -> Value {
    choices.iter().skip(1).map(|one| (one.kind.field.to_owned(), json!({"places": names(&one.places), "ids": one.ids, "lost": one.lost}))).collect::<JsonObject>().into()
}

pub async fn update(hub: Arc<Hub>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = input["id"].as_str().unwrap_or_default();
    let name = hub.about.name;
    let row = load(db, &hub, &place, id, false).await?.ok_or_else(not_found)?;
    let current = row.string("workspace");
    let moves = input["workspace"].as_str().filter(|asked| *asked != current);
    let kinds = hub.provider.kinds();
    let had = |kind: &Places| if moves.is_some() { Vec::new() } else { allowed_of(&hub, &row, kind) };
    let more = moves.is_some() || kinds.iter().any(|kind| asked_for(kind, &input).any(|asked| named(&had(kind), asked).is_none()));
    if more && !may_allow(&hub, &ctx, &row) {
        return Err(forbidden(format!("Only the person who connected {name} allows more of its {}. Connect {name} yourself to choose from yours.", hub.about.places.many), None).into());
    }
    let asked_again = |kind: &Places| {
        let lost = kept_of(&hub, &row, kind).lost;
        asked_for(kind, &input).any(|asked| named(&had(kind), asked).is_some_and(|one| lost[&one.name].is_string()))
    };
    let takes_away = |kind: &&'static Places| input.get(kind.field).is_some() && asked_for(kind, &input).count() < had(kind).len();
    let ask = more || kinds.iter().any(|kind| asked_again(kind)) || (hub.provider.listens() && !kinds.iter().any(takes_away));
    let offering = if ask { Some(offered(&hub, &ctx, &row, moves).await?) } else { None };
    let called = match moves {
        Some(to) => {
            let reached = offering.iter().flat_map(|seen| &seen.workspaces).find(|one| one.id.as_deref() == Some(to));
            Some(reached.ok_or_else(|| invalid("workspace", format!("The {name} login this is connected with does not reach this workspace.")))?.name.clone())
        }
        None => row.str("workspace_name"),
    };
    let mut choices = Vec::new();
    for (index, kind) in kinds.into_iter().enumerate() {
        let had = had(kind);
        let lost = if moves.is_some() { Value::Null } else { kept_of(&hub, &row, kind).lost };
        let nothing = Vec::new();
        let offered = offering.as_ref().and_then(|seen| seen.lists.get(index)).unwrap_or(&nothing);
        let closed = |one: &Allowed| offering.as_ref().and_then(|seen| seen.closed.get(one.there()));
        let places = if input.get(kind.field).is_some() {
            let offers: Vec<_> = offered.iter().cloned().chain(had.iter().map(|one| (one.clone(), one.name.clone()))).collect();
            choose(&hub, kind, &input, &offers, called.as_ref().or(row.str("workspace").as_ref()).map_or("", String::as_str))?
        } else {
            had.clone()
        };
        let mut still_lost = JsonObject::new();
        for (index, one) in places.iter().enumerate() {
            let why = closed(one);
            if let Some(why) = why.and_then(Value::as_str).filter(|_| !had.iter().any(|old| same(old, one))) {
                return Err(invalid(format!("{}.{index}", kind.field), format!("{}: {why}", one.name)).into());
            }
            let gone = || lost.get(&one.name).filter(|_| !offered.iter().any(|(place, _)| same(place, one)));
            if let Some(why) = why.or_else(gone) {
                still_lost.insert(one.name.clone(), why.clone());
            }
        }
        let ids = if index == 0 { ids_of(&hub, &places, Some(&row), offered) } else { ids_by_name(&places) };
        choices.push(Choice { kind, had, places, ids, lost: still_lost });
    }
    let fewer = choices[0].had.iter().any(|old| !choices[0].places.iter().any(|one| same(old, one)));
    let tokens = match tokens_of(&hub, &place, &row, None) {
        reading if more || (ask && hub.provider.listens()) => Some(reading.await?),
        reading if hub.provider.listens() && fewer => reading.await.ok(),
        _ => None,
    };
    if let Some(tokens) = tokens.as_ref().filter(|_| more) {
        hub.provider.ready(&hub, tokens, &choices[0].ids).await?;
    }
    if let Some(to) = moves {
        let mut both = [current.as_str(), to];
        both.sort_unstable();
        for workspace in both {
            lock_workspace(db, &hub, workspace).await?;
        }
        let sql = "SELECT 1 FROM integration_connections WHERE sub_account_id = $1 AND account_id = $2 AND provider = $3 AND workspace = $4 AND status = 'connected' AND id <> $5 LIMIT 1";
        if one(db, sql, params![&place.sub_account_id, &place.account_id, hub.about.id, to, id]).await?.is_some() {
            let called = called.as_deref().unwrap_or(to);
            return Err(invalid("workspace", format!("{called} is already connected here. Change that connection instead.")).into());
        }
    }
    let before = load(db, &hub, &place, id, true).await?.filter(|row| row.string("status") == "connected").ok_or_else(not_found)?;
    if ["workspace", "places", "more_places", "connected_by"].iter().any(|column| before.value(column) != row.value(column)) {
        return Err(invalid(hub.about.places.field, format!("The {name} connection changed meanwhile. Reload and choose again.")).into());
    }
    let was_unheard = before.value("unheard_places").as_object().cloned().unwrap_or_default();
    let mut still_unheard = was_unheard.clone();
    still_unheard.retain(|name, _| moves.is_none() && choices[0].places.iter().any(|one| one.name == *name));
    if hub.provider.listens() {
        let listener = listener(&place, id, &choices[0].places);
        match &tokens {
            Some(tokens) if ask => {
                let refused = hub.provider.listen(&hub, db, &listener, tokens, &choices[0].new()).await?;
                still_unheard = unheard(&choices[0].places, &refused);
            }
            tokens if fewer => hub.provider.stop(&hub, db, &listener, tokens.as_ref()).await?,
            _ => {}
        }
    }
    if moves.is_none() && still_unheard == was_unheard && choices.iter().all(|one| one.is_kept(&hub, &before)) {
        return Ok(kept(&ctx, out(&hub, &before)));
    }
    let usual = &choices[0];
    db.execute(
        "UPDATE integration_connections SET places = $4, place_ids = $5, lost_places = $6, more_places = $7, workspace = $8, workspace_name = $9, unheard_places = $10, version = version + 1
          WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![&place.sub_account_id, &place.account_id, id, Param::json(&json!(names(&usual.places))), Param::json(&json!(usual.ids)), Param::json(&json!(usual.lost)),
                Param::json(&more_of(&choices)), moves.unwrap_or(&current), called, Param::json(&json!(still_unheard))],
    )
    .await?;
    if let Some(tokens) = tokens.filter(|_| more) {
        greet(&ctx, hub.clone(), place.clone(), id.to_owned(), before.string("token_secret_id"), tokens, new_places(Some(&before), &usual.places));
    }
    let after = load(db, &hub, &place, id, false).await?.ok_or_else(not_found)?;
    ctx.activity.change(ChangeLine::new(hub.kind(), id, Some(snapshot(&hub, &before)), Some(snapshot(&hub, &after)), before.i64("version"), after.i64("version").unwrap_or(0)));
    Ok(out(&hub, &after))
}

async fn keep_connection(hub: &Arc<Hub>, input: &Value, ctx: &Ctx, place: &Place, user: &str, grant: &Grant) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let workspace = &grant.workspace;
    let places = &hub.about.places;
    let same_name = grant.name.as_ref().filter(|_| hub.provider.installed());
    let mut workspaces = vec![workspace.clone()];
    if same_name.is_some() {
        let before = db.query("SELECT DISTINCT workspace FROM integration_connections WHERE sub_account_id = $1 AND account_id = $2 AND provider = $3 AND workspace_name = $4",
            params![&place.sub_account_id, &place.account_id, hub.about.id, same_name]).await?;
        workspaces.extend(before.iter().map(|row| row.string("workspace")));
        workspaces.sort();
        workspaces.dedup();
    }
    for workspace in &workspaces {
        lock_workspace(db, hub, workspace).await?;
    }
    if let Some(person) = &grant.tokens.person {
        lock_person(db, hub, person).await?;
    }
    let earlier = one(db, &format!("SELECT {COLUMNS} FROM integration_connections
         WHERE sub_account_id = $1 AND account_id = $2 AND provider = $3 AND (workspace = $4 OR workspace_name = $5)
         ORDER BY workspace = $4 DESC, status = 'connected' DESC, connected_at DESC, id DESC LIMIT 1 FOR UPDATE"),
         params![&place.sub_account_id, &place.account_id, hub.about.id, workspace, same_name]).await?;
    let id = earlier.as_ref().map(|row| row.string("id")).unwrap_or_else(new_id);
    let mut kept = earlier.as_ref().map(allowed).unwrap_or_default();
    let mut offered = keep_names(hub, &kept, grant.places.clone());
    let chosen = if input.get(places.field).is_some() {
        let chosen = choose(hub, places, input, &offered, grant.name.as_ref().unwrap_or(workspace))?;
        if places.chosen == Chosen::WithApproval {
            let chose = |place: &Allowed| chosen.iter().any(|one| one.there() == place.there());
            kept.retain(|old| chose(old) && !offered.iter().any(|(place, now)| *now == old.name && !same(old, place) && chose(place)));
            offered = keep_names(hub, &kept, grant.places.clone());
        }
        offered.iter().map(|(place, _)| place).filter(|place| chosen.iter().any(|one| one.there() == place.there())).cloned().collect()
    } else {
        unsaid(hub, place, grant, earlier.as_ref(), &offered).await?
    };
    let ids = ids_of(hub, &chosen, earlier.as_ref(), &offered);
    let sharers = sharers(hub, workspace, &id).await?;
    let last_turn = sharers.iter().map(|holder| holder.turn).chain(earlier.as_ref().and_then(|row| row.i64("token_turn"))).max().unwrap_or(0);
    let turn = last_turn + i64::from(grant.tokens.refresh.is_some());
    let token = seal(db, hub, &grant.tokens).await?;
    let names = Param::json(&json!(chosen.iter().map(|one| &one.name).collect::<Vec<_>>()));
    let place_ids = Param::json(&json!(ids));
    if earlier.is_some() {
        db.execute(
            "UPDATE integration_connections SET places = $4, status = 'connected', token_secret_id = $5, connected_by = $6, connected_at = now(), version = version + 1,
             workspace_name = $7, place_ids = $8, lost_places = '{}', unheard_places = '{}', token_turn = $9::bigint, refresh_until = NULL, workspace = $10, own_id = $11, approved_by = $12,
             more_places = (SELECT coalesce(jsonb_object_agg(kind, kept || jsonb_build_object('lost', '{}'::jsonb)), '{}') FROM jsonb_each(more_places) AS each (kind, kept))
             WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![&place.sub_account_id, &place.account_id, &id, names, &token, user, grant.name.as_ref(), place_ids, turn.to_string(), workspace, grant.own_id.as_ref(), grant.tokens.person.as_ref()],
        ).await?;
    } else {
        db.execute(
            "INSERT INTO integration_connections (sub_account_id, account_id, id, provider, workspace, places, status, token_secret_id, connected_by, workspace_name, place_ids, token_turn, own_id, approved_by)
             VALUES ($1, $2, $3, $4, $5, $6, 'connected', $7, $8, $9, $10, $11::bigint, $12, $13)",
            params![&place.sub_account_id, &place.account_id, &id, hub.about.id, workspace, names, &token, user, grant.name.as_ref(), place_ids, turn.to_string(), grant.own_id.as_ref(), grant.tokens.person.as_ref()],
        ).await?;
    }
    give_back_unused(ctx, place.clone(), hub.clone());
    for workspace in &workspaces {
        match_events(db, place, hub, workspace).await?;
    }
    hub.provider.ready(hub, &grant.tokens, &ids).await?;
    if hub.provider.listens() {
        listen(hub, db, place, &id, &chosen, &grant.tokens).await?;
    }
    let row = load(db, hub, place, &id, false).await?.ok_or_else(|| Error::other("the connection vanished"))?;
    greet(ctx, hub.clone(), place.clone(), id.clone(), token, grant.tokens.clone(), new_places(earlier.as_ref(), &chosen));
    if !sharers.is_empty() {
        let hub = hub.clone();
        let tokens = grant.tokens.clone();
        ctx.keep(Box::new(move |_| {
            Box::pin(async move {
                share(&hub, &sharers, turn, &tokens).await;
                Ok(())
            })
        }));
    }
    ctx.activity.change(ChangeLine::new(
        hub.kind(),
        id,
        earlier.as_ref().map(|row| snapshot(hub, row)),
        Some(snapshot(hub, &row)),
        earlier.as_ref().and_then(|r| r.i64("version")),
        if earlier.is_some() { row.i64("version").unwrap_or(0) } else { 1 },
    ));
    Ok(out(hub, &row))
}

async fn listen(hub: &Hub, db: &Db, place: &Place, id: &str, places: &[Allowed], tokens: &Tokens) -> Result<(), Error> {
    let refused = hub.provider.listen(hub, db, &listener(place, id, places), tokens, &[]).await?;
    let lost = unheard(places, &refused);
    if !lost.is_empty() {
        let sql = "UPDATE integration_connections SET unheard_places = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3";
        db.execute(sql, params![&place.sub_account_id, &place.account_id, id, Param::json(&json!(lost))]).await?;
    }
    Ok(())
}

pub async fn look_after(hub: &Arc<Hub>) -> Result<(), Error> {
    let sql = "SELECT account_id, sub_account_id, id, workspace, places <> '[]' AS chosen FROM public.integration_connections
                WHERE provider = $1 AND status = 'connected' AND engine.place_frozen(account_id, sub_account_id) IS NULL
                  AND NOT EXISTS (SELECT 1 FROM public.accounts a WHERE a.id = account_id AND (a.closed_at IS NOT NULL OR a.suspended_at IS NOT NULL)) ORDER BY id";
    let rows = hub.platform.database.system(|db| async move { Ok(db.query(sql, params![hub.about.id]).await?) }).await?;
    for row in rows {
        let place = Place { account_id: row.string("account_id"), sub_account_id: row.string("sub_account_id") };
        let id = row.string("id");
        let asked = match due_today(hub, &place, &id).await {
            Ok(true) => steps::recheck(hub, &place, &row.string("workspace"), &id).await,
            asked => asked.map(|_| ()),
        };
        if let Err(error) = asked {
            report_error(hub.about.id, &error.to_string());
            if slowed(&error) || matches!(&error, Error::Other(_)) || error.as_tool().is_some_and(|error| error.code == ErrorCode::Internal) {
                break;
            }
        } else if hub.provider.listens()
            && row.bool("chosen") == Some(true)
            && let Err(error) = note_unheard(hub, &place, &id).await
        {
            report_error(hub.about.id, &error.to_string());
        }
    }
    Ok(())
}

async fn due_today(hub: &Hub, place: &Place, id: &str) -> Result<bool, Error> {
    let now = hub.now();
    let values = params![&place.sub_account_id, &place.account_id, format!("asked {id}"), iso_ms(now), iso_ms(now - 86_400_000)];
    let sql = "INSERT INTO integration_notes (sub_account_id, account_id, key, note, noted_at) VALUES ($1, $2, $3, '{}', $4::timestamptz)
               ON CONFLICT (sub_account_id, account_id, key) DO UPDATE SET noted_at = excluded.noted_at WHERE integration_notes.noted_at <= $5::timestamptz";
    hub.platform.database.with_side_tenant(&tenant(place), |db| async move { Ok(db.execute(sql, values).await? > 0) }).await
}

async fn note_unheard(hub: &Arc<Hub>, place: &Place, id: &str) -> Result<(), Error> {
    let database = &hub.platform.database;
    let Some(row) = database.with_side_tenant(&tenant(place), |db| async move { load(&db, hub, place, id, false).await }).await? else { return Ok(()) };
    if row.string("status") != "connected" {
        return Ok(());
    }
    let tokens = tokens_of(hub, place, &row, None).await?;
    let (places, noted) = (allowed(&row), row.value("unheard_places"));
    let dropped = hub.provider.dropped(hub, &listener(place, id, &places), &tokens).await?;
    let now: JsonObject = unheard(&places, &dropped).into_iter().map(|(name, why)| { let why = noted.get(&name).cloned().unwrap_or(why); (name, why) }).collect();
    let now = json!(now);
    if now == noted {
        return Ok(());
    }
    let sql = "UPDATE integration_connections SET unheard_places = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND status = 'connected' AND unheard_places = $5 AND version = $6::bigint";
    let values = params![&place.sub_account_id, &place.account_id, id, Param::json(&now), Param::json(&noted), row.string("version")];
    database.with_side_tenant(&tenant(place), |db| async move { Ok(db.execute(sql, values).await?) }).await?;
    Ok(())
}

fn listen_again(ctx: &Ctx, hub: &Arc<Hub>, place: &Place, id: &str, tokens: Tokens) {
    if !hub.provider.listens() {
        return;
    }
    let (hub, place, id) = (hub.clone(), place.clone(), id.to_owned());
    ctx.keep(Box::new(move |db| {
        Box::pin(async move {
            if let Some(row) = load(&db, &hub, &place, &id, true).await?.filter(|row| row.string("status") == "connected") {
                listen(&hub, &db, &place, &id, &allowed(&row), &tokens).await?;
            }
            Ok(())
        })
    }));
}

pub async fn disconnect(hub: Arc<Hub>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let db = db_of(&ctx)?;
    let name = hub.about.name;
    let id = input["id"].as_str().unwrap_or_default();
    let workspace = load(db, &hub, &place, id, false).await?.ok_or_else(not_found)?.string("workspace");
    lock_workspace(db, &hub, &workspace).await?;
    let row = load(db, &hub, &place, id, true).await?.ok_or_else(not_found)?;
    let id = row.string("id");
    let secret = row.str("token_secret_id");
    let mut output = out(&hub, &row);
    give_back_unused(&ctx, place.clone(), hub.clone());
    if row.string("status") == "disconnected" && secret.is_none() {
        output["affectedWorkflows"] = json!([]);
        return Ok(kept(&ctx, output));
    }
    let affected = used_by(&ctx, db, &hub, &place, &id).await?;
    let sealed = match &secret {
        Some(secret) => secrets::get(db, secret, &hub.token_purpose()).await?,
        None => None,
    };
    let tokens = sealed.map(Tokens::opened);
    if hub.provider.listens() {
        hub.provider.stop(&hub, db, &listener(&place, &id, &[]), tokens.as_ref()).await?;
    }
    if let Some(tokens) = tokens {
        let sharers = sharers(&hub, &workspace, &id).await?;
        if !sharers.is_empty() {
            if !share(&hub, &sharers, row.i64("token_turn").unwrap_or(0), &tokens).await {
                return Err(ToolError::internal(format!("{name} is still connected: we could not finish disconnecting it. Try again.")).into());
            }
        } else if !person_needed(db, &hub, &tokens, &id).await? {
            let called = row.str("workspace_name").unwrap_or_else(|| workspace.clone());
            let Ok(left) = hub.provider.leave(&hub, &tokens, &called).await else {
                listen_again(&ctx, &hub, &place, &id, tokens);
                return Err(
                    invalid("id", format!("{name} did not confirm it took the token back, so {name} is still connected. Try disconnecting again.")).into()
                );
            };
            if let Some(left) = left {
                output["leftToDo"] = left.into();
            }
        }
    }
    let after = one(db,
        "UPDATE integration_connections SET status = 'disconnected', token_secret_id = NULL, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
        params![&place.sub_account_id, &place.account_id, &id]).await?;
    if let Some(secret) = secret {
        secrets::delete(db, &secret).await?;
    }
    match_events(db, &place, &hub, &workspace).await?;
    let mut next = snapshot(&hub, &row);
    next.insert("status".into(), "disconnected".into());
    ctx.activity.change(ChangeLine::new(
        hub.kind(),
        &id,
        Some(snapshot(&hub, &row)),
        Some(next),
        row.i64("version"),
        after.and_then(|row| row.i64("version")).unwrap_or(0),
    ));
    ctx.activity.event(BusinessEventInput::new(
        format!("integrations.{}.disconnected", hub.about.id),
        json_object(&json!({"connectionId": id, "workspace": workspace})),
    ));
    output["status"] = "disconnected".into();
    output["affectedWorkflows"] = affected;
    Ok(output)
}

pub async fn list(hub: Arc<Hub>, _input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let rows = db_of(&ctx)?
        .query(
            &format!("SELECT {COLUMNS} FROM integration_connections WHERE sub_account_id = $1 AND account_id = $2 AND provider = $3 ORDER BY connected_at, id"),
            params![&place.sub_account_id, &place.account_id, hub.about.id],
        )
        .await?;
    Ok(json!({"available": hub.available(), "connections": rows.iter().map(|row| out(&hub, row)).collect::<Vec<_>>() }))
}
