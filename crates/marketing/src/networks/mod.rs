// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod comments;
pub mod facebook;
pub mod google;
pub mod google_ad_leads;
pub mod google_ads;
pub mod google_business;
pub mod google_profile;
pub mod google_reviews;
pub mod grants;
pub mod http;
pub mod instagram;
pub mod linkedin;
pub mod live;
pub mod media;
pub mod meta_ads;
pub mod pinterest;
pub mod provider;
pub mod relay;
pub mod stages;
pub mod threads;
pub mod tiktok;
pub mod variants;
pub mod x;
pub mod youtube;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::error::Error;
use madops_base::seams::code_runtime::{Network, internet_network};
use madops_base::seams::declared::platform::{RelayProvider, relay_link};
use madops_base::seams::engine::{LookupOptions, LookupResult, SendOptions, SendProvider, SendRequest, SendResult};
use madops_base::seams::networks::{CallError, SignIn, SignInOptions, create_sign_in};
use madops_base::seams::relay::{RelayConnector, handle_of, relay_connector_of, relay_sign_in};
use serde_json::{Map, Value, json};

use crate::providers::{Net, NetList, Provider, SocialAvailability};
use grants::{Keeper, KeeperOptions, OnError, create_keeper};
use instagram::InstagramOptions;
use linkedin::LinkedInOptions;
use live::{AdDeps, AdapterDeps, AppCredentials, LiveNetwork, Now};
use provider::{SOCIAL_SEND_TIMEOUT_MS, SocialProvider, SocialProviderOptions, account_reference, reference_holders, social_provider};
use relay::{Holders, HandleOf, RelaySignInMethods, RelaySocialSend, RelaySocialSignIn, SOCIAL_SEND_SEAM, relay_social_network, relay_social_send, social_either, social_seam};
use tiktok::TikTokOptions;
use google_ads::GoogleAdsApp;
use meta_ads::MetaAdsApp;

pub const CALLBACK_PATH: &str = "/social/callback/:network";

#[derive(Clone, Default)]
pub struct AdApps {
    pub meta: Option<MetaAdsApp>,
    pub google: Option<GoogleAdsApp>,
}

pub fn ad_apps_from_env(env: impl Fn(&str) -> Option<String>) -> AdApps {
    let value = |key: &str| env(key).map(|v| crate::objects::js_trim(&v)).filter(|v| !v.is_empty());
    let create_paused = value("MADOS_ADS_CREATE_PAUSED").map(|v| v.to_lowercase()).as_deref() != Some("off");
    let mut apps = AdApps::default();
    if let (Some(meta_id), Some(meta_secret)) = (value("MADOS_META_ADS_APP_ID"), value("MADOS_META_ADS_APP_SECRET")) {
        let shared = value("MADOS_META_APP_ID").or_else(|| value("MADOS_FACEBOOK_APP_ID"));
        apps.meta = Some(MetaAdsApp {
            shared_messaging_app: shared.as_deref() == Some(meta_id.as_str()),
            credentials: AppCredentials { client_id: meta_id, client_secret: meta_secret, comments: false },
            config_id: value("MADOS_META_ADS_CONFIG_ID"),
            create_paused,
        });
    }
    let google_id = value("MADOS_GOOGLE_ADS_CLIENT_ID");
    let google_secret = value("MADOS_GOOGLE_ADS_CLIENT_SECRET");
    let login_customer_id = value("MADOS_GOOGLE_ADS_LOGIN_CUSTOMER_ID").map(|v| v.replace('-', ""));
    let manager_id = login_customer_id.filter(|id| id.len() == 10 && id.bytes().all(|b| b.is_ascii_digit()));
    if let (Some(client_id), Some(client_secret)) = (google_id, google_secret) {
        apps.google = Some(GoogleAdsApp { credentials: AppCredentials { client_id, client_secret, comments: false }, login_customer_id: manager_id, create_paused });
    }
    apps
}

