// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::Platform;
use madops_base::js::encode_uri_component as q;
use madops_base::seams::mail_sync::{AuthorizeInput, MailFile, OauthMailbox, SyncedMail};
use madops_base::shared::js::{is_space, trim};
use serde_json::Value;

use crate::google::{Google, Keys};
use crate::graph::Graph;
use crate::http::{Client, Failure, Kind, Result, failure, form, nonempty, numeric};

pub const DAY: i64 = 86_400_000;
pub const HOUR: i64 = 3_600_000;
pub const PUSH_PATH: &str = "/mail-sync/push";
pub const CALLBACK_PATH: &str = "/mailboxes/callback";
const GMAIL_SCOPES: &str = "https://www.googleapis.com/auth/gmail.readonly https://www.googleapis.com/auth/gmail.send";
const OUTLOOK_SCOPES: &str = "offline_access openid email User.Read Mail.ReadWrite Mail.Send";

pub struct Grant {
    pub access: String,
    pub expires: i64,
    pub refresh: Option<String>,
    pub scopes: Vec<String>,
    pub id_token: Option<String>,
}

pub struct Watch {
    pub id: Option<String>,
    pub until: i64,
    pub client_state: Option<String>,
}

pub struct Pulled {
    pub mail: Vec<SyncedMail>,
    pub cursor: String,
    pub more: bool,
    pub backlog: i64,
}

pub struct Apps {
    gmail: Option<Provider>,
    outlook: Option<Provider>,
    pub shared_google: bool,
    pub reconcile_every_ms: i64,
}

impl Apps {
    pub fn from_env(platform: &Platform, hook_base: &str) -> Self {
        let set = |name: &str| platform.env(name).map(trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let base = hook_base.trim_end_matches('/');
        let push = format!("{base}{PUSH_PATH}");
        let gmail = (|| {
            Some(Provider {
                client_id: set("MADOS_GMAIL_CLIENT_ID")?,
                client_secret: set("MADOS_GMAIL_CLIENT_SECRET")?,
                redirect: Some(set("MADOS_GMAIL_REDIRECT_URI").unwrap_or_else(|| format!("{base}{CALLBACK_PATH}/gmail"))),
                app: App::Google(Google {
                    http: Client::Live,
                    topic: set("MADOS_GMAIL_PUBSUB_TOPIC")?,
                    service_account: set("MADOS_GMAIL_PUSH_SERVICE_ACCOUNT")?,
                    app_name: set("MADOS_GOOGLE_APP_NAME"),
                    audience: format!("{push}/gmail"),
                    identity_keys: Keys::default(),
                    push_keys: Keys::default(),
                }),
            })
        })();
        let shared_google =
            gmail.as_ref().is_some_and(|g| set("MADOS_GOOGLE_CALENDAR_CLIENT_ID").as_ref() == Some(&g.client_id) && set("MADOS_GOOGLE_CALENDAR_CLIENT_SECRET").is_some());
        let outlook = (|| {
            Some(Provider {
                client_id: set("MADOS_OUTLOOK_CLIENT_ID")?,
                client_secret: set("MADOS_OUTLOOK_CLIENT_SECRET")?,
                redirect: Some(set("MADOS_OUTLOOK_REDIRECT_URI").unwrap_or_else(|| format!("{base}{CALLBACK_PATH}/outlook"))),
                app: App::Microsoft(Graph {
                    http: Client::Live,
                    tenant: set("MADOS_OUTLOOK_TENANT").unwrap_or_else(|| "common".into()),
                    notification: format!("{push}/graph"),
                    lifecycle: Some(format!("{push}/graph/lifecycle")),
                }),
            })
        })();
        Self { gmail, outlook, shared_google, reconcile_every_ms: 5 * 60_000 }
    }

    #[cfg(feature = "harness")]
    pub fn bridged(providers: madops_base::seams::mail_sync::bridged::Providers) -> Self {
        let google = providers.google;
        let microsoft = providers.microsoft;
        Self {
            gmail: Some(Provider {
                client_id: google.client_id,
                client_secret: google.client_secret,
                redirect: google.redirect_uri,
                app: App::Google(Google {
                    http: Client::Bridged(providers.fetch.clone()),
                    topic: google.topic,
                    service_account: google.push.service_account,
                    app_name: google.app_name,
                    audience: google.push.audience,
                    identity_keys: Keys::default(),
                    push_keys: Keys::default(),
                }),
            }),
            outlook: Some(Provider {
                client_id: microsoft.client_id,
                client_secret: microsoft.client_secret,
                redirect: microsoft.redirect_uri,
                app: App::Microsoft(Graph {
                    http: Client::Bridged(providers.fetch),
                    tenant: microsoft.tenant.unwrap_or_else(|| "common".into()),
                    notification: microsoft.notification_url,
                    lifecycle: microsoft.lifecycle_url,
                }),
            }),
            shared_google: false,
            reconcile_every_ms: providers.reconcile_every_ms,
        }
    }

    pub fn named(&self, name: &str) -> Option<&Provider> {
        match name {
            "gmail" => self.gmail.as_ref(),
            "outlook" => self.outlook.as_ref(),
            _ => None,
        }
    }

    pub fn oauth(&self, provider: OauthMailbox) -> Option<&Provider> {
        match provider {
            OauthMailbox::Gmail => self.gmail.as_ref(),
            OauthMailbox::Outlook => self.outlook.as_ref(),
        }
    }

    pub fn google(&self) -> Option<&Google> {
        match &self.gmail.as_ref()?.app {
            App::Google(g) => Some(g),
            _ => None,
        }
    }
}

pub enum App {
    Google(Google),
    Microsoft(Graph),
}

pub struct Provider {
    pub client_id: String,
    client_secret: String,
    redirect: Option<String>,
    pub app: App,
}

impl Provider {
    pub fn label(&self) -> &'static str {
        match self.app {
            App::Google(_) => "Google",
            App::Microsoft(_) => "Microsoft",
        }
    }

