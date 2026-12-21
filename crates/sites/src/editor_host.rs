// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use madops_base::Platform;
use madops_base::front::{Answer, Incoming};
use madops_base::identity::hosts::app_hosts_of;
use madops_base::json::stringify;
use madops_base::params;
use regex::Regex;
use serde_json::{Value, json};

use crate::browser_scripts::browser_response;
use crate::deps::Deps;
use crate::library::library;
use crate::serve::{Headers, headers_of, respond, thrown, with};

fn escape_json(value: &Value) -> String {
    stringify(value).replace('<', "\\u003c")
}

async fn page(deps: &Deps) -> Result<String, madops_base::error::Error> {
    let lib = library(&deps.renderer).await?;
    let specs: Vec<Value> = lib
        .specs
        .iter()
        .map(|spec| {
            let props: Vec<Value> = spec
                .props
                .iter()
                .map(|p| {
                    let mut prop = json!({ "name": p.name, "type": p.type_, "required": p.required });
                    if let Some(choices) = &p.choices {
                        prop["choices"] = json!(choices);
                    }
                    if let Some(fields) = &p.fields {
                        prop["fields"] = serde_json::to_value(fields).unwrap_or(Value::Null);
                    }
                    prop
                })
                .collect();
            json!({ "type": spec.type_, "title": spec.title, "children": spec.children, "props": props })
        })
        .collect();
    Ok(format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><meta name=\"robots\" content=\"noindex, nofollow\"><title>Editor</title><link rel=\"stylesheet\" href=\"/puck.css\"><style>body{{margin:0;font-family:system-ui,sans-serif}}</style></head><body><div id=\"root\"></div><script type=\"application/json\" id=\"library\">{}</script><script type=\"application/json\" id=\"editor-config\">{}</script><script type=\"module\" src=\"/editor.js\"></script></body></html>",
        escape_json(&Value::Array(specs)),
        escape_json(&json!({ "formBase": deps.form_base }))
    ))
}

const HEADERS: [(&str, &str); 5] = [
    ("cache-control", "no-store"),
    ("x-content-type-options", "nosniff"),
    ("referrer-policy", "no-referrer"),
    ("x-robots-tag", "noindex, nofollow"),
    ("content-security-policy", "default-src 'none'"),
];

fn editor_policy(api_hosts: &[String], local: bool, preview_domain: &str, form_base: &str) -> String {
    let apps: Vec<String> = api_hosts.iter().map(|h| format!("https://{h}")).collect();
    let connect = if local {
        "https: http:".to_owned()
    } else if !apps.is_empty() {
        apps.join(" ")
    } else {
        "'none'".to_owned()
    };
    let form_origin = crate::url::parse(form_base).map(|u| u.origin).unwrap_or_default();
    let frames = if local {
        "https: http:".to_owned()
    } else {
        let mut all = vec!["'self'".to_owned(), format!("https://*.{preview_domain}"), form_origin];
        all.extend(apps);
        all.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")
    };
    format!("default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src https: http: data:; font-src 'self' data:; connect-src {connect}; frame-src {frames}; base-uri 'none'; form-action 'none'")
}

const PART_PAGE: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><style id=\"css\"></style></head><body style=\"margin:0\"><div id=\"part\" style=\"display:flow-root\"></div><script src=\"/part.js\"></script></body></html>";
const PART_SCRIPT: &str = r#"(function () {
  var origin = location.protocol + '//' + location.host;
  var el = document.getElementById('part'), css = document.getElementById('css'), source = null, loaded = null, editor = null;
  function size() { var height = Math.ceil(el.getBoundingClientRect().height); if (editor && height > 0) editor.postMessage({ type: 'mados-part-size', height: height }, origin); }
  new ResizeObserver(size).observe(el);
  new MutationObserver(size).observe(el, { subtree: true, childList: true, attributes: true, characterData: true });
  el.addEventListener('load', size, true);

  addEventListener('message', function (event) {
    var d = event.data;
    if (event.origin !== origin || !event.source || !d || d.type !== 'mados-part' || typeof d.source !== 'string' || typeof d.name !== 'string') return;
    editor = event.source;
    css.textContent = typeof d.css === 'string' ? d.css : '';
    if (d.source !== source) { source = d.source; loaded = import(URL.createObjectURL(new Blob([d.source], { type: 'text/javascript' }))); }
    loaded.then(function (m) { if (!m.mount(el, d.name, d.props || {})) throw new Error('no such component'); size(); }).catch(function () { el.textContent = 'This component could not be drawn here; the preview shows it.'; size(); });
  });
})();"#;
const PART_POLICY: &str = "sandbox allow-scripts; default-src 'none'; script-src 'self' blob:; style-src 'unsafe-inline'; img-src https: http: data: blob:; media-src https: data: blob:; font-src https: data:; connect-src https: http:; frame-src https:; base-uri 'none'; form-action 'none'";