#[derive(Clone, Default)]
#[cfg_attr(feature = "harness", derive(serde::Deserialize), serde(rename_all = "camelCase"))]
pub struct SocialApps {
    pub facebook: Option<AppCredentials>,
    pub google_business: Option<AppCredentials>,
    pub instagram: Option<AppCredentials>,
    pub linkedin: Option<AppCredentials>,
    pub linkedin_pages: Option<AppCredentials>,
    pub pinterest: Option<AppCredentials>,
    pub threads: Option<AppCredentials>,
    pub tiktok: Option<AppCredentials>,
    pub x: Option<AppCredentials>,
    pub youtube: Option<AppCredentials>,
}

impl SocialApps {
    pub fn is_empty(&self) -> bool {
        [&self.facebook, &self.google_business, &self.instagram, &self.linkedin, &self.linkedin_pages, &self.pinterest, &self.threads, &self.tiktok, &self.x, &self.youtube].iter().all(|app| app.is_none())
    }
}

pub fn social_apps_from_env(env: impl Fn(&str) -> Option<String>) -> SocialApps {
    let pair = |id: &str, secret: &str, comments: Option<&str>| -> Option<AppCredentials> {
        let client_id = env(id).map(|v| crate::objects::js_trim(&v)).filter(|v| !v.is_empty())?;
        let client_secret = env(secret).map(|v| crate::objects::js_trim(&v)).filter(|v| !v.is_empty())?;
        let comments = comments.and_then(&env).is_some_and(|v| crate::objects::js_trim(&v).to_lowercase() == "on");
        Some(AppCredentials { client_id, client_secret, comments })
    };
    SocialApps {
        facebook: pair("MADOS_FACEBOOK_APP_ID", "MADOS_FACEBOOK_APP_SECRET", Some("MADOS_FACEBOOK_COMMENTS")),
        threads: pair("MADOS_THREADS_APP_ID", "MADOS_THREADS_APP_SECRET", None),
        linkedin: pair("MADOS_LINKEDIN_CLIENT_ID", "MADOS_LINKEDIN_CLIENT_SECRET", None),
        linkedin_pages: pair("MADOS_LINKEDIN_PAGES_CLIENT_ID", "MADOS_LINKEDIN_PAGES_CLIENT_SECRET", None),
        pinterest: pair("MADOS_PINTEREST_APP_ID", "MADOS_PINTEREST_APP_SECRET", None),
        google_business: pair("MADOS_GOOGLE_BUSINESS_CLIENT_ID", "MADOS_GOOGLE_BUSINESS_CLIENT_SECRET", None),
        instagram: pair("MADOS_INSTAGRAM_CLIENT_ID", "MADOS_INSTAGRAM_CLIENT_SECRET", Some("MADOS_INSTAGRAM_COMMENTS")),
        tiktok: pair("MADOS_TIKTOK_CLIENT_KEY", "MADOS_TIKTOK_CLIENT_SECRET", None),
        x: pair("MADOS_X_CLIENT_ID", "MADOS_X_CLIENT_SECRET", None),
        youtube: pair("MADOS_YOUTUBE_CLIENT_ID", "MADOS_YOUTUBE_CLIENT_SECRET", Some("MADOS_YOUTUBE_COMMENTS")),
    }
}

pub fn social_availability_from_env(env: impl Fn(&str) -> Option<String>) -> Option<Vec<String>> {
    let raw = env("MADOS_SOCIAL_NETWORKS").unwrap_or_default();
    let names: Vec<String> = raw.split(|c: char| c == ',' || c == ';' || crate::objects::js_space(c)).map(str::to_lowercase).filter(|n| !n.is_empty()).collect();
    if names.is_empty() {
        return None;
    }
    if !names.iter().all(|n| n.len() <= 63 && n.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')) {
        return Some(Vec::new());
    }
    let mut out: Vec<String> = Vec::new();
    for name in names {
        if !out.contains(&name) {
            out.push(name);
        }
    }
    Some(out)
}

#[derive(Clone)]
struct Relayed {
    nets: Vec<(String, Net)>,
    through: Arc<RelaySocialSend>,
}

