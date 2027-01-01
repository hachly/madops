// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use madops_base::attention::{app_link, fix_page};
use madops_base::context::{BusinessEventInput, ChangeLine, Ctx, NeededRight, OutsideAgain, OutsideOptions};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, ToolError, WaitsFor};
use madops_base::front::log::report_error;
use madops_base::identity::crypto::sha256_hex;
use madops_base::ids::new_id;
use madops_base::json::{JsonObject, iso_ms};
use madops_base::kit::secrets;
use madops_base::outbox::{ActionInput, AppendOptions, append_action};
use madops_base::params;
use madops_base::record::{ID, Place, RECORD_ID, VisibleOptions, db_of, invalid, json_object, kept, not_found, one, place_of, record_page, visible_record};
use madops_base::runtime::operations::{
    ClaimResult, OperationClaim, OperationKey, OperationState, OperationStore, PostgresOperationStore, operation_key,
};
use madops_base::seams::declared::brands::require_brands;
use madops_base::shared::domain_name::routable;
use madops_base::tenant::TenantContext;
use madops_base::tool::{ActionClass, BoxFuture};
use madops_base::z::Schema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::connections::{Allowed, allowed, allowed_of, load, lost_there, match_events, named};
use crate::follow::{self, Follower};
use crate::hub::Hub;
use crate::provider::{Done, Places, Thing, Tokens};
use crate::tokens::{Access, Held, lock_workspace, open, tenant};

pub struct Step {
    pub tool: &'static str,
    pub made: &'static str,
    pub event: &'static str,
    pub verb: &'static str,
    pub again: Result<OutsideAgain, &'static str>,
}

pub struct Ask {
    pub hub: Arc<Hub>,
    pub token: String,
    pub place: String,
    pub key: String,
    pub button: Option<Button>,
    pub notes: Notes,
    pub person: Option<String>,
    pub workspace: String,
    pub also: BTreeMap<&'static str, String>,
}

#[derive(Clone)]
pub struct Notes {
    hub: Arc<Hub>,
    place: Place,
    key: String,
}

const NOTES_KEPT_DAYS: i64 = 30;

impl Notes {
    pub async fn read(&self) -> Result<Option<Value>, Error> {
        let values = params![&self.place.sub_account_id, &self.place.account_id, &self.key];
        let sql = "SELECT note FROM integration_notes WHERE sub_account_id = $1 AND account_id = $2 AND key = $3";
        self.hub.platform.database.with_side_tenant(&tenant(&self.place), |db| async move { Ok(one(&db, sql, values).await?.map(|row| row.value("note"))) }).await
    }