static SITE_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9]{8,40}$").unwrap_or_else(|_| unreachable!()));

pub struct EditorHost {
    pub platform: Platform,
    pub deps: Arc<Deps>,
}

impl EditorHost {
    fn key_of(&self, host: &str) -> Option<String> {
        let name = host.to_lowercase();
        let name = name.split(':').next().unwrap_or("");
        let key = name.strip_suffix(&format!(".{}", self.deps.editor_domain))?;
        SITE_KEY.is_match(key).then(|| key.to_owned())
    }

    pub fn matches(&self, host: &str) -> bool {
        self.key_of(host).is_some()
    }

    pub async fn fetch(&self, request: Incoming) -> Answer {
        let base: Headers = headers_of(&HEADERS);
        if request.method != axum::http::Method::GET && request.method != axum::http::Method::HEAD {
            return respond(405, &base, Some(b"Method not allowed.".to_vec()));
        }
        let host = madops_base::identity::request::js_host(&request.url);
        let key = self.key_of(&host);
        let account = match &key {
            None => None,
            Some(key) => {
                let key = key.clone();
                let found = self
                    .platform
                    .database
                    .system(move |db| async move {
                        Ok(db
                            .query("SELECT account_id::text FROM sites_projects WHERE site_key = $1 AND deleted_at IS NULL AND purged_at IS NULL AND tenancy.sub_account_live(account_id, sub_account_id)", params![&key])
                            .await?
                            .first()
                            .map(|r| r.string("account_id")))
                    })
                    .await;
                match found {
                    Ok(found) => found,
                    Err(_) => return thrown(),
                }
            }
        };
        let Some(account_id) = account else {
            return respond(404, &with(&base, &[("content-type", "text/plain; charset=utf-8")]), Some(b"Not found.".to_vec()));
        };
        let path = request.url.path();
        if path == "/editor.js" {
            return browser_response(&self.deps.renderer, "editor", &HEADERS).await;
        }
        if path == "/puck.css" {
            return browser_response(&self.deps.renderer, "puck", &HEADERS).await;
        }
        if path == "/" {
            let hosts = self.platform.database.system(move |db| async move { app_hosts_of(&db, &account_id).await }).await;
            let Ok(hosts) = hosts else { return thrown() };
            let domain = &self.deps.editor_domain;
            let local = domain == "localhost" || domain.ends_with(".localhost");
            let policy = editor_policy(&hosts, local, &self.deps.preview_domain, &self.deps.form_base);
            let Ok(body) = page(&self.deps).await else { return thrown() };
            return respond(200, &with(&base, &[("content-security-policy", &policy), ("content-type", "text/html; charset=utf-8")]), Some(body.into_bytes()));
        }
        if path == "/part.html" {
            return respond(200, &with(&base, &[("content-security-policy", PART_POLICY), ("content-type", "text/html; charset=utf-8")]), Some(PART_PAGE.as_bytes().to_vec()));
        }
        if path == "/part.js" {
            return respond(200, &with(&base, &[("content-security-policy", PART_POLICY), ("content-type", "text/javascript; charset=utf-8")]), Some(PART_SCRIPT.as_bytes().to_vec()));
        }
        respond(404, &with(&base, &[("content-type", "text/plain; charset=utf-8")]), Some(b"Not found.".to_vec()))
    }
}