impl Relayed {
    fn has(&self, name: &str) -> bool {
        self.nets.iter().any(|(n, _)| n == name)
    }
}

#[derive(Clone)]
struct Social {
    networks: Vec<Net>,
    linked: Vec<Net>,
    known: Vec<Value>,
    review_sites: Vec<Net>,
    own: SocialProvider,
    relayed: Option<Relayed>,
}

impl Social {
    fn port_of(&self, name: &str) -> Option<Net> {
        self.networks.iter().chain(self.linked.iter()).find(|n| n.name() == name).cloned()
    }
}

fn shape_of(network: &Arc<dyn LiveNetwork>) -> Net {
    let port: Arc<dyn Provider> = network.clone();
    Net::new(network.facts(), port)
}

#[derive(Clone)]
struct Parts {
    network: Arc<dyn Network>,
    keeper: Keeper,
    sign_in: Arc<dyn SignIn>,
}

#[cfg_attr(feature = "harness", derive(serde::Deserialize), serde(rename_all = "camelCase"))]
pub(crate) struct SocialSettings {
    pub apps: SocialApps,
    pub hook_base: String,
    pub verified_media: Vec<String>,
}

pub struct Live {
    platform: Platform,
    ad_apps: AdApps,
    social_settings: std::sync::OnceLock<SocialSettings>,
    social_on: Option<Vec<String>>,
    parts: Mutex<Option<Parts>>,
    ads: Mutex<Option<Vec<Net>>>,
    social: Mutex<Option<Social>>,
    #[cfg(feature = "harness")]
    at_relay: std::sync::OnceLock<Vec<Net>>,
}

fn reported(source: &'static str) -> OnError {
    Arc::new(move |error: &CallError| madops_base::front::log::report_error(source, &error.to_string()))
}

impl Live {
    pub fn new(platform: Platform) -> Arc<Self> {
        let env = platform.env.clone();
        let ad_apps = ad_apps_from_env(|name| env.get(name).cloned());
        let social_on = social_availability_from_env(|name| env.get(name).cloned());
        Arc::new(Self {
            platform,
            ad_apps,
            social_settings: Default::default(),
            social_on,
            parts: Mutex::new(None),
            ads: Mutex::new(None),
            social: Mutex::new(None),
            #[cfg(feature = "harness")]
            at_relay: Default::default(),
        })
    }

    fn social_settings(&self) -> Result<&SocialSettings, Error> {
        let settings = self.platform.settings()?;
        Ok(self.social_settings.get_or_init(|| SocialSettings {
            apps: social_apps_from_env(|name| self.platform.env.get(name).cloned()),
            hook_base: settings.hook_base.clone(),
            verified_media: vec![settings.file_origin.clone()],
        }))
    }

    #[cfg(feature = "harness")]
    pub(crate) fn configure(&self, settings: SocialSettings) -> Result<(), Error> {
        self.social_settings.set(settings).map_err(|_| Error::other("The social networks are already configured."))
    }

    #[cfg(feature = "harness")]
    pub(crate) fn through_relay(&self, at_relay: Vec<Net>) -> Result<(), Error> {
        self.at_relay.set(at_relay).map_err(|_| Error::other("The relay's social networks are already configured."))
    }

    #[cfg(feature = "harness")]
    pub(crate) fn known(&self) -> Result<Vec<Value>, Error> {
        Ok(self.social()?.known)
    }

    pub fn has_social_apps(&self) -> bool {
        self.social_settings().is_ok_and(|settings| !settings.apps.is_empty())
    }

    fn now(&self) -> Now {
        let platform = self.platform.clone();
        Arc::new(move || platform.now())
    }

