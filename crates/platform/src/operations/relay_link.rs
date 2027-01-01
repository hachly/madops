// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::secrets::{SealedSecret, open_sealed_secret};
use madops_base::seams::declared::account::first_run_account;
use madops_base::seams::declared::platform::{RelayLink, RelayLinkSource, RelayLinkState, RelayProblem, RelayProvider, put_relay_link, relay_own};
use madops_base::seams::relay::{
    ConnectorOptions, HookBase, RelayConnector, RelayError, RelayFetch, RelayFilesPort, RelayInstallPort, RelayKey, RelaySignInPort, RelayStanding, TakenAnswer, TakenBegin, TakenEvents,
    relay_connector, relay_fetch, relay_files, relay_install, relay_sign_in, reqwest_fetch,
};
use madops_base::{Module, Platform};
use serde::Deserialize;
use serde_json::Value;

use crate::util::migrator;
use madops_base::json::string_of as text_of;

pub const RELAY_BACKUP: &str = "relay-backup";
pub const RELAY_CONNECTION: &str = "relay-connection";
pub const RELAY_KEY_PURPOSE: &str = "platform.relay-key";

const RELAY_CONNECT_KEY: &str = "relay-connect";
const STANDING_MS: u128 = 5 * 60_000;
const EVERY_MS: u64 = 15_000;
const CHANGED_MS: [u64; 2] = [200, 2_000];
const TAKEN_DAYS: i64 = 8;
const TAKING_SECONDS: i64 = 30;
const SWEEP_MS: u128 = 3_600_000;

const KEPT: &str = "
  SELECT o.account_id::text, o.data, o.updated_at, s.id::text AS secret_id, s.sub_account_id::text, s.purpose, s.sealed,
         k.id::text AS key_id, k.sub_account_id::text AS key_sub_account_id, k.wraps
    FROM platform_objects o
    LEFT JOIN secrets.secrets s ON s.account_id = o.account_id AND s.id::text = o.data->>'secretId'
    LEFT JOIN secrets.data_keys k ON k.account_id = s.account_id AND k.id = s.data_key_id
   WHERE o.kind = $1 AND o.sub_account_id IS NULL AND o.deleted_at IS NULL AND o.account_id = tenancy.install_account_id()
   ORDER BY o.id DESC
   LIMIT 1";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Fixed {
    pub url: String,
    pub key: RelayKey,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkOptions {
    #[serde(default)]
    pub fixed: Option<Fixed>,
    #[serde(default)]
    pub default_url: Option<String>,
    #[serde(default)]
    pub own: BTreeMap<RelayProvider, bool>,
    #[serde(default)]
    pub hook_base: Option<String>,
    #[cfg(feature = "harness")]
    #[serde(default)]
    pub providers: BTreeMap<RelayProvider, bool>,
}

enum Source {
    Settings { fixed: Option<Fixed>, default_url: Option<String> },
    #[cfg(feature = "harness")]
    Harness(Arc<dyn madops_base::harness::HarnessBridge>),
}

struct Heard {
    key: String,
    standing: RelayStanding,
    at: Instant,
}

#[derive(Default)]
struct Live {
    #[cfg(feature = "harness")]
    known: bool,
    fixed: bool,
    state: Option<RelayLinkState>,
    heard: Option<Heard>,
    key_refused: Option<String>,
    told: Option<String>,
}

type Reading = Shared<BoxFuture<'static, Result<(), String>>>;

pub struct PlatformRelayLink {
    me: Weak<PlatformRelayLink>,
    platform: Platform,
    source: Source,
    own_fetch: Arc<dyn RelayFetch>,
    live: Mutex<Live>,
    reading: Mutex<Option<Reading>>,
    #[cfg(feature = "harness")]
    shared: tokio::sync::Mutex<Option<(RelayLinkState, Option<RelayStanding>)>>,
}

fn fixed_state(fixed: &Fixed) -> RelayLinkState {
    RelayLinkState {
        source: RelayLinkSource::Settings,
        url: fixed.url.clone(),
        key: fixed.key.clone(),
        install_id: None,
        level: None,
        providers: BTreeMap::new(),
        account_id: None,
        at: None,
    }
}