    pub fn authorize_url(&self, input: &AuthorizeInput) -> String {
        let mut pairs = vec![("client_id", self.client_id.as_str()), ("redirect_uri", &input.redirect_uri), ("response_type", "code")];
        let url = match &self.app {
            App::Google(_) => {
                pairs.extend([("scope", GMAIL_SCOPES), ("access_type", "offline"), ("prompt", "consent")]);
                "https://accounts.google.com/o/oauth2/v2/auth".to_owned()
            }
            App::Microsoft(graph) => {
                pairs.extend([("response_mode", "query"), ("scope", OUTLOOK_SCOPES), ("prompt", "select_account")]);
                format!("https://login.microsoftonline.com/{}/oauth2/v2.0/authorize", q(&graph.tenant))
            }
        };
        pairs.push(("state", &input.state));
        format!("{url}?{}", form(&pairs))
    }

    pub fn allows(&self, scopes: &[String]) -> (bool, bool) {
        let mut read = false;
        let mut send = false;
        for scope in scopes {
            match self.app {
                App::Google(_) => match scope.as_str() {
                    "https://mail.google.com/" | "https://www.googleapis.com/auth/gmail.modify" => return (true, true),
                    "https://www.googleapis.com/auth/gmail.readonly" => read = true,
                    "https://www.googleapis.com/auth/gmail.compose" | "https://www.googleapis.com/auth/gmail.send" => send = true,
                    _ => {}
                },
                App::Microsoft(_) => {
                    let plain = scope.to_ascii_lowercase();
                    let plain = plain.strip_prefix("https://graph.microsoft.com/").unwrap_or(&plain);
                    read |= matches!(plain, "mail.readwrite" | "mail.read");
                    send |= plain == "mail.send";
                }
            }
        }
        (read, send)
    }

