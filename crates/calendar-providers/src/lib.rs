// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use madops_base::error::Error;
use madops_base::identity::crypto::hmac_sha256;
use madops_base::identity::jwt::{JwkSet, b64url};
use madops_base::seams::calendar_providers::{NoticeHub, OWN_OUTSIDE_ORDER, OutsideError, register_outside_provider};
use madops_base::seams::networks::{SignIn, SignInOptions, create_sign_in};
use madops_base::shared::js::trim;
use madops_base::{Module, Platform};
use serde::Deserialize;

mod google;
#[cfg(feature = "harness")]
mod harness;
mod http;
mod ical;
mod icloud;
mod microsoft;
mod routes;
mod service;
mod watches;
mod zoom;

type Result<T> = std::result::Result<T, OutsideError>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct App {
    client_id: String,
    client_secret: String,
    tenant: Option<String>,
    webhook_secret: Option<String>,
}

#[derive(Deserialize)]
struct Apps {
    google: Option<App>,
    microsoft: Option<App>,
    zoom: Option<App>,
    icloud: bool,
    #[serde(skip)]
    workspace: bool,
}

impl Apps {
    fn from_env(platform: &Platform) -> Self {
        let set = |key: &str| platform.env(key).map(trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let app = |id, secret| Some(App { client_id: set(id)?, client_secret: set(secret)?, tenant: None, webhook_secret: None });
        let google = app("MADOS_GOOGLE_CALENDAR_CLIENT_ID", "MADOS_GOOGLE_CALENDAR_CLIENT_SECRET");
        let workspace = google.as_ref().is_some_and(|g| set("MADOS_GMAIL_CLIENT_ID").as_ref() == Some(&g.client_id))
            && ["MADOS_GMAIL_CLIENT_SECRET", "MADOS_GMAIL_PUBSUB_TOPIC", "MADOS_GMAIL_PUSH_SERVICE_ACCOUNT"].iter().all(|k| set(k).is_some());
        let microsoft = app("MADOS_MICROSOFT_CALENDAR_CLIENT_ID", "MADOS_MICROSOFT_CALENDAR_CLIENT_SECRET")
            .map(|app| App { tenant: set("MADOS_MICROSOFT_CALENDAR_TENANT"), ..app });
        let zoom = app("MADOS_ZOOM_CLIENT_ID", "MADOS_ZOOM_CLIENT_SECRET").map(|app| App { webhook_secret: set("MADOS_ZOOM_WEBHOOK_SECRET"), ..app });
        Self { google, microsoft, zoom, workspace, icloud: set("MADOS_ICLOUD_CALENDAR").is_none_or(|v| !v.eq_ignore_ascii_case("off")) }
    }

    fn enabled(&self, name: &str) -> bool {
        match name {
            "google" | "google-meet" => self.google.is_some(),
            "outlook" | "teams" => self.microsoft.is_some(),
            "zoom" => self.zoom.is_some(),
            "icloud" => self.icloud,
            _ => false,
        }
    }
}

#[derive(Clone)]
struct Access {
    header: String,
    until: i64,
    rotated: Option<String>,
}

struct Granted {
    sealed: String,
    provider_user_id: String,
    access: Access,
    meet: bool,
}

struct Watch {
    id: String,
    resource_id: Option<String>,
    expires_at: i64,
}

struct Service {
    p: Platform,
    apps: OnceLock<Apps>,
    names: Vec<&'static str>,
    sign_in: OnceLock<Arc<dyn SignIn>>,
    hubs: HashMap<&'static str, Arc<NoticeHub>>,
    waiting: Mutex<HashMap<String, watches::Pending>>,
    keys: Mutex<HashMap<&'static str, (i64, Arc<JwkSet>)>>,
    homes: Mutex<HashMap<String, String>>,
    tokens: Mutex<service::Tokens>,
    worker_started: AtomicBool,
    notice_delay: u64,
    poll_every: i64,
    #[cfg(feature = "harness")]
    ticking: tokio::sync::Mutex<()>,
}

#[derive(Clone)]
struct Driver {
    service: Arc<Service>,
    name: &'static str,
}

impl std::ops::Deref for Driver {
    type Target = Service;
    fn deref(&self) -> &Service {
        &self.service
    }
}

impl Service {
    fn driver(self: &Arc<Self>, name: &str) -> Option<Driver> {
        self.names.iter().find(|&&n| n == name).map(|name| Driver { name, service: self.clone() })
    }