    pub async fn write(&self, note: &Value) -> Result<(), Error> {
        let (values, old) = (params![&self.place.sub_account_id, &self.place.account_id, &self.key, Param::json(note), iso_ms(self.hub.now())],
            params![&self.place.sub_account_id, &self.place.account_id, iso_ms(self.hub.now() - NOTES_KEPT_DAYS * 86_400_000)]);
        self.hub.platform.database.with_side_tenant(&tenant(&self.place), |db| async move {
            db.execute("DELETE FROM integration_notes WHERE sub_account_id = $1 AND account_id = $2 AND noted_at < $3::timestamptz", old).await?;
            db.execute("INSERT INTO integration_notes (sub_account_id, account_id, key, note, noted_at) VALUES ($1, $2, $3, $4, $5::timestamptz)
                        ON CONFLICT (sub_account_id, account_id, key) DO UPDATE SET note = excluded.note, noted_at = excluded.noted_at", values).await?;
            Ok(())
        }).await
    }

    pub async fn forget(&self) -> Result<(), Error> {
        let values = params![&self.place.sub_account_id, &self.place.account_id, &self.key];
        self.hub.platform.database.with_side_tenant(&tenant(&self.place), |db| async move {
            db.execute("DELETE FROM integration_notes WHERE sub_account_id = $1 AND account_id = $2 AND key = $3", values).await?;
            Ok(())
        }).await
    }

    pub async fn put_back(&self, earlier: Option<&impl Serialize>) -> Result<(), Error> {
        match earlier {
            Some(earlier) => self.write(&serde_json::to_value(earlier)?).await,
            None => self.forget().await,
        }
    }

    pub async fn claim(&self, thing: &str) -> Result<bool, Error> {
        let at = [self.place.sub_account_id.clone(), self.place.account_id.clone()];
        let (claim, own) = (format!("claimed {thing}"), self.key.clone());
        let now = iso_ms(self.hub.now());
        self.hub.platform.database.with_side_tenant(&tenant(&self.place), |db| async move {
            db.execute("INSERT INTO integration_notes (sub_account_id, account_id, key, note, noted_at) VALUES ($1, $2, $3, $4, $5::timestamptz) ON CONFLICT DO NOTHING",
                params![&at[0], &at[1], &claim, Param::json(&json!({"by": own})), now]).await?;
            let row = one(&db, "SELECT note FROM integration_notes WHERE sub_account_id = $1 AND account_id = $2 AND key = $3", params![&at[0], &at[1], &claim]).await?;
            let ours = row.is_some_and(|row| row.value("note")["by"] == json!(own));
            if ours {
                db.execute("UPDATE integration_notes SET note = note || $4 WHERE sub_account_id = $1 AND account_id = $2 AND key = $3",
                    params![&at[0], &at[1], &own, Param::json(&json!({"claimed": thing}))]).await?;
            }
            Ok(ours)
        }).await
    }

    pub async fn unclaimed(&self, what: &str, since: i64) -> Result<Vec<Value>, Error> {
        let values = params![&self.place.sub_account_id, &self.place.account_id, &self.key, what, iso_ms(since)];
        let sql = "SELECT note FROM integration_notes WHERE sub_account_id = $1 AND account_id = $2 AND key <> $3 AND note ->> 'what' = $4 AND note -> 'claimed' IS NULL AND noted_at > $5::timestamptz";
        self.hub.platform.database.with_side_tenant(&tenant(&self.place), |db| async move { Ok(db.query(sql, values).await?.iter().map(|row| row.value("note")).collect()) }).await
    }
}

#[derive(Clone)]
pub struct Button {
    pub label: &'static str,
    pub url: String,
}

pub fn button_input() -> Schema {
    RECORD_ID.clone().optional().describe("A Record of this Sub-account ({{record.id}} in a workflow): the message gets a button that opens it, for people who may see it there.")
}

async fn button_of(hub: &Hub, ctx: &Ctx, place: &Place, input: &Value) -> Result<Option<Button>, Error> {
    let Some(id) = input["button"].as_str() else { return Ok(None) };
    let record = visible_record(ctx, place, id, VisibleOptions::default()).await?;
    let Some((page, label)) = record_page(&record.kind, &record.id) else { return Ok(None) };
    let host = require_brands(&hub.platform.seams)?.app_host(&place.account_id, Some(&place.sub_account_id), true).await?;
    let Some(host) = host.filter(|host| routable(host)) else { return Ok(None) };
    Ok(Some(Button { label, url: app_link(&host, &fix_page(Some(&place.sub_account_id), &page))? }))
}

pub type Send = Arc<dyn Fn(Ask) -> BoxFuture<Result<Done, Error>> + std::marker::Send + Sync>;

fn not_connected(hub: &Hub, verb: &str, id: &str, status: &str) -> ToolError {
    let name = hub.about.name;
    let why = if status == "revoked" { format!("{name} took back our access to this workspace") } else { format!("{name} is disconnected here") };
    let mut error = ToolError::invalid(format!("{why}; an Admin must connect it again. Reconnect {name} to {verb}."))
        .with_field("connectionId", format!("{why}."));
    error.waits_for = Some(WaitsFor { kind: hub.kind(), id: id.into() });
    error
}

pub fn place_in(row: &Row, asked: &str) -> Result<Allowed, String> {
    one_of(&allowed(row), asked, "nothing")
}

fn place_of_kind(hub: &Hub, row: &Row, kind: &Places, asked: &str) -> Result<Allowed, String> {
    let nothing = if hub.provider.also_places().is_empty() { "nothing".to_owned() } else { format!("no {}", kind.many) };
    one_of(&allowed_of(hub, row, kind), asked, &nothing)
}

fn one_of(places: &[Allowed], asked: &str, nothing: &str) -> Result<Allowed, String> {
    if let Some(place) = named(places, asked) {
        return Ok(place.clone());
    }
    if places.is_empty() {
        return Err(format!("This connection allows {nothing} yet: an Admin chooses that in Settings."));
    }
    Err(format!("This connection allows only {}.", places.iter().map(|one| one.name.as_str()).collect::<Vec<_>>().join(", ")))
}

pub async fn check(hub: Arc<Hub>, step: &str, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let fixed = |value: &str| !value.contains("{{");
    let kinds = hub.provider.named_by(step).into_iter();
    let named: Vec<_> = kinds.filter_map(|kind| Some((kind, input[kind.key].as_str().filter(|place| fixed(place) && !place.is_empty())?))).collect();
    if let Some(id) = input["connectionId"].as_str()
        && fixed(id)
        && !named.is_empty()
        && ID.parse(&input["connectionId"]).is_ok()
        && let Some(row) = load(db_of(&ctx)?, &hub, &place_of(&ctx.tenant)?, id, false).await?
    {
        let wrong = named.into_iter().filter_map(|(kind, place)| Some((kind.key, place_of_kind(&hub, &row, kind, place).err()?)));
        return Ok(json!({"problems": wrong.map(|(key, message)| json!({"path": key, "message": message})).collect::<Vec<_>>()}));
    }
    Ok(json!({"problems": []}))
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Receipt {
    id: String,
    connection_id: String,
    #[serde(rename = "channel")]
    place: String,
    link: String,
    #[serde(rename = "postedAt")]
    made_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    followed: Option<Kept>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Kept {
    thing: Thing,
    by: Follower,
}

struct Made {
    hub: Arc<Hub>,
    step: &'static Step,
    receipt: Receipt,
}

impl Made {
    fn key(&self) -> &'static str {
        works_in(&self.hub, self.step).key
    }

    fn facts(&self) -> JsonObject {
        let receipt = &self.receipt;
        let mut facts = json_object(&json!({"connectionId": receipt.connection_id, self.key(): receipt.place, "link": receipt.link}));
        if let Some(kept) = &receipt.followed {
            facts.extend(json_object(&json!({"number": kept.thing.number, "recordId": kept.by.id})));
        }
        facts
    }

    fn output(&self) -> Value {
        let receipt = &self.receipt;
        let mut output = json!({self.key(): receipt.place, "link": receipt.link, "postedAt": receipt.made_at});
        if let Some(Kept { thing, .. }) = &receipt.followed {
            output["number"] = thing.number.clone().into();
            output["status"] = thing.state.clone().into();
            output["statusKind"] = thing.state_kind.clone().into();
        }
        output
    }

    fn activity(&self) -> (ChangeLine, BusinessEventInput) {
        let facts = self.facts();
        (ChangeLine::new(self.step.made, &self.receipt.id, None, Some(facts.clone()), None, 1), BusinessEventInput::new(self.step.event, facts))
    }

    async fn insert(&self, db: &Db, tenant: &TenantContext) -> Result<bool, Error> {
        let receipt = &self.receipt;
        let kept = receipt.followed.as_ref();
        let thing = kept.map(|kept| &kept.thing);
        let inserted = db.execute(
            "INSERT INTO integration_results (sub_account_id, account_id, id, connection_id, place, link, posted_by_kind, posted_by_id, posted_at,
                                              record_kind, record_id, outside_id, number, state_id, state, state_kind, state_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17::timestamptz) ON CONFLICT DO NOTHING",
            params![tenant.sub_account_id.as_ref(), &tenant.account_id, &receipt.id, &receipt.connection_id, &receipt.place, &receipt.link,
                    tenant.principal.kind.as_str(), &tenant.principal.id, &receipt.made_at,
                    kept.map(|kept| &kept.by.kind), kept.map(|kept| &kept.by.id), thing.map(|thing| &thing.id), thing.map(|thing| &thing.number),
                    thing.map(|thing| &thing.state_id), thing.map(|thing| &thing.state), thing.map(|thing| &thing.state_kind), thing.map(|thing| &thing.at)],
        ).await?;
        Ok(inserted > 0)
    }

    async fn record(&self, db: &Db, tenant: &TenantContext) -> Result<Option<String>, Error> {
        if !self.insert(db, tenant).await? {
            return Ok(None);
        }
        let (line, event) = self.activity();
        let action = ActionInput {
            action: self.step.tool.into(),
            action_class: Some(ActionClass::Irreversible),
            lines: vec![line],
            events: vec![event],
            needs: vec![NeededRight {
                module: "integrations".into(),
                action: "send".into(),
                sub_account_id: tenant.sub_account_id.clone(),
            }],
            ..Default::default()
        };
        let entry = append_action(db, tenant, &action, &AppendOptions { tenant_entered: true, continues: None }).await?;
        Ok(Some(entry.entry_id))
    }

    async fn recover(self, db: Db, tenant: TenantContext, key: OperationKey, claim: OperationClaim) -> Result<(), Error> {
        if let ClaimResult::Existing(row) = PostgresOperationStore.claim(&key, &claim, Some(&db)).await? {
            if row.result.as_ref() == Some(&self.output()) {
                return Ok(());
            }
            if row.state != OperationState::Running
                || row.tool != self.step.tool
                || row.input_hash != claim.input_hash
                || row.created_at != claim.created_at
            {
                self.record(&db, &tenant).await?;
                return Ok(());
            }
        }
        db.batch("SAVEPOINT step_receipt").await?;
        let (result, entry) = match self.record(&db, &tenant).await {
            Ok(entry) => (self.output(), entry),
            Err(_) => {
                db.batch("ROLLBACK TO SAVEPOINT step_receipt").await?;
                (serde_json::to_value(&self.receipt)?, None)
            }
        };
        PostgresOperationStore.complete(&key, &result, Some(&db), entry.as_deref(), None).await
    }
}

fn works_in(hub: &Hub, step: &Step) -> &'static Places {
    hub.provider.named_by(step.tool).first().copied().unwrap_or(&hub.about.places)
}