pub fn providers_of(value: Option<&Value>) -> BTreeMap<RelayProvider, bool> {
    let mut out = BTreeMap::new();
    for (key, flag) in value.and_then(Value::as_object).into_iter().flatten() {
        if let (Ok(provider), Some(flag)) = (serde_json::from_value::<RelayProvider>(Value::String(key.clone())), flag.as_bool()) {
            out.insert(provider, flag);
        }
    }
    out
}

async fn opened(row: &Row) -> Result<Option<RelayLinkState>, Error> {
    let data = row.value("data");
    if data.get("status").and_then(Value::as_str) != Some("connected") {
        return Ok(None);
    }
    let Some(key_id) = text_of(&data, "keyId") else { return Ok(None) };
    let sealed: Option<Vec<u8>> = row.get("sealed").map_err(Error::from)?;
    let (Some(secret_id), Some(sealed), Some(purpose), Some(data_key_id), Value::Object(wraps)) = (row.str("secret_id"), sealed, row.str("purpose"), row.str("key_id"), row.value("wraps")) else {
        return Ok(None);
    };
    let account_id = row.string("account_id");
    let secret = open_sealed_secret(
        &SealedSecret {
            secret_id,
            account_id: account_id.clone(),
            sub_account_id: row.str("sub_account_id"),
            purpose,
            sealed,
            data_key_id,
            data_key_sub_account_id: row.str("key_sub_account_id"),
            data_key_wraps: wraps,
        },
        RELAY_KEY_PURPOSE,
    )
    .await?;
    Ok(Some(RelayLinkState {
        source: RelayLinkSource::Connect,
        url: text_of(&data, "url").unwrap_or_default(),
        key: RelayKey { id: key_id, secret },
        install_id: text_of(&data, "installId"),
        level: text_of(&data, "level"),
        providers: providers_of(data.get("providers")),
        account_id: Some(account_id),
        at: text_of(&data, "at"),
    }))
}

pub async fn read_connection(migrator: &Db) -> Result<Option<RelayLinkState>, Error> {
    let found = migrator.query_opt(KEPT, &[Param::from(RELAY_CONNECTION)]).await?;
    match found {
        Some(row) => opened(&row).await,
        None => Ok(None),
    }
}

#[cfg(feature = "harness")]
struct LinkFetch {
    bridge: Arc<dyn madops_base::harness::HarnessBridge>,
}

#[cfg(feature = "harness")]
#[async_trait]
impl RelayFetch for LinkFetch {
    async fn fetch(&self, request: madops_base::seams::relay::FetchRequest) -> Result<madops_base::seams::relay::FetchResponse, madops_base::seams::networks::Unreached> {
        use madops_base::seams::relay::unanswered;
        let asked = serde_json::to_value(&request).map_err(unanswered)?;
        let answer = madops_base::seams::networks::bridge::call(self.bridge.as_ref(), "fakes/relayLink/fetch", vec![asked]).await.map_err(|thrown| unanswered(thrown.message))?;
        serde_json::from_value(answer).map_err(|e| unanswered(format!("fakes/relayLink/fetch: the harness answered in another shape: {e}")))
    }
}

#[cfg(feature = "harness")]
#[derive(Deserialize)]
struct FirstAccount {
    id: Option<String>,
}

impl PlatformRelayLink {
    fn new(platform: &Platform) -> Arc<Self> {
        #[cfg(feature = "harness")]
        if let Some(bridge) = madops_base::harness::bridge(&platform.seams) {
            return Self::made(platform, Source::Harness(bridge), Live::default());
        }
        let config = madops_base::front::config::installed_config(&platform.seams);
        let fixed = config.as_ref().and_then(|c| c.relay.as_ref()).map(|r| Fixed {
            url: r.url.clone(),
            key: RelayKey { id: r.key.id.clone(), secret: r.key.secret.clone() },
        });
        let default_url = config.and_then(|c| c.relay_connect_url.clone());
        let live = Live { fixed: fixed.is_some(), state: fixed.as_ref().map(fixed_state), ..Live::default() };
        Self::made(platform, Source::Settings { fixed, default_url }, live)
    }