    fn sign_in(&self) -> Result<&dyn SignIn> {
        if let Some(sign) = self.sign_in.get() {
            return Ok(sign.as_ref());
        }
        let sign = create_sign_in(
            &self.p.seams,
            SignInOptions {
                key: self.p.key("calendar-sign-in")?.to_vec(),
                hook_base: self.p.settings()?.hook_base.clone(),
                clock: self.p.clock.clone(),
                purpose: Some("calendar".into()),
                path: Some("/calendars/callback".into()),
                result_key: None,
                confirmation: None,
            },
        )?;
        Ok(self.sign_in.get_or_init(|| sign).as_ref())
    }

    fn hook(&self, path: &str) -> Result<String> {
        Ok(format!("{}{path}", self.p.settings()?.hook_base.trim_end_matches('/')))
    }

    fn mac(&self, purpose: &str, text: &str) -> Result<String> {
        Ok(b64url(&hmac_sha256(&self.p.key("calendar-providers")?, format!("{purpose}:{text}").as_bytes())))
    }
}

impl Driver {
    fn app(&self) -> &App {
        let apps = self.apps.get().expect("calendar apps");
        match self.name {
            "google" | "google-meet" => apps.google.as_ref(),
            "outlook" | "teams" => apps.microsoft.as_ref(),
            "zoom" => apps.zoom.as_ref(),
            _ => None,
        }
        .expect("registered calendar app")
    }

    fn watches(&self) -> bool {
        matches!(self.name, "google" | "outlook")
    }
    fn reads(&self) -> bool {
        self.watches() || self.name == "icloud"
    }
}

fn provide(platform: &Platform) {
    #[cfg(feature = "harness")]
    let bridged = madops_base::harness::bridge(&platform.seams).is_some();
    #[cfg(not(feature = "harness"))]
    let bridged = false;
    let apps = Apps::from_env(platform);
    let names: Vec<_> = OWN_OUTSIDE_ORDER.into_iter().filter(|name| bridged || apps.enabled(name)).collect();
    let service = Arc::new(Service {
        p: platform.clone(),
        apps: if bridged { OnceLock::new() } else { OnceLock::from(apps) },
        sign_in: OnceLock::new(),
        hubs: names.iter().map(|&name| (name, NoticeHub::new())).collect(),
        names,
        waiting: Mutex::default(),
        keys: Mutex::default(),
        homes: Mutex::default(),
        tokens: Mutex::default(),
        worker_started: AtomicBool::default(),
        notice_delay: if bridged { 50 } else { 300 },
        poll_every: if bridged { 300 } else { 300_000 },
        #[cfg(feature = "harness")]
        ticking: tokio::sync::Mutex::default(),
    });
    for &name in &service.names {
        register_outside_provider(&platform.seams, name, Arc::new(Driver { service: service.clone(), name }));
    }
    platform.seams.put(service);
}

fn failed(error: OutsideError) -> Error {
    match error {
        OutsideError::Other(err) => err,
        other => Error::other(other.to_string()),
    }
}

pub fn module() -> Module {
    let module = Module::new("calendar-providers").provide(provide).routes(routes::register).worker("calendars.providers", 30_000, |p| async move {
        let service = p.seams.get::<Service>()?;
        if !service.worker_started.swap(true, Ordering::Relaxed) {
            return Ok(());
        }
        service.tick().await.map_err(failed)
    });
    #[cfg(feature = "harness")]
    let module = harness::install(module);
    module
}