fn step_key(ctx: &Ctx) -> Result<OperationKey, Error> {
    let id = ctx.operation_id.as_deref().ok_or_else(|| Error::other("A step at an outside app needs an operation."))?;
    Ok(operation_key(&ctx.tenant, id))
}

pub async fn replay(hub: Arc<Hub>, step: &'static Step, saved: Value, ctx: Ctx) -> Result<Value, Error> {
    if saved.get("id").is_none() {
        return Ok(saved);
    }
    let made = Made { hub, step, receipt: serde_json::from_value(saved)? };
    let db = db_of(&ctx)?;
    let result = made.output();
    if let Some(entry) = made.record(db, &ctx.tenant).await? {
        PostgresOperationStore.complete(&step_key(&ctx)?, &result, Some(db), Some(&entry), None).await?;
    }
    Ok(result)
}

#[derive(Serialize, Deserialize)]
enum Ended {
    Made(Receipt),
    AccessEnded { secret: String },
    PlaceLost { why: String },
    Disconnected,
}

fn nothing_made(error: Error) -> Error {
    match error {
        Error::Tool(refusal) => refusal.not_delivered().into(),
        other => other,
    }
}

async fn open_before_making(hub: &Arc<Hub>, connection: &Connection, refused: Option<&str>) -> Result<Access, Error> {
    open(hub, &connection.place, &connection.workspace, &connection.id, refused).await.map_err(|error| match error {
        Error::Tool(refusal) => refusal.not_delivered().into(),
        other => {
            report_error("opening a work app's tokens", &other.to_string());
            ToolError::internal(format!("We could not renew our access to {}. Try again shortly.", hub.about.name)).not_delivered().into()
        }
    })
}