    fn made(platform: &Platform, source: Source, live: Live) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            platform: platform.clone(),
            source,
            own_fetch: reqwest_fetch(),
            live: Mutex::new(live),
            reading: Mutex::new(None),
            #[cfg(feature = "harness")]
            shared: tokio::sync::Mutex::new(None),
        })
    }

    #[cfg(feature = "harness")]
    fn know(&self, options: &LinkOptions) {
        let mut live = lock(&self.live);
        if live.known {
            return;
        }
        live.known = true;
        if let Some(fixed) = &options.fixed {
            live.fixed = true;
            live.state = Some(RelayLinkState { providers: options.providers.clone(), ..fixed_state(fixed) });
        }
    }

    pub async fn options(&self) -> Result<LinkOptions, Error> {
        match &self.source {
            Source::Settings { fixed, default_url } => Ok(LinkOptions {
                fixed: fixed.clone(),
                default_url: default_url.clone(),
                own: relay_own(&self.platform.seams),
                hook_base: Some(self.platform.settings()?.hook_base.clone()),
                #[cfg(feature = "harness")]
                providers: BTreeMap::new(),
            }),
            #[cfg(feature = "harness")]
            Source::Harness(bridge) => {
                let options: LinkOptions = madops_base::harness::bridged(bridge.as_ref(), "fakes/relayLink/options", &serde_json::json!({})).await?;
                self.know(&options);
                Ok(options)
            }
        }
    }

    pub async fn first_account(&self) -> Result<Option<String>, Error> {
        match &self.source {
            Source::Settings { .. } => first_run_account(&migrator(&self.platform).await?).await,
            #[cfg(feature = "harness")]
            Source::Harness(bridge) => {
                let found: FirstAccount = madops_base::harness::bridged(bridge.as_ref(), "fakes/relayLink/firstAccount", &serde_json::json!({})).await?;
                Ok(found.id)
            }
        }
    }

    pub fn key(&self) -> Result<[u8; 32], Error> {
        self.platform.key(RELAY_CONNECT_KEY)
    }

    pub fn fetcher(&self) -> Arc<dyn RelayFetch> {
        match &self.source {
            Source::Settings { .. } => relay_fetch(&self.platform.seams).unwrap_or_else(|_| self.own_fetch.clone()),
            #[cfg(feature = "harness")]
            Source::Harness(bridge) => Arc::new(LinkFetch { bridge: bridge.clone() }),
        }
    }

    pub fn connector(&self, state: &RelayLinkState) -> Arc<dyn RelayConnector> {
        relay_connector(ConnectorOptions { url: state.url.clone(), key: state.key.clone(), fetch: self.fetcher(), now: Some(self.platform.clock.clone()), on_cost: None })
    }

    pub fn connector_now(&self) -> Option<Arc<dyn RelayConnector>> {
        self.current().map(|state| self.connector(&state))
    }

    pub async fn read_connection(&self) -> Result<Option<RelayLinkState>, Error> {
        read_connection(&migrator(&self.platform).await?).await
    }

    pub async fn state_now(&self, options: &LinkOptions) -> Result<Option<RelayLinkState>, Error> {
        if options.fixed.is_some() { Ok(self.current()) } else { self.read_connection().await }
    }

    fn report(&self, problem: &str) {
        #[cfg(feature = "harness")]
        if matches!(self.source, Source::Harness(_)) {
            madops_base::front::harness::unexpected(problem, "relay connection");
            return;
        }
        madops_base::front::log::report_error("relay.connection", problem);
    }

    async fn heard_standing(&self) -> Option<RelayStanding> {
        let now = self.current()?;
        match relay_install(&self.connector(&now)).status().await {
            Ok(found) => {
                let mut live = lock(&self.live);
                live.heard = Some(Heard { key: now.key.id.clone(), standing: found.clone(), at: Instant::now() });
                live.key_refused = None;
                Some(found)
            }
            Err(error) => {
                if matches!(error, RelayError::Refusal { status: 401, .. }) {
                    lock(&self.live).key_refused = Some(now.key.id.clone());
                } else {
                    self.report(&error.to_string());
                }
                None
            }
        }
    }

    async fn tell(&self, options: &LinkOptions) -> Result<(), RelayError> {
        let Some(now) = self.current() else { return Ok(()) };
        let Some(hook_base) = options.hook_base.clone() else { return Ok(()) };
        let mark = format!("{}\n{}\n{hook_base}", now.url, now.key.id);
        let (told, stale) = {
            let live = lock(&self.live);
            let stale = live.heard.as_ref().is_none_or(|heard| heard.key != now.key.id || heard.at.elapsed().as_millis() > STANDING_MS);
            (live.told.as_deref() == Some(mark.as_str()), stale)
        };
        if told {
            if stale {
                self.heard_standing().await;
            }
            return Ok(());
        }
        relay_install(&self.connector(&now)).hooks(&HookBase { base: hook_base }).await?;
        lock(&self.live).told = Some(mark);
        self.heard_standing().await;
        Ok(())
    }

    async fn read_and_tell(&self, options: &LinkOptions) -> Result<(), String> {
        let found = self.read_connection().await.map_err(|e| e.to_string())?;
        {
            let mut live = lock(&self.live);
            if found.is_none() {
                live.heard = None;
            }
            live.state = found;
        }
        if let Err(error) = self.tell(options).await {
            self.report(&error.to_string());
        }
        Ok(())
    }

    pub async fn refresh_link(&self) -> Result<(), Error> {
        let options = self.options().await?;
        if lock(&self.live).fixed {
            if let Err(error) = self.tell(&options).await {
                self.report(&error.to_string());
            }
            return Ok(());
        }
        let Some(me) = self.me.upgrade() else { return Ok(()) };
        let reading = {
            let mut slot = lock(&self.reading);
            match slot.as_ref() {
                Some(reading) => reading.clone(),
                None => {
                    let made: Reading = async move {
                        let out = me.read_and_tell(&options).await;
                        *lock(&me.reading) = None;
                        out
                    }
                    .boxed()
                    .shared();
                    *slot = Some(made.clone());
                    made
                }
            }
        };
        reading.await.map_err(Error::other)
    }

    pub async fn quietly(&self) {
        if let Err(error) = self.refresh_link().await {
            self.report(&error.to_string());
        }
    }

    #[cfg(feature = "harness")]
    async fn share_link(&self) -> Result<(), Error> {
        let Source::Harness(bridge) = &self.source else { return Ok(()) };
        let mut shared = self.shared.lock().await;
        let next = {
            let live = lock(&self.live);
            live.state.as_ref().map(|state| {
                let standing = live.heard.as_ref().filter(|h| h.key == state.key.id).map(|h| h.standing.clone());
                (state.clone(), standing)
            })
        };
        if *shared != next {
            bridge.post("fakes/relayLink/state", &serde_json::json!({ "link": next })).await?;
            *shared = next;
        }
        Ok(())
    }
}

