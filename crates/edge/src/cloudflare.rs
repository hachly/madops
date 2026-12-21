// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::error::Error;
use madops_base::front::http_client::{FetchOptions, fetch};
use madops_base::js::{encode_uri_component, truthy};
use madops_base::json::stringify;
use madops_base::seams::edge::{Certificate, EdgeError, EdgeFailure, EdgeHostname, EdgeProvider};
use madops_base::shared::js::len16;
use serde_json::{Value, json};

pub struct CloudflareEdge {
    base: String,
    authorization: String,
    origin: Option<String>,
}

impl CloudflareEdge {
    pub fn new(zone_id: &str, api_token: &str, origin: Option<&str>) -> Self {
        Self {
            base: format!("https://api.cloudflare.com/client/v4/zones/{}/custom_hostnames", encode_uri_component(zone_id)),
            authorization: format!("Bearer {api_token}"),
            origin: origin.filter(|s| !s.is_empty()).map(str::to_owned),
        }
    }

    async fn call(&self, method: &str, url: &str, body: Option<Value>) -> Result<Value, EdgeError> {
        let options = FetchOptions {
            method: Some(method.into()),
            headers: vec![("authorization".into(), self.authorization.clone()), ("content-type".into(), "application/json".into())],
            body: body.map(|value| stringify(&value).into_bytes()),
            ..Default::default()
        };
        let response = fetch(url, options).await.map_err(|error| Error::other(error.to_string()))?;
        let mut answer: Value = serde_json::from_str(&response.text()).map_err(Error::from)?;
        if answer.is_null() {
            return Err(Error::other("Cannot read properties of null (reading 'success')").into());
        }
        if !truthy(&answer["success"]) {
            let messages = answer["errors"].as_array().into_iter().flatten().map(|e| e["message"].as_str().unwrap_or_default()).collect::<Vec<_>>().join("; ");
            let reason = if messages.is_empty() { response.status.to_string() } else { messages };
            return Err(EdgeFailure(format!("Cloudflare refused it: {reason}")).into());
        }
        Ok(answer["result"].take())
    }

    async fn find(&self, host: &str) -> Result<Option<Value>, EdgeError> {
        let url = format!("{}?hostname={}", self.base, encode_uri_component(host));
        let result = self.call("GET", &url, None).await?;
        if result.is_null() {
            return Err(Error::other("Cannot read properties of null (reading '0')").into());
        }
        Ok(result.get(0).filter(|first| truthy(first)).cloned())
    }

    fn address(&self, found: &Value) -> String {
        format!("{}/{}", self.base, encode_uri_component(found["id"].as_str().unwrap_or("undefined")))
    }

    fn created(&self, host: &str) -> Value {
        let mut body = json!({"hostname": host, "ssl": {"method": "http", "type": "dv"}});
        if len16(host) > 64 {
            body["ssl"]["cloudflare_branding"] = json!(true);
        }
        if let Some(origin) = &self.origin {
            body["custom_origin_server"] = json!(origin);
        }
        body
    }
}

fn hostname(host: &str, found: &Value) -> Result<EdgeHostname, EdgeError> {
    if found.is_null() {
        return Err(Error::other("Cannot read properties of null (reading 'ssl')").into());
    }
    let certificate = if found["ssl"]["status"] == "active" { Certificate::Issued } else { Certificate::Pending };
    Ok(EdgeHostname { host: host.into(), certificate })
}

#[async_trait]
impl EdgeProvider for CloudflareEdge {
    async fn bind(&self, host: &str) -> Result<EdgeHostname, EdgeError> {
        if let Some(existing) = self.find(host).await? {
            if let Some(origin) = &self.origin
                && existing["custom_origin_server"].as_str() != Some(origin)
            {
                self.call("PATCH", &self.address(&existing), Some(json!({"custom_origin_server": origin}))).await?;
            }
            return hostname(host, &existing);
        }
        let made = self.call("POST", &self.base, Some(self.created(host))).await.and_then(|found| hostname(host, &found));
        match made {
            Err(error) => match self.find(host).await? {
                Some(now) => hostname(host, &now),
                None => Err(error),
            },
            ok => ok,
        }
    }

    async fn unbind(&self, host: &str) -> Result<(), EdgeError> {
        let Some(existing) = self.find(host).await? else { return Ok(()) };
        if let Err(error) = self.call("DELETE", &self.address(&existing), None).await
            && self.find(host).await?.is_some()
        {
            return Err(error);
        }
        Ok(())
    }

    async fn suspend(&self, host: &str, suspended: bool) -> Result<(), EdgeError> {
        if suspended {
            return self.unbind(host).await;
        }
        self.bind(host).await.map(|_| ())
    }
}
