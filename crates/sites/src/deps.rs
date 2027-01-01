// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, OnceLock};

use madops_base::Platform;
use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::shared::js;
use serde_json::{Value, json};

use crate::components::read_component;
use crate::drawing::Renderer;
use crate::format::{FileKind, Files, content_path, file, file_kind, nodes, page_of, site_of, styles_of};
use crate::store::ProjectRow;

pub struct Deps {
    pub platform: Platform,
    pub renderer: Arc<Renderer>,
    pub sites_domain: String,
    pub preview_domain: String,
    pub former_domains: Vec<(String, String)>,
    pub editor_domain: String,
    pub sites_scheme: String,
    pub form_base: String,
    pub edge_target: String,
    pub rooms_url: Option<String>,
    preview_key: OnceLock<[u8; 32]>,
    isolated: tokio::sync::OnceCell<bool>,
}

impl Deps {
    pub fn new(platform: &Platform, renderer: Arc<Renderer>, harness: bool) -> Self {
        let env = |name: &str| platform.env(name).filter(|v| !v.is_empty()).map(str::to_owned);
        let sites_domain = env("MADOS_WEB_SITES_DOMAIN").unwrap_or_else(|| "web.madops.localhost".to_owned());
        let preview_domain = env("MADOS_WEB_PREVIEW_DOMAIN").unwrap_or_else(|| "preview.web.madops.localhost".to_owned());
        let former_domains = [("MADOS_WEB_SITES_MOVED_FROM", &sites_domain), ("MADOS_WEB_PREVIEW_MOVED_FROM", &preview_domain)]
            .into_iter()
            .filter_map(|(key, current)| env(key).filter(|old| old != current).map(|old| (old, current.clone())))
            .collect();
        let scheme = "https".to_owned();
        Self {
            platform: platform.clone(),
            renderer,
            preview_domain,
            former_domains,
            editor_domain: env("MADOS_EDITOR_DOMAIN").unwrap_or_else(|| "editor.madops.localhost".to_owned()),
            form_base: format!("{scheme}://forms.{sites_domain}/f/"),
            sites_domain,
            sites_scheme: scheme,
            edge_target: env("MADOS_EDGE_TARGET").unwrap_or_else(|| "edge.sites-mados.example".to_owned()),
            rooms_url: if harness { Some("wss://rooms.harness.example".to_owned()) } else { env("LIVEKIT_URL") },
            preview_key: OnceLock::new(),
            isolated: tokio::sync::OnceCell::new(),
        }
    }

    pub fn moved_host(&self, host: &str) -> Option<String> {
        let name = host.split(':').next()?.to_ascii_lowercase();
        self.former_domains.iter().find_map(|(old, new)| {
            let prefix = name.strip_suffix(old)?;
            (prefix.is_empty() || prefix.ends_with('.')).then(|| format!("{prefix}{new}"))
        })
    }

    pub async fn isolated_hosting(&self) -> Result<bool, Error> {
        let allowed = self
            .isolated
            .get_or_try_init(|| async {
                let origin = format!("{}://{}", self.sites_scheme, self.sites_domain);
                let result = self.renderer.value("isolatedHosting", vec![json!(origin), json!(self.preview_domain)]).await?;
                Ok::<bool, Error>(result == Value::Bool(true))
            })
            .await?;
        Ok(*allowed)
    }

    pub fn now(&self) -> i64 {
        self.platform.now()
    }

    pub fn preview_key(&self) -> Result<[u8; 32], Error> {
        if let Some(key) = self.preview_key.get() {
            return Ok(*key);
        }
        let key = self.platform.key("site-previews")?;
        Ok(*self.preview_key.get_or_init(|| key))
    }
}

pub fn deps(ctx: &Ctx) -> Result<Arc<Deps>, Error> {
    ctx.services.seams().find::<Deps>().ok_or_else(|| Error::other("The sites module is not set up on this server."))
}

pub fn now_iso(ctx: &Ctx) -> String {
    iso_ms(ctx.now())
}

pub fn site_url(deps: &Deps, site_key: &str) -> String {
    format!("{}://{site_key}.{}/", deps.sites_scheme, deps.sites_domain)
}