    fn parts(&self) -> Result<Parts, Error> {
        let mut held = self.parts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(parts) = held.as_ref() {
            return Ok(parts.clone());
        }
        let seams = &self.platform.seams;
        let settings = self.social_settings()?;
        let confirmation = madops_base::seams::declared::brands::brands(seams).map(|brands| brands.sign_in_confirmation());
        #[cfg(feature = "harness")]
        let confirmation = madops_base::harness::bridge(seams).map(crate::harness::confirmation).or(confirmation);
        let sign_in = create_sign_in(
            seams,
            SignInOptions {
                key: self.platform.key("social-sign-in")?.to_vec(),
                hook_base: settings.hook_base.clone(),
                clock: self.platform.clock.clone(),
                purpose: None,
                path: None,
                result_key: None,
                confirmation,
            },
        )?;
        let keeper = create_keeper(KeeperOptions { database: self.platform.database.clone(), now: self.now(), on_error: Some(reported("marketing.social")) });
        let parts = Parts { network: internet_network(seams)?, keeper, sign_in };
        *held = Some(parts.clone());
        Ok(parts)
    }

    fn ad_nets(&self) -> Result<Vec<Net>, Error> {
        let mut held = self.ads.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(nets) = held.as_ref() {
            return Ok(nets.clone());
        }
        let mut nets = Vec::new();
        if let Some(meta) = &self.ad_apps.meta {
            let parts = self.parts()?;
            let deps = AdDeps { network: parts.network, keeper: parts.keeper, sign_in: parts.sign_in, now: self.now() };
            nets.push(meta_ads::meta_ads(meta.clone(), deps, None, Some(reported("marketing.social"))));
        }
        if let Some(google) = &self.ad_apps.google {
            nets.push(self.google_ads(google.clone())?);
        }
        *held = Some(nets.clone());
        Ok(nets)
    }

    pub fn ads(self: &Arc<Self>) -> Arc<dyn NetList> {
        Arc::new(LiveAds(self.clone()))
    }

    pub(crate) fn google_ads(&self, app: GoogleAdsApp) -> Result<Net, Error> {
        let parts = self.parts()?;
        let deps = AdDeps { network: parts.network, keeper: parts.keeper, sign_in: parts.sign_in, now: self.now() };
        google_ads::google_ads(app, deps, None)
    }

    pub fn meta_ads_over(&self, app: MetaAdsApp, network: Arc<dyn Network>) -> Result<Net, Error> {
        let parts = self.parts()?;
        let deps = AdDeps { network, keeper: parts.keeper, sign_in: parts.sign_in, now: self.now() };
        Ok(meta_ads::meta_ads(app, deps, None, Some(reported("marketing.social"))))
    }

    pub fn social_list(self: &Arc<Self>) -> Arc<dyn NetList> {
        Arc::new(LiveSocialNets(self.clone()))
    }

    pub fn review_sites(self: &Arc<Self>) -> Arc<dyn NetList> {
        Arc::new(LiveReviewSites(self.clone()))
    }

    pub fn availability(self: &Arc<Self>) -> Option<Arc<dyn SocialAvailability>> {
        self.social_on.as_ref().map(|_| Arc::new(LiveAvailability(self.clone())) as Arc<dyn SocialAvailability>)
    }

    pub fn send_provider(self: &Arc<Self>) -> Arc<dyn SendProvider> {
        Arc::new(LiveSocialSend(self.clone()))
    }

    fn serves(&self, seam: &str) -> bool {
        relay_link(&self.platform.seams).is_some_and(|link| link.serves(RelayProvider::Networks, seam))
    }