#[async_trait]
impl RelayLink for PlatformRelayLink {
    fn current(&self) -> Option<RelayLinkState> {
        lock(&self.live).state.clone()
    }

    fn serves(&self, provider: RelayProvider, seam: &str) -> bool {
        let live = lock(&self.live);
        let Some(state) = &live.state else { return false };
        state.uses(provider) && live.heard.as_ref().is_some_and(|heard| heard.key == state.key.id && heard.standing.seams.iter().any(|s| s == seam))
    }

    async fn refresh(&self) -> Result<(), Error> {
        self.refresh_link().await
    }

    async fn standing(&self) -> Option<RelayStanding> {
        self.heard_standing().await
    }

    fn standing_now(&self) -> Option<RelayStanding> {
        let live = lock(&self.live);
        let state = live.state.as_ref()?;
        live.heard.as_ref().filter(|heard| heard.key == state.key.id).map(|heard| heard.standing.clone())
    }

    fn problem(&self) -> Option<RelayProblem> {
        let live = lock(&self.live);
        let state = live.state.as_ref()?;
        if live.key_refused.as_deref() == Some(state.key.id.as_str()) {
            return Some(RelayProblem::Key);
        }
        let now = live.heard.as_ref().filter(|heard| heard.key == state.key.id).map(|heard| &heard.standing)?;
        if now.suspended.is_some() {
            Some(RelayProblem::Suspended)
        } else if now.balance_micros <= 0.0 {
            Some(RelayProblem::Balance)
        } else {
            None
        }
    }

    fn files(&self) -> Option<Arc<dyn RelayFilesPort>> {
        self.connector_now().map(|connector| relay_files(&connector))
    }

    fn sign_in(&self) -> Option<Arc<dyn RelaySignInPort>> {
        self.connector_now().map(|connector| relay_sign_in(&connector))
    }

    fn install(&self) -> Option<Arc<dyn RelayInstallPort>> {
        self.connector_now().map(|connector| relay_install(&connector))
    }

    fn changed(&self) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        for ms in CHANGED_MS {
            let Some(me) = self.me.upgrade() else { return };
            runtime.spawn(async move {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                me.quietly().await;
            });
        }
    }
}

