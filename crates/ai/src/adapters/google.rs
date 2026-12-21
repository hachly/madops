// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::path::PathBuf;
use std::sync::Arc;

use madops_base::front::{
    http_client::{FetchOptions, fetch},
    signing::rsa_sha256_base64url,
};
use madops_base::identity::jwt::b64url;
use madops_base::json::stringify;
use madops_base::kit::journal::{TokenSource, metadata_token};
use madops_base::url::form_urlencoded;
use madops_base::{Platform, clock::SharedClock, error::Error};
use serde_json::{Value, json};
use tokio::sync::Mutex;

const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";

fn grant(key: &Value, now: i64) -> Result<String, Error> {
    let read = |name: &str| {
        key[name]
            .as_str()
            .ok_or_else(|| Error::other(format!("Google credentials are missing {name}.")))
    };
    let mut form = form_urlencoded::Serializer::new(String::new());
    match key["type"].as_str() {
        Some("authorized_user") => {
            form.append_pair("grant_type", "refresh_token");
            for field in ["client_id", "client_secret", "refresh_token"] {
                form.append_pair(field, read(field)?);
            }
        }
        Some("service_account") => {
            let claims = json!({"iss":read("client_email")?,"scope":"https://www.googleapis.com/auth/cloud-platform","aud":TOKEN_URL,"iat":now,"exp":now+3600});
            let input = format!("{}.{}", b64url(br#"{"alg":"RS256","typ":"JWT"}"#), b64url(stringify(&claims).as_bytes()));
            let sig = rsa_sha256_base64url(read("private_key")?, input.as_bytes())?;
            form.append_pair("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer")
                .append_pair("assertion", &format!("{input}.{sig}"));
        }
        _ => return Err(Error::other("Unsupported Google credentials.")),
    }
    Ok(form.finish())
}

struct Credentials {
    path: PathBuf,
    clock: SharedClock,
    cached: Mutex<Option<(String, i64)>>,
}

impl Credentials {
    async fn access(&self) -> Result<String, Error> {
        let mut cached = self.cached.lock().await;
        let now = self.clock.now().div_euclid(1000);
        if let Some((token, _)) = cached.as_ref().filter(|(_, t)| *t > now + 300) {
            return Ok(token.clone());
        }
        let path = self.path.clone();
        let form = tokio::task::spawn_blocking(move || {
            let data = std::fs::read(path).map_err(|e| Error::other(e.to_string()))?;
            let key: Value = serde_json::from_slice(&data).map_err(|e| Error::other(e.to_string()))?;
            grant(&key, now)
        })
        .await
        .map_err(|e| Error::other(e.to_string()))??;
        let response = fetch(
            TOKEN_URL,
            FetchOptions {
                method: Some("POST".into()),
                headers: vec![("content-type".into(), "application/x-www-form-urlencoded".into())],
                body: Some(form.into_bytes()),
                ..Default::default()
            },
        )
        .await
        .map_err(|e| Error::other(e.to_string()))?;
        let value: Value = serde_json::from_slice(&response.body).unwrap_or_default();
        let token = value["access_token"]
            .as_str()
            .ok_or_else(|| Error::other(value["error_description"].as_str().unwrap_or("Google returned no access token.")))?
            .to_owned();
        *cached = Some((token.clone(), now.saturating_add(value["expires_in"].as_i64().unwrap_or_default())));
        Ok(token)
    }
}

pub(super) fn credentials(platform: &Platform) -> TokenSource {
    let path = platform
        .env("GOOGLE_APPLICATION_CREDENTIALS")
        .or_else(|| platform.env("google_application_credentials"))
        .map(PathBuf::from)
        .or_else(|| {
            platform
                .env("HOME")
                .map(|home| PathBuf::from(home).join(".config/gcloud/application_default_credentials.json"))
                .filter(|file| file.is_file())
        });
    let Some(path) = path else { return metadata_token() };
    let cred = Arc::new(Credentials {
        path,
        clock: platform.clock.clone(),
        cached: Mutex::new(None),
    });
    Arc::new(move || {
        let cred = cred.clone();
        Box::pin(async move { cred.access().await })
    })
}
