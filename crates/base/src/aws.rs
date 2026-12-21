// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use madops_base_seams::declared::email::{AwsAnswer, AwsCall, AwsOutcome, AwsTransport};

struct HttpsTransport {
    ca: Option<Vec<u8>>,
}

pub fn https_transport(ca: Option<Vec<u8>>) -> Arc<dyn AwsTransport> {
    Arc::new(HttpsTransport { ca })
}

#[async_trait]
impl AwsTransport for HttpsTransport {
    async fn send(&self, call: AwsCall) -> AwsOutcome {
        let host = call.host.split(':').next().unwrap_or_default();
        madops_base_core::outside::before_host(host).await;
        let written = Arc::new(AtomicBool::new(false));
        match self.exchange(call, written.clone()).await {
            Some(answer) => AwsOutcome::Answered(answer),
            None if written.load(Ordering::Acquire) => AwsOutcome::Uncertain,
            None => AwsOutcome::NotWritten,
        }
    }
}

impl HttpsTransport {
    async fn exchange(&self, call: AwsCall, written: Arc<AtomicBool>) -> Option<AwsAnswer> {
        if !call.path.starts_with('/') || call.host.contains(['/', '@', '\\', '?', '#']) {
            return None;
        }
        let timeout = Duration::from_millis(call.timeout_ms);
        let mut builder = reqwest::Client::builder()
            .https_only(true)
            .http1_only()
            .no_proxy()
            .connect_timeout(timeout.min(Duration::from_secs(3)))
            .timeout(timeout)
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .pool_max_idle_per_host(0);
        if let Some(ca) = &self.ca {
            builder = builder.tls_built_in_root_certs(false);
            for certificate in reqwest::Certificate::from_pem_bundle(ca).ok()? {
                builder = builder.add_root_certificate(certificate);
            }
        }
        let client = madops_base_front::outside::after_connect(builder, move || {
            call.may_write.as_ref().is_none_or(|check| check()) && !written.swap(true, Ordering::AcqRel)
        })
        .build()
        .ok()?;
        let url = format!("https://{}{}", call.host, call.path);
        let method = reqwest::Method::from_bytes(call.method.as_bytes()).ok()?;
        let mut request = client.request(method, &url).header("connection", "close");
        for (name, value) in call.headers {
            if !name.eq_ignore_ascii_case("content-length") {
                request = request.header(name, value);
            }
        }
        let response = request.header("content-length", call.body.len()).body(call.body).send().await.ok()?;
        let status = response.status().as_u16();
        let mut headers = BTreeMap::new();
        for name in response.headers().keys() {
            let values = response
                .headers()
                .get_all(name)
                .iter()
                .map(|v| v.as_bytes().iter().copied().map(char::from).collect::<String>())
                .collect::<Vec<_>>();
            headers.insert(name.to_string(), values.join(if name == "cookie" { "; " } else { ", " }));
        }
        let bytes = response.bytes().await.ok()?.to_vec();
        let body = String::from_utf8_lossy(&bytes).into_owned();
        Some(AwsAnswer { status, headers, body, bytes })
    }
}