pub fn link_of(platform: &Platform) -> Result<Arc<PlatformRelayLink>, Error> {
    platform.seams.find::<PlatformRelayLink>().ok_or_else(|| Error::other("No relay link is registered: the platform crate provides it"))
}

struct TakenRelayEvents {
    platform: Platform,
    swept: Mutex<Option<Instant>>,
}

#[async_trait]
impl TakenEvents for TakenRelayEvents {
    async fn begin(&self, id: &str, digest: &str) -> Result<TakenBegin, Error> {
        let m = migrator(&self.platform).await?;
        let sweep = {
            let mut swept = lock(&self.swept);
            let due = swept.is_none_or(|at| at.elapsed().as_millis() > SWEEP_MS);
            if due {
                *swept = Some(Instant::now());
            }
            due
        };
        if sweep {
            m.query("DELETE FROM platform_relay_events WHERE taken_at < now() - make_interval(days => $1)", &[Param::from(TAKEN_DAYS)]).await?;
        }
        let made = m.query("INSERT INTO platform_relay_events (id, digest) VALUES ($1, $2) ON CONFLICT (id) DO NOTHING RETURNING id", &[Param::from(id), Param::from(digest)]).await?;
        if made.len() == 1 {
            return Ok(TakenBegin::Run);
        }
        let Some(earlier) = m.query_opt("SELECT digest, status, body FROM platform_relay_events WHERE id = $1", &[Param::from(id)]).await? else {
            return Ok(TakenBegin::Running);
        };
        if earlier.str("digest").as_deref() != Some(digest) {
            return Ok(TakenBegin::Different);
        }
        if let Some(status) = earlier.i64("status") {
            return Ok(TakenBegin::Answered(TakenAnswer { status: u16::try_from(status).unwrap_or_default(), body: earlier.str("body").unwrap_or_default() }));
        }
        let over = m
            .query(
                "UPDATE platform_relay_events SET taken_at = now() WHERE id = $1 AND status IS NULL AND taken_at < now() - make_interval(secs => $2) RETURNING id",
                &[Param::from(id), Param::from(TAKING_SECONDS)],
            )
            .await?;
        Ok(if over.len() == 1 { TakenBegin::Run } else { TakenBegin::Running })
    }

    async fn finish(&self, id: &str, answer: Option<TakenAnswer>) -> Result<(), Error> {
        let m = migrator(&self.platform).await?;
        match answer {
            None => m.query("DELETE FROM platform_relay_events WHERE id = $1 AND status IS NULL", &[Param::from(id)]).await?,
            Some(answer) => m.query("UPDATE platform_relay_events SET status = $2, body = $3 WHERE id = $1", &[Param::from(id), Param::from(i64::from(answer.status)), Param::from(answer.body)]).await?,
        };
        Ok(())
    }
}

fn provide(platform: &Platform) {
    let link = PlatformRelayLink::new(platform);
    platform.seams.put(link.clone());
    put_relay_link(&platform.seams, link.clone());
    platform.seams.put::<dyn TakenEvents>(Arc::new(TakenRelayEvents { platform: platform.clone(), swept: Mutex::new(None) }));
}

pub fn wire(module: Module) -> Module {
    let module = module.provide(provide).every_role("platform.relay-link", EVERY_MS, |platform| async move {
        link_of(&platform)?.quietly().await;
        Ok(())
    });
    #[cfg(feature = "harness")]
    let module = module
        .at_start("relay sign-in", |platform| async move {
            let link = link_of(&platform)?;
            if let Source::Harness(bridge) = &link.source {
                link.options().await?;
                link.share_link().await?;
                let fixed: Fixed = madops_base::harness::bridged(bridge.as_ref(), "fakes/relayLink/connector", &serde_json::json!({})).await?;
                let connector = relay_connector(ConnectorOptions {
                    url: fixed.url,
                    key: fixed.key,
                    fetch: relay_fetch(&platform.seams)?,
                    now: Some(platform.clock.clone()),
                    on_cost: None,
                });
                platform.seams.put::<dyn RelaySignInPort>(relay_sign_in(&connector));
            }
            Ok(())
        })
        .harness("settle", |platform, _input| async move {
            let link = link_of(&platform)?;
            link.refresh_link().await?;
            link.share_link().await?;
            Ok(serde_json::json!({}))
        });
    module
}