    fn social(&self) -> Result<Social, Error> {
        let mut held = self.social.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(social) = held.as_ref() {
            return Ok(social.clone());
        }
        let parts = self.parts()?;
        let settings = self.social_settings()?;
        let database = self.platform.database.clone();
        let files = (self.platform.seams.find::<dyn madops_base::record::attachments::FilePut>(), self.platform.seams.find::<dyn madops_base::seams::declared::records::FileLinks>());
        let variants = match files {
            (Some(files), Some(links)) => Some(variants::image_variants(parts.network.clone(), database.clone(), files, links)),
            _ => None,
        };
        let deps = AdapterDeps { network: parts.network.clone(), keeper: parts.keeper.clone(), sign_in: parts.sign_in.clone(), stages: stages::stages_on(database.clone()), now: self.now(), variants };
        let none = AppCredentials::default();
        let verified = settings.verified_media.clone();
        let apps = &settings.apps;
        let page = |pages: bool| LinkedInOptions { pages, version: None };
        let env = |name: &str| self.platform.env.get(name).map(|v| crate::objects::js_trim(v)).filter(|v| !v.is_empty());
        let messaging_app = env("MADOS_META_APP_ID").or_else(|| env("MADOS_FACEBOOK_APP_ID")).filter(|_| env("MADOS_META_WEBHOOK_VERIFY_TOKEN").is_some());
        let shared_with_messaging = |app: &AppCredentials| messaging_app.as_deref() == Some(app.client_id.as_str());
        let shown = |facebook: Option<AppCredentials>| InstagramOptions { version: None, facebook_messaging: facebook.as_ref().is_some_and(shared_with_messaging), facebook };
        let known_shapes: Vec<Arc<dyn LiveNetwork>> = vec![
            facebook::facebook(none.clone(), deps.clone(), None),
            google_business::google_business(none.clone(), deps.clone()),
            instagram::instagram(none.clone(), deps.clone(), shown(None)),
            linkedin::linkedin(none.clone(), deps.clone(), page(false)),
            linkedin::linkedin(none.clone(), deps.clone(), page(true)),
            pinterest::pinterest(none.clone(), deps.clone()),
            threads::threads(none.clone(), deps.clone(), None),
            tiktok::tiktok(none.clone(), deps.clone(), TikTokOptions { verified_media: Vec::new() }),
            x::x(none.clone(), deps.clone()),
            youtube::youtube(none.clone(), deps.clone()),
        ];
        let known = known_shapes
            .iter()
            .map(|n| {
                let facts = n.facts();
                json!({ "name": facts["name"], "label": facts["label"], "kind": facts["kind"] })
            })
            .collect();
        let mut live: Vec<Arc<dyn LiveNetwork>> = Vec::new();
        if let Some(app) = &apps.facebook {
            live.push(facebook::facebook_for(app.clone(), shared_with_messaging(app), deps.clone(), None));
        }
        if let Some(app) = &apps.google_business {
            live.push(google_business::google_business(app.clone(), deps.clone()));
        }
        if let Some(app) = &apps.instagram {
            live.push(instagram::instagram(app.clone(), deps.clone(), shown(apps.facebook.clone())));
        }
        let linked: Vec<Arc<dyn LiveNetwork>> = match (&apps.instagram, &apps.facebook) {
            (None, Some(facebook)) => vec![instagram::instagram(none.clone(), deps.clone(), shown(Some(facebook.clone())))],
            _ => Vec::new(),
        };
        if let Some(app) = &apps.linkedin {
            live.push(linkedin::linkedin(app.clone(), deps.clone(), page(false)));
        }
        if let Some(app) = &apps.linkedin_pages {
            live.push(linkedin::linkedin(app.clone(), deps.clone(), page(true)));
        }
        if let Some(app) = &apps.pinterest {
            live.push(pinterest::pinterest(app.clone(), deps.clone()));
        }
        if let Some(app) = &apps.threads {
            live.push(threads::threads(app.clone(), deps.clone(), None));
        }
        if let Some(app) = &apps.tiktok {
            live.push(tiktok::tiktok(app.clone(), deps.clone(), TikTokOptions { verified_media: verified.clone() }));
        }
        if let Some(app) = &apps.x {
            live.push(x::x(app.clone(), deps.clone()));
        }
        if let Some(app) = &apps.youtube {
            live.push(youtube::youtube(app.clone(), deps.clone()));
        }
        let mut review_sites = Vec::new();
        if let Some(app) = &apps.google_business {
            let ad_deps = AdDeps { network: parts.network.clone(), keeper: parts.keeper.clone(), sign_in: parts.sign_in.clone(), now: self.now() };
            review_sites.push(google_reviews::review_site(google_reviews::google_reviews(app.clone(), ad_deps)));
        }
        let on_error = Some(reported("marketing.social"));
        let comments = comments::create_comments(database.clone(), parts.keeper.clone(), on_error.clone());
        let wrapped = |n: &Arc<dyn LiveNetwork>| Net::new(n.facts(), comments.wrap(n.clone()));
        let networks: Vec<Net> = live.iter().map(wrapped).collect();
        let linked_nets: Vec<Net> = linked.iter().map(wrapped).collect();
        let own = social_provider(SocialProviderOptions {
            system: database.clone(),
            keeper: parts.keeper.clone(),
            networks: live.iter().chain(linked.iter()).cloned().collect(),
            now: self.now(),
            on_error,
            comments: Some(comments.clone()),
        });
        let shapes = self.relayed_shapes(&deps, apps, verified);
        let relayed = relay_connector_of(&self.platform.seams).ok().filter(|_| !shapes.is_empty()).map(|connector| self.relayed(&connector, &parts, shapes));
        let social = Social { networks, linked: linked_nets, known, review_sites, own, relayed };
        *held = Some(social.clone());
        Ok(social)
    }