pub fn components_of(files: &Files) -> Result<Vec<Value>, Error> {
    let mut paths: Vec<String> = files.keys().cloned().collect();
    paths.sort_by(|a, b| js::cmp16(a, b));
    let mut out = Vec::new();
    for path in paths {
        if file_kind(&path) != Some(FileKind::Component) {
            continue;
        }
        let read = read_component(&path, file(files, &path).unwrap_or(""))?;
        if let Some(info) = read.info {
            let editable: Vec<Value> = info.editable.iter().map(|e| json!({ "name": e.name, "type": e.type_ })).collect();
            out.push(json!({ "name": info.name, "path": path, "editable": editable }));
        }
    }
    Ok(out)
}

fn seo_field(seo: Option<&Value>, key: &str) -> Value {
    seo.and_then(|s| s.get(key)).filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null)
}

pub fn pages_out(type_: &str, files: &Files) -> Vec<Value> {
    if let Some(uploaded) = crate::static_seo::uploaded_pages(files) {
        let nonempty = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        return uploaded.iter().map(|p| json!({
            "id": p["id"], "name": p["name"], "path": p["path"], "document": {"format": 1, "kind": "web", "body": []},
            "seo": {"title": nonempty(&p["title"]), "description": nonempty(&p["description"]), "image": null,
                    "canonical": p["canonical"], "noindex": p["noindex"], "nofollow": p["nofollow"]},
            "next": null, "notFound": p["name"] == "404.html", "translated": [],
        })).collect();
    }
    let site = site_of(files);
    let languages: Vec<String> = nodes(site.get("languages").and_then(|l| l.get("others"))).iter().filter_map(Value::as_str).map(str::to_owned).collect();
    let entries = nodes(site.get("pages"));
    entries
        .iter()
        .enumerate()
        .map(|(i, entry)| {
            let id = entry.get("id").and_then(Value::as_str).unwrap_or("");
            let page = page_of(files, id).unwrap_or_else(|| json!({ "format": 1, "kind": "web", "body": [] }));
            let seo = page.get("seo");
            let next = entries.get(i + 1);
            let translated: Vec<&String> = languages.iter().filter(|language| files.contains_key(&content_path(language, id))).collect();
            json!({
                "id": id,
                "name": entry["name"],
                "path": entry["path"],
                "document": { "format": page["format"], "kind": page["kind"], "body": page["body"] },
                "seo": {
                    "title": seo_field(seo, "title"),
                    "description": seo_field(seo, "description"),
                    "image": seo_field(seo, "image"),
                    "canonical": seo_field(seo, "canonical"),
                    "noindex": seo.and_then(|s| s.get("noindex")) == Some(&Value::Bool(true)),
                    "nofollow": seo.and_then(|s| s.get("nofollow")) == Some(&Value::Bool(true)),
                },
                "next": match next { Some(next) if type_ == "funnel" => next["id"].clone(), _ => Value::Null },
                "notFound": site.get("notFound").and_then(Value::as_str) == Some(id),
                "translated": translated,
            })
        })
        .collect()
}

pub async fn project_out(deps: &Deps, row: &ProjectRow) -> Result<Value, Error> {
    let url = site_url(deps, &row.site_key);
    let site = site_of(&row.files);
    let styles = styles_of(&row.files);
    let live = if row.live.is_null() || row.deleted_at.is_some() { Value::Null } else { row.live.clone() };
    let live_out = if live.is_null() {
        Value::Null
    } else {
        json!({
            "version": live["version"],
            "url": url,
            "publishedAt": live["publishedAt"],
            "publishedBy": { "kind": live["publishedBy"]["kind"], "id": live["publishedBy"]["id"] },
            "sendLimit": live.get("grantId") != Some(&Value::Null),
        })
    };
    Ok(json!({
        "id": row.id,
        "type": row.type_,
        "source": if row.files.contains_key("static.upload") { "static" } else { "rendered" },
        "name": row.name,
        "status": if row.published { "published" } else { "draft" },
        "version": row.draft_version,
        "styles": { "tokens": styles["tokens"], "css": styles["css"], "fonts": styles["fonts"] },
        "components": components_of(&row.files)?,
        "pages": pages_out(&row.type_, &row.files),
        "languages": site["languages"],
        "domain": row.domain,
        "live": live_out,
        "notes": site["notes"],
        "unheardForms": crate::static_seo::unheard_forms(&row.files, row.domain.as_deref()),
        "formId": row.form_id,
        "deletedAt": row.deleted_at,
        "purgeAt": row.purge_at,
        "createdAt": row.created_at,
        "updatedAt": row.updated_at,
    }))
}