struct Connection {
    place: Place,
    workspace: String,
    id: String,
}

async fn with_tokens<T, Fut>(hub: &Arc<Hub>, connection: &Connection, call: impl Fn(Tokens) -> Fut + std::marker::Send) -> Result<Result<T, Ended>, Error>
where
    T: std::marker::Send,
    Fut: Future<Output = Result<Option<T>, Error>> + std::marker::Send,
{
    let mut refused: Option<Held> = None;
    loop {
        let held = match open_before_making(hub, connection, refused.as_ref().map(|held| held.tokens.access.as_str())).await? {
            Access::Open(held) => held,
            Access::Ended { secret } if refused.as_ref().is_some_and(|held| held.secret != secret) => {
                refused = None;
                continue;
            }
            Access::Ended { secret } => return Ok(Err(Ended::AccessEnded { secret })),
            Access::Closed => return Ok(Err(Ended::Disconnected)),
        };
        match call(held.tokens.clone()).await? {
            Some(answer) => return Ok(Ok(answer)),
            None if refused.is_some() => return Ok(Err(Ended::AccessEnded { secret: held.secret })),
            None => refused = Some(held),
        }
    }
}

struct Work {
    to: String,
    also: BTreeMap<&'static str, String>,
    key: String,
    button: Option<Button>,
}