    fn relayed_shapes(&self, deps: &AdapterDeps, apps: &SocialApps, verified: Vec<String>) -> Vec<Net> {
        #[cfg(feature = "harness")]
        if crate::bridged(&self.platform) {
            return self.at_relay.get().cloned().unwrap_or_default();
        }
        let none = AppCredentials::default();
        let shapes: Vec<Arc<dyn LiveNetwork>> = vec![
            facebook::facebook(apps.facebook.clone().unwrap_or_else(|| none.clone()), deps.clone(), None),
            instagram::instagram(apps.instagram.clone().unwrap_or_else(|| none.clone()), deps.clone(), InstagramOptions { version: None, facebook: None, facebook_messaging: false }),
            pinterest::pinterest(apps.pinterest.clone().unwrap_or_else(|| none.clone()), deps.clone()),
            threads::threads(apps.threads.clone().unwrap_or_else(|| none.clone()), deps.clone(), None),
            tiktok::tiktok(apps.tiktok.clone().unwrap_or_else(|| none.clone()), deps.clone(), TikTokOptions { verified_media: verified }),
        ];
        shapes.iter().map(shape_of).collect()
    }

    fn relayed(&self, connector: &Arc<dyn RelayConnector>, parts: &Parts, shapes: Vec<Net>) -> Relayed {
        let asked = relay_sign_in(connector);
        let database = self.platform.database.clone();
        let holders: Holders = Arc::new(move |network: String, reference: String| {
            let database = database.clone();
            Box::pin(async move { reference_holders(&database, &network, &reference).await })
        });
        let nets = shapes
            .into_iter()
            .map(|shape| {
                let sign_in = RelaySignInMethods { sign_in: parts.sign_in.clone() };
                let relay = RelaySocialSignIn { port: asked.clone(), holders: holders.clone() };
                (shape.name(), relay_social_network(connector, shape, Some(sign_in), relay))
            })
            .collect();
        let database = self.platform.database.clone();
        let handle: HandleOf = Arc::new(move |sub_account_id: String, network: String, reference: String| {
            let database = database.clone();
            Box::pin(async move { Ok(account_reference(&database, &sub_account_id, &network, &reference).await.map_err(http::into_error)?.map(|held| held.reference)) })
        });
        Relayed { nets, through: Arc::new(relay_social_send(connector, handle)) }
    }

    fn social_get(&self, social: &Social, name: &str) -> Option<Net> {
        let through = social.relayed.as_ref().and_then(|relayed| relayed.nets.iter().find(|(n, _)| n == name)).map(|(_, net)| net.clone());
        match through {
            Some(through) => Some(social_either(social.port_of(name), through, self.serves(&social_seam(name).name))),
            None => social.port_of(name),
        }
    }

    fn social_offered(&self, social: &Social) -> Vec<Net> {
        let Some(relayed) = &social.relayed else { return social.networks.clone() };
        let mut out: Vec<Net> = social.networks.iter().filter(|n| !relayed.has(&n.name())).cloned().collect();
        for (name, _) in &relayed.nets {
            if self.serves(&social_seam(name).name) || social.networks.iter().any(|n| n.name() == *name) {
                out.extend(self.social_get(social, name));
            }
        }
        out
    }

