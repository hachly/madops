// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod google;
mod graph;
mod http;
mod imap;
mod jobs;
mod mime;
mod provider;
mod push;
mod service;

use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::Method;
use madops_base::error::Error;
use madops_base::front::{
    Answer, Incoming, Reply,
    log::report_error,
    routes::{HostTest, routes},
    start::url_host,
};
use madops_base::seams::declared::brands::brands;
use madops_base::seams::mail_sync::{find_mail_sync, put_mail_sync};
use madops_base::seams::networks::{SignIn, SignInOptions, create_sign_in};
use madops_base::{Module, Platform};

use provider::{CALLBACK_PATH, PUSH_PATH};
use service::Service;

fn request(input: Incoming) -> Result<Request, Error> {
    let mut req = Request::builder().method(input.method).uri(input.url.as_str()).body(Body::from(input.body.unwrap_or_default())).map_err(|e| Error::other(e.to_string()))?;
    *req.headers_mut() = input.headers;
    Ok(req)
}

fn signer(platform: &Platform) -> Result<Arc<dyn SignIn>, Error> {
    create_sign_in(
        &platform.seams,
        SignInOptions {
            key: platform.key("mailbox-sign-in")?.to_vec(),
            hook_base: platform.settings()?.hook_base.clone(),
            clock: platform.clock.clone(),
            purpose: Some("mailbox".into()),
            path: Some(CALLBACK_PATH.into()),
            result_key: None,
            confirmation: brands(&platform.seams).map(|b| b.sign_in_confirmation()),
        },
    )
}

fn failed(error: Error) -> Answer {
    report_error("mail-sync", &error.to_string());
    Reply::default().empty(500)
}

fn mail_routes(platform: &Platform) -> axum::Router {
    let hook = platform.settings().ok().and_then(|settings| url_host(&settings.hook_base));
    let host: HostTest = Arc::new(move |given| hook.as_deref() == Some(given));
    let for_callback = platform.clone();
    let service = find_mail_sync(&platform.seams);
    routes(platform)
        .on(Method::GET, &format!("{CALLBACK_PATH}/:network"), Some(host.clone()), move |incoming| {
            let signer = signer(&for_callback);
            async move {
                match signer.and_then(|s| Ok((s, request(incoming)?))) {
                    Ok((signer, request)) => signer.callback(request).await,
                    Err(e) => failed(e),
                }
            }
        })
        .on(Method::POST, &format!("{PUSH_PATH}/*"), Some(host), move |incoming| {
            let service = service.clone();
            async move {
                match (service, request(incoming)) {
                    (Some(service), Ok(request)) => service.receive(request).await,
                    (_, Err(e)) => failed(e),
                    _ => Reply::default().empty(500),
                }
            }
        })
        .done()
}

pub fn module() -> Module {
    Module::new("mail-sync")
        .provide(|platform| match Service::new(platform) {
            Ok(service) => put_mail_sync(&platform.seams, Arc::new(service)),
            Err(e) => report_error("mail-sync", &e.to_string()),
        })
        .routes(mail_routes)
        .at_stop("mail-sync", |platform| async move {
            if let Some(service) = find_mail_sync(&platform.seams) {
                service.stop().await?;
            }
            Ok(())
        })
}