async fn make_with_tokens(hub: &Arc<Hub>, connection: &Connection, work: &Work, send: &Send) -> Result<Result<(String, Option<Thing>), Ended>, Error> {
    let ended = with_tokens(hub, connection, |tokens| {
        let made = send(Ask {
            hub: hub.clone(),
            token: tokens.access,
            place: work.to.clone(),
            key: work.key.clone(),
            button: work.button.clone(),
            notes: Notes { hub: hub.clone(), place: connection.place.clone(), key: work.key.clone() },
            person: tokens.person,
            workspace: connection.workspace.clone(),
            also: work.also.clone(),
        });
        async move {
            Ok(match made.await.map_err(nothing_made)? {
                Done::Made { link } => Some(Ok((link, None))),
                Done::Linked(thing) => Some(Ok((thing.link.clone(), Some(thing)))),
                Done::PlaceLost { why } => Some(Err(Ended::PlaceLost { why })),
                Done::TokenRefused => None,
            })
        }
    })
    .await?;
    Ok(ended.and_then(|made| made))
}

pub async fn unless_refused<T>(hub: &Hub, tokens: &Tokens, read: Result<T, Error>) -> Result<Option<T>, Error> {
    match read {
        Ok(answer) => Ok(Some(answer)),
        Err(Error::Tool(error)) => Err(error.into()),
        Err(error) => if hub.provider.refuses(hub, tokens).await? { Ok(None) } else { Err(error) },
    }
}