    pub async fn callback(&self, request: madops_base::front::Incoming) -> madops_base::front::Answer {
        let mut built = axum::http::Request::builder().method(request.method.clone()).uri(request.url.as_str());
        for (name, value) in &request.headers {
            built = built.header(name, value);
        }
        let body = request.body.clone().map_or_else(axum::body::Body::empty, axum::body::Body::from);
        let mut built = built.body(body).unwrap_or_default();
        built.extensions_mut().insert(request);
        match self.parts() {
            Ok(parts) => parts.sign_in.callback(built).await,
            Err(error) => {
                madops_base::front::log::report_error("marketing.social", &error.to_string());
                axum::response::IntoResponse::into_response(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
            }
        }
    }
}

struct LiveAds(Arc<Live>);

#[async_trait]
impl NetList for LiveAds {
    async fn offered(&self) -> Result<Vec<Net>, Error> {
        self.0.ad_nets()
    }
}

struct LiveSocialNets(Arc<Live>);

#[async_trait]
impl NetList for LiveSocialNets {
    async fn offered(&self) -> Result<Vec<Net>, Error> {
        let social = self.0.social()?;
        Ok(self.0.social_offered(&social))
    }

    async fn get(&self, name: &str) -> Result<Option<Net>, Error> {
        let social = self.0.social()?;
        Ok(self.0.social_get(&social, name))
    }
}

struct LiveReviewSites(Arc<Live>);

#[async_trait]
impl NetList for LiveReviewSites {
    async fn offered(&self) -> Result<Vec<Net>, Error> {
        if self.0.social_settings()?.apps.google_business.is_none() {
            return Ok(Vec::new());
        }
        Ok(self.0.social()?.review_sites)
    }
}

struct LiveAvailability(Arc<Live>);

#[async_trait]
impl SocialAvailability for LiveAvailability {
    async fn on(&self) -> Result<Option<Vec<String>>, Error> {
        Ok(self.0.social_on.clone())
    }

    async fn known(&self) -> Result<Vec<Value>, Error> {
        Ok(self.0.social()?.known)
    }
}

struct LiveSocialSend(Arc<Live>);

#[async_trait]
impl SendProvider for LiveSocialSend {
    fn timeout_ms(&self) -> Option<i64> {
        Some(SOCIAL_SEND_TIMEOUT_MS)
    }

    async fn send(&self, request: &SendRequest, options: &SendOptions) -> Result<SendResult, Error> {
        let social = self.0.social()?;
        let Some(relayed) = &social.relayed else { return social.own.send(request, options).await };
        let network = serde_json::from_str::<Value>(&request.body).ok().and_then(|body| body.get("network").and_then(Value::as_str).map(str::to_owned));
        let kept = match (network, &request.sub_account_id, &request.account) {
            (Some(network), Some(sub_account_id), Some(account)) if relayed.has(&network) => account_reference(&self.0.platform.database, sub_account_id, &network, account).await.map_err(http::into_error)?,
            _ => None,
        };
        if handle_of(kept.as_ref().map(|held| held.reference.as_str())).is_some() { relayed.through.send(request, options).await } else { social.own.send(request, options).await }
    }

    async fn lookup(&self, reference: &str, _options: Option<&LookupOptions>) -> Result<LookupResult, Error> {
        let social = self.0.social()?;
        let found = social.own.lookup(reference, None).await?;
        match &social.relayed {
            Some(relayed) if matches!(found, LookupResult::Bool(false)) && self.0.serves(&SOCIAL_SEND_SEAM.name) => relayed.through.lookup(reference, None).await,
            _ => Ok(found),
        }
    }
}

pub(crate) fn data(body: &Map<String, Value>) -> Vec<Map<String, Value>> {
    body.get("data").and_then(Value::as_array).map(|d| d.iter().map(|x| http::obj(x).clone()).collect()).unwrap_or_default()
}