    pub async fn grant(&self, value: &str, refresh: bool, now: i64) -> Result<Grant> {
        let mut fields = vec![("client_id", self.client_id.as_str()), ("client_secret", self.client_secret.as_str())];
        let (http, url) = match &self.app {
            App::Google(google) => (&google.http, "https://oauth2.googleapis.com/token".to_owned()),
            App::Microsoft(graph) => {
                fields.push(("scope", OUTLOOK_SCOPES));
                (&graph.http, format!("https://login.microsoftonline.com/{}/oauth2/v2.0/token", q(&graph.tenant)))
            }
        };
        if refresh {
            fields.extend([("grant_type", "refresh_token"), ("refresh_token", value)]);
        } else {
            fields.extend([("grant_type", "authorization_code"), ("code", value)]);
            if let Some(redirect) = self.redirect.as_deref().filter(|s| !s.is_empty()) {
                fields.push(("redirect_uri", redirect));
            }
        }
        let answer = http.form(&fields).send(&url).await?;
        let status = answer.status;
        let label = self.label();
        let text = answer.text();
        let body = serde_json::from_str::<Value>(&text);
        if !refresh && status == 400 {
            return Err(Failure::refused(format!("{label} refused the sign-in: the code is not valid or has expired. Sign in again.")).status(400));
        }
        if refresh && status == 400 && text.contains("invalid_grant") {
            return Err(Failure::new(Kind::Revoked, format!("{label} withdrew the grant: the person must sign in again.")).status(400));
        }
        if !(200..300).contains(&status) {
            let what = if refresh { format!("refreshing the {label} access token") } else { format!("exchanging the {label} sign-in code") };
            if refresh && matches!(status, 400 | 401) && body.is_ok_and(|v| v["error"] == "invalid_client") {
                return Err(Failure::ours(format!("{what}: {status} this server's app was refused (invalid_client); fix its client id and secret")).status(status));
            }
            return Err(failure(&answer, now, &what));
        }
        let body = body.map_err(madops_base::error::Error::from)?;
        let access = nonempty(&body["access_token"]).ok_or_else(|| Failure::refused(format!("{label} answered no access token")))?;
        let seconds = numeric(&body["expires_in"]);
        Ok(Grant {
            access: access.into(),
            expires: if seconds.is_nan() || seconds == 0. { HOUR } else { (seconds * 1000.) as i64 },
            refresh: body["refresh_token"].as_str().map(str::to_owned),
            scopes: body["scope"].as_str().unwrap_or_default().split(is_space).filter(|s| !s.is_empty()).map(str::to_owned).collect(),
            id_token: body["id_token"].as_str().map(str::to_owned),
        })
    }

    pub async fn identify(&self, grant: &Grant, now: i64) -> Result<(String, String)> {
        match &self.app {
            App::Google(g) => g.identify(grant, &self.client_id, now).await,
            App::Microsoft(g) => g.identify(&grant.access, now).await,
        }
    }

    pub async fn watch(&self, access: &str, id: Option<&str>, now: i64) -> Result<Watch> {
        match &self.app {
            App::Google(g) => g.watch(access, now).await,
            App::Microsoft(g) => g.watch(access, id, now).await,
        }
    }

    pub async fn unwatch(&self, access: &str, id: Option<&str>, now: i64) -> Result<()> {
        match &self.app {
            App::Google(g) => g.unwatch(access, now).await,
            App::Microsoft(g) => g.unwatch(access, id, now).await,
        }
    }

    pub async fn revoke(&self, refresh: &str) -> Result<()> {
        if let App::Google(google) = &self.app {
            google.http.form(&[("token", refresh)]).send("https://oauth2.googleapis.com/revoke").await?;
        }
        Ok(())
    }

    pub async fn pull(&self, access: &str, cursor: Option<&str>, now: i64, from: i64) -> Result<Pulled> {
        match &self.app {
            App::Google(g) => g.pull(access, cursor, now, from).await,
            App::Microsoft(g) => g.pull(access, cursor, now, from).await,
        }
    }

    pub async fn files(&self, access: &str, at: &str, now: i64) -> Result<Vec<MailFile>> {
        match &self.app {
            App::Google(g) => g.files(access, at, now).await,
            App::Microsoft(g) => g.files(access, at, now).await,
        }
    }

    pub async fn probe(&self, access: &str, cursor: Option<&str>, now: i64) -> Result<bool> {
        match &self.app {
            App::Google(g) => g.probe(access, cursor, now).await,
            App::Microsoft(g) => g.probe(access, cursor, now).await,
        }
    }
}