pub async fn read<T, Fut>(hub: &Arc<Hub>, ctx: &Ctx, row: &Row, verb: &str, call: impl Fn(Arc<Hub>, Tokens) -> Fut + std::marker::Send + Sync + 'static) -> Result<T, Error>
where
    T: Serialize + DeserializeOwned + std::marker::Send + 'static,
    Fut: Future<Output = Result<Option<T>, Error>> + std::marker::Send + 'static,
{
    let (id, status) = (row.string("id"), row.string("status"));
    if status != "connected" {
        return Err(not_connected(hub, verb, &id, &status).into());
    }
    let connection = Connection { place: place_of(&ctx.tenant)?, workspace: row.string("workspace"), id: id.clone() };
    let at_provider = hub.clone();
    let answer = ctx.read_outside(async move { read_or_revoke(&at_provider, &connection, |tokens| call(at_provider.clone(), tokens)).await }).await?;
    answer.map_err(|status| not_connected(hub, verb, &id, &status).into())
}

async fn read_or_revoke<T, Fut>(hub: &Arc<Hub>, connection: &Connection, call: impl Fn(Tokens) -> Fut + std::marker::Send) -> Result<Result<T, String>, Error>
where
    T: std::marker::Send,
    Fut: Future<Output = Result<Option<T>, Error>> + std::marker::Send,
{
    Ok(match with_tokens(hub, connection, call).await? {
        Ok(answer) => Ok(answer),
        Err(Ended::AccessEnded { secret }) => {
            let Connection { place, workspace, id } = connection;
            let system = tenant(place);
            let marking = |db: Db| async move {
                let Some(version) = mark_revoked(&db, hub, place, workspace, id, &secret).await? else { return Ok(()) };
                let status = |status: &str| Some(json_object(&json!({"workspace": workspace, "status": status})));
                let action = ActionInput {
                    action: format!("{}.connections.revoked", hub.about.id),
                    action_class: Some(ActionClass::Irreversible),
                    lines: vec![ChangeLine::new(hub.kind(), id, status("connected"), status("revoked"), Some(version - 1), version)],
                    ..Default::default()
                };
                append_action(&db, &tenant(place), &action, &AppendOptions { tenant_entered: true, continues: None }).await.map(|_| ())
            };
            hub.platform.database.with_side_tenant(&system, marking).await?;
            Err("revoked".to_owned())
        }
        Err(_) => Err("disconnected".to_owned()),
    })
}

pub async fn recheck(hub: &Arc<Hub>, place: &Place, workspace: &str, id: &str) -> Result<(), Error> {
    let connection = Connection { place: place.clone(), workspace: workspace.to_owned(), id: id.to_owned() };
    let asked = |tokens: Tokens| async move { Ok((!hub.provider.refuses(hub, &tokens).await?).then_some(())) };
    read_or_revoke(hub, &connection, asked).await.map(|_| ())
}

pub async fn make(hub: Arc<Hub>, step: &'static Step, input: Value, ctx: Ctx, send: Send) -> Result<Value, Error> {
    make_for(hub, step, input, ctx, None, send).await
}

pub async fn make_for(hub: Arc<Hub>, step: &'static Step, input: Value, ctx: Ctx, by: Option<Follower>, send: Send) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let db = db_of(&ctx)?;
    let row = load(db, &hub, &place, input["connectionId"].as_str().unwrap_or_default(), false).await?.ok_or_else(not_found)?;
    let id = row.string("id");
    let status = row.string("status");
    if status != "connected" || row.str("token_secret_id").is_none() {
        return Err(not_connected(&hub, step.verb, &id, &status).into());
    }
    let places = works_in(&hub, step);
    let asked = input[places.key].as_str().unwrap_or_default().to_owned();
    let named = place_of_kind(&hub, &row, places, &asked).map_err(|problem| invalid(places.key, problem))?;
    let to = named.there().to_owned();
    let mut also = BTreeMap::new();
    for kind in hub.provider.named_by(step.tool).into_iter().skip(1) {
        if let Some(asked) = said(&input, kind.key) {
            also.insert(kind.key, place_of_kind(&hub, &row, kind, &asked).map_err(|problem| invalid(kind.key, problem))?.there().to_owned());
        }
    }
    let mut once = format!("{} {} {}", place.sub_account_id, step.tool, ctx.operation_id.as_deref().unwrap_or_default());
    if let Some(by) = &by {
        let already = follow::already(db, &place, &id, &by.id).await?;
        if let Some(live) = already.live {
            return Ok(kept(&ctx, follow::made(&hub, &live)));
        }
        once = format!("{} {id} {} {}", place.sub_account_id, by.id, already.gone);
    }
    let once = sha256_hex(&once);
    let work = Work { to, also, key: once, button: button_of(&hub, &ctx, &place, &input).await? };
    let key = step_key(&ctx)?;
    let operation =
        PostgresOperationStore.find(&key, ctx.now(), Some(db)).await?.ok_or_else(|| Error::other("The step lost its operation."))?;
    let claim = OperationClaim {
        tool: operation.tool,
        input_hash: operation.input_hash,
        created_at: operation.created_at,
        expires_at: operation.expires_at,
        holder: None,
    };
    let connection = Connection { place: place.clone(), workspace: row.string("workspace"), id: id.clone() };
    let outside = ctx.clone();
    let at_provider = hub.clone();
    let ended = ctx
        .services
        .outside(
            Box::new(move |_| {
                Box::pin(async move {
                    let (link, thing) = match make_with_tokens(&at_provider, &connection, &work, &send).await? {
                        Ok(made) => made,
                        Err(ended) => return Ok(serde_json::to_value(ended)?),
                    };
                    let receipt = Receipt { id: new_id(), connection_id: connection.id, place: asked, link, made_at: iso_ms(outside.now()), followed: thing.zip(by).map(|(thing, by)| Kept { thing, by }) };
                    let ended = serde_json::to_value(Ended::Made(receipt.clone()))?;
                    let made = Made { hub: at_provider, step, receipt };
                    let tenant = outside.tenant.clone();
                    outside.keep(Box::new(move |db| Box::pin(made.recover(db, tenant, key, claim))));
                    Ok(ended)
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: step.again.map_err(str::to_owned) }),
        )
        .await?;
    let receipt = match serde_json::from_value(ended)? {
        Ended::Made(receipt) => receipt,
        Ended::Disconnected => return Err(not_connected(&hub, step.verb, &id, "disconnected").not_delivered().into()),
        Ended::PlaceLost { why } => {
            let mut error = ToolError::invalid(format!("{} refused {}. {why}", hub.about.name, named.name)).with_field(places.key, why.clone()).not_delivered();
            error.waits_for = Some(WaitsFor { kind: hub.kind(), id: id.clone() });
            ctx.keep(Box::new(move |db| Box::pin(async move { mark_lost(&db, &hub, places, &place, &id, &named.name, Some(&why)).await })));
            return Err(error.into());
        }
        Ended::AccessEnded { secret } => {
            let error = not_connected(&hub, step.verb, &id, "revoked").not_delivered();
            let workspace = row.string("workspace");
            ctx.keep(Box::new(move |db| Box::pin(async move { mark_revoked(&db, &hub, &place, &workspace, &id, &secret).await.map(|_| ()) })));
            return Err(error.into());
        }
    };
    let made = Made { hub: hub.clone(), step, receipt };
    if !made.insert(db, &ctx.tenant).await? && made.receipt.followed.is_some() {
        return Ok(kept(&ctx, made.output()));
    }
    if lost_there(&hub, &row, places, &named.name) {
        mark_lost(db, &hub, places, &place, &made.receipt.connection_id, &named.name, None).await?;
    }
    let (line, event) = made.activity();
    ctx.activity.change(line);
    ctx.activity.event(event);
    Ok(made.output())
}

async fn mark_lost(db: &Db, hub: &Hub, kind: &Places, place: &Place, id: &str, name: &str, why: Option<&str>) -> Result<(), Error> {
    if kind.field != hub.about.places.field {
        db.execute(
            "UPDATE integration_connections SET more_places = jsonb_set(more_places, ARRAY[$6::text, 'lost'],
                    CASE WHEN $5::text IS NULL THEN (more_places -> $6 -> 'lost') - $4::text ELSE (more_places -> $6 -> 'lost') || jsonb_build_object($4::text, $5::text) END)
             WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND status = 'connected' AND more_places -> $6 -> 'places' ? $4::text",
            params![&place.sub_account_id, &place.account_id, id, name, why, kind.field],
        )
        .await?;
        return Ok(());
    }
    db.execute(
        "UPDATE integration_connections SET lost_places = CASE WHEN $5::text IS NULL THEN lost_places - $4::text ELSE lost_places || jsonb_build_object($4::text, $5::text) END
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND status = 'connected' AND places ? $4::text",
        params![&place.sub_account_id, &place.account_id, id, name, why],
    )
    .await?;
    Ok(())
}

pub async fn mark_revoked(db: &Db, hub: &Hub, place: &Place, workspace: &str, id: &str, secret: &str) -> Result<Option<i64>, Error> {
    lock_workspace(db, hub, workspace).await?;
    let revoked = one(
        db,
        "UPDATE integration_connections SET status = 'revoked', token_secret_id = NULL, version = version + 1
             WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND status = 'connected' AND token_secret_id = $4 RETURNING version::text AS version",
        params![&place.sub_account_id, &place.account_id, id, secret],
    )
    .await?;
    if revoked.is_some() {
        secrets::delete(db, secret).await?;
        match_events(db, place, hub, workspace).await?;
    }
    Ok(revoked.and_then(|row| row.i64("version")))
}

pub fn said(input: &Value, key: &str) -> Option<String> {
    input[key].as_str().map(str::trim).filter(|said| !said.is_empty()).map(str::to_owned)
}

pub fn filled(input: &Value, key: &'static str, message: &str) -> Result<(), Error> {
    if said(input, key).is_none() { Err(invalid(key, message).into()) } else { Ok(()) }
}
