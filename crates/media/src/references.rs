// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::context::{CallResult, Caller, Ctx};
use madops_base::error::Error;
use madops_base::indexmap::IndexMap;
use serde_json::{Value, json};

struct FileRef<'a> {
    id: &'a str,
    urls: Vec<&'a str>,
    blocks: HashSet<String>,
}

impl FileRef<'_> {
    fn holds(&self, value: &Value) -> bool {
        match value {
            Value::String(text) => self.urls.iter().any(|url| {
                text.match_indices(url).any(|(at, _)| {
                    text[at + url.len()..]
                        .bytes()
                        .next()
                        .is_none_or(|c| !c.is_ascii_alphanumeric() && !b"-._~%/".contains(&c))
                })
            }),
            Value::Array(items) => items.iter().any(|v| self.holds(v)),
            Value::Object(map) => {
                map.get("fileId").and_then(Value::as_str) == Some(self.id)
                    || map
                        .get("fileIds")
                        .and_then(Value::as_array)
                        .is_some_and(|ids| ids.iter().any(|id| id == self.id))
                    || map.get("blockId").and_then(Value::as_str).is_some_and(|id| self.blocks.contains(id))
                    || map.values().any(|v| self.holds(v))
            }
            _ => false,
        }
    }
}

struct Listing {
    tool: &'static str,
    input: Option<Value>,
}

impl Listing {
    fn new(tool: &'static str) -> Self {
        Self { tool, input: Some(json!({})) }
    }

    async fn next(&mut self, tools: &Caller) -> Result<Option<Value>, Error> {
        let Some(mut input) = self.input.take() else {
            return Ok(None);
        };
        if matches!(self.tool, "email-templates.list" | "sites.projects.list" | "builder.projects.list") {
            input["limit"] = json!(200);
        }
        let CallResult::Ok { data, .. } = tools.call(self.tool, input).await? else {
            return Ok(None);
        };
        if let Some(cursor) = data["cursor"].as_str().or_else(|| data["nextCursor"].as_str()).filter(|s| !s.is_empty()) {
            self.input = Some(json!({"cursor":cursor}));
        }
        Ok(Some(data))
    }
}

const SOURCES: &[(&str, &str, &str, &[&str])] = &[
    ("email-templates.list", "templates", "email-template", &["document", "draft"]),
    ("campaign-templates.list", "templates", "campaign-template", &["definition"]),
    (
        "whatsapp-templates.list",
        "templates",
        "whatsapp-template",
        &["header", "body", "buttons", "cards"],
    ),
    ("ad-templates.list", "templates", "ad-template", &["definition"]),
    ("payments.documents.templates.list", "templates", "document-template", &["body"]),
    ("payments.invoice-templates.list", "templates", "invoice-template", &["terms", "lines"]),
    (
        "memberships.certificates.templates.list",
        "templates",
        "certificate-template",
        &["body", "fallbacks"],
    ),
    ("conversations.snippets.list", "snippets", "snippet", &["subject", "body"]),
    ("memberships.courses.list", "courses", "course", &["description", "modules"]),
];

async fn page_uses(tools: &Caller, file: &mut FileRef<'_>) -> Result<IndexMap<String, Value>, Error> {
    let mut blocks = Listing::new("sites.blocks.list");
    while let Some(data) = blocks.next(tools).await? {
        for block in data["blocks"].as_array().into_iter().flatten() {
            if let Some(id) = block["id"].as_str().filter(|_| file.holds(&block["component"])) {
                file.blocks.insert(id.to_owned());
            }
        }
    }
    let mut used = IndexMap::new();
    let mut projects = Listing::new("sites.projects.list");
    while let Some(data) = projects.next(tools).await? {
        for item in data["projects"].as_array().into_iter().flatten() {
            let id = &item["id"];
            let CallResult::Ok { data: project, .. } = tools.call("sites.projects.get", json!({"id":id})).await? else {
                continue;
            };
            let pages = project["pages"].as_array().map(Vec::as_slice).unwrap_or_default();
            let mut paths = Vec::new();
            for page in pages {
                let Some(page_id) = page["id"].as_str() else { continue };
                if file.holds(&page["document"]) || file.holds(&page["seo"]) {
                    used.insert(page_id.to_owned(), page["name"].clone());
                } else {
                    for lang in page["translated"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                        paths.push(format!("content/{lang}/{page_id}.json"));
                    }
                }
            }
            let mut reads = Vec::new();
            if !paths.is_empty() {
                reads.push(json!({"projectId":id,"paths":paths}));
            }
            let live = &project["live"]["version"];
            if !live.is_null() && *live != project["version"] {
                reads.push(json!({"projectId":id,"version":live}));
            }
            for input in reads {
                read_pages(tools, input, file, pages, &mut used).await?;
            }
        }
    }
    Ok(used)
}

async fn read_pages(tools: &Caller, input: Value, file: &FileRef<'_>, pages: &[Value], used: &mut IndexMap<String, Value>) -> Result<(), Error> {
    let CallResult::Ok { data, .. } = tools.call("sites.files.read", input).await? else {
        return Ok(());
    };
    for entry in data["files"].as_array().into_iter().flatten() {
        if !matches!(entry["kind"].as_str(), Some("page" | "content")) {
            continue;
        }
        let Some(id) = entry["path"].as_str().and_then(|path| path.rsplit('/').next()?.strip_suffix(".json")) else {
            continue;
        };
        if used.contains_key(id) {
            continue;
        }
        let Some(doc) = entry["content"].as_str().and_then(|s| serde_json::from_str(s).ok()) else {
            continue;
        };
        if !file.holds(&doc) {
            continue;
        }
        let name = if let Some(page) = pages.iter().find(|page| page["id"] == id) {
            page["name"].clone()
        } else {
            let CallResult::Ok { data, .. } = tools.call("sites.pages.get", json!({"id":id})).await? else {
                continue;
            };
            data["name"].clone()
        };
        used.insert(id.to_owned(), name);
    }
    Ok(())
}

pub async fn used_in(ctx: &Ctx, id: &str, public_url: &str, previous: Option<&str>) -> Result<Vec<Value>, Error> {
    let tools = ctx.tools();
    let mut file = FileRef {
        id,
        urls: std::iter::once(public_url).chain(previous.filter(|s| !s.is_empty())).collect(),
        blocks: HashSet::new(),
    };
    let mut out = Vec::new();
    for &(tool, key, kind, fields) in SOURCES {
        let mut list = Listing::new(tool);
        while let Some(data) = list.next(&tools).await? {
            for item in data[key].as_array().into_iter().flatten() {
                if let Some(name) = item["name"].as_str().or_else(|| item["title"].as_str())
                    && fields.iter().any(|field| file.holds(&item[*field]))
                {
                    out.push(json!({"kind":kind,"id":item["id"],"name":name}));
                }
            }
        }
    }
    let mut builder = Listing::new("builder.projects.list");
    while let Some(data) = builder.next(&tools).await? {
        for project in data["projects"].as_array().into_iter().flatten() {
            let kind = match project["kind"].as_str() {
                Some("web") => "page",
                Some("email") => "email",
                _ => continue,
            };
            if file.holds(&project["pages"]) {
                out.push(json!({"kind":kind,"id":project["id"],"name":project["name"]}));
            }
        }
    }
    for (id, name) in page_uses(&tools, &mut file).await? {
        out.push(json!({"kind":"page","id":id,"name":name}));
    }
    Ok(out)
}
