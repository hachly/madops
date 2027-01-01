// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::context::{Caller, Ctx};
use madops_base::error::Error;
use madops_base::indexmap::IndexMap;
use madops_base::record::uses_seen;
use serde_json::{Value, json};

pub struct FileUse {
    ids: HashSet<String>,
    urls: Vec<String>,
    places: IndexMap<String, Value>,
}

impl FileUse {
    pub fn new(id: String, urls: Vec<String>) -> Self {
        Self { ids: HashSet::from([id]), urls, places: IndexMap::new() }
    }

    pub fn places(self) -> Vec<Value> {
        self.places.into_values().collect()
    }

    fn holds(&self, value: &Value) -> bool {
        match value {
            Value::String(text) => {
                self.ids.contains(text)
                    || self.urls.iter().any(|url| {
                        text.match_indices(url)
                            .any(|(at, _)| text[at + url.len()..].bytes().next().is_none_or(|c| !c.is_ascii_alphanumeric() && !b"-._~%/".contains(&c)))
                    })
            }
            Value::Array(items) => items.iter().any(|v| self.holds(v)),
            Value::Object(map) => map.values().any(|v| self.holds(v)),
            _ => false,
        }
    }
}

fn note(files: &mut [FileUse], kind: &str, id: &Value, name: &Value, content: &Value) {
    let Some(id) = id.as_str() else { return };
    for file in files {
        let place = format!("{kind} {id} {name}");
        if !file.places.contains_key(&place) && file.holds(content) {
            file.places.insert(place, json!({"kind":kind,"id":id,"name":name}));
        }
    }
}

async fn read(tools: &Caller, tool: &str, input: Value) -> Result<Option<Value>, Error> {
    uses_seen(tools.call(tool, input).await?)
}

const PAGE_SIZE: usize = 200;
const LONG_LISTS: [&str; 10] = [
    "email-templates.list",
    "sites.projects.list",
    "builder.projects.list",
    "payments.products.list",
    "social.posts.list",
    "ads.list",
    "workflows.list",
    "help-articles.list",
    "sites.chat-widgets.list",
    "reviews.list",
];

async fn listed(tools: &Caller, tool: &str, key: &str, mut input: Value) -> Result<Vec<Value>, Error> {
    if LONG_LISTS.contains(&tool) {
        input["limit"] = json!(PAGE_SIZE);
    }
    let mut out = Vec::new();
    while let Some(mut data) = read(tools, tool, input.clone()).await? {
        let page = data[key].as_array_mut().map(std::mem::take).unwrap_or_default();
        let cursor = ["cursor", "nextCursor"].iter().map(|k| &data[*k]).find(|c| c.as_str().is_some_and(|c| !c.is_empty()));
        let last = page.last().filter(|_| tool == "social.posts.list" && page.len() == PAGE_SIZE);
        let from = last.and_then(|p| ["scheduledAt", "publishedAt", "createdAt"].iter().map(|k| p[*k].clone()).find(Value::is_string));
        let more = match (cursor, from) {
            (Some(cursor), _) if input["cursor"] != *cursor => ("cursor", cursor.clone()),
            (None, Some(from)) if input["from"] != from => ("from", from),
            _ => {
                out.extend(page);
                break;
            }
        };
        input[more.0] = more.1;
        out.extend(page);
    }
    Ok(out)
}

const LISTS: [(&str, &str, &str); 21] = [
    ("email-templates.list", "templates", "email-template"),
    ("campaign-templates.list", "templates", "campaign-template"),
    ("whatsapp-templates.list", "templates", "whatsapp-template"),
    ("ad-templates.list", "templates", "ad-template"),
    ("payments.documents.templates.list", "templates", "document-template"),
    ("payments.invoice-templates.list", "templates", "invoice-template"),
    ("memberships.certificates.templates.list", "templates", "certificate-template"),
    ("conversations.snippets.list", "snippets", "snippet"),
    ("memberships.courses.list", "courses", "course"),
    ("memberships.offers.list", "offers", "offer"),
    ("payments.products.list", "products", "product"),
    ("social.posts.list", "posts", "social-post"),
    ("social.queues.list", "queues", "social-queue"),
    ("ads.list", "ads", "ad"),
    ("help-articles.list", "articles", "help-article"),
    ("custom-fields.list", "fields", "custom-field"),
    ("sites.chat-widgets.list", "widgets", "chat-widget"),
    ("testimonials.collectors.list", "collectors", "testimonial-page"),
    ("reviews.list", "reviews", "review"),
    ("ai.skills.list", "skills", "skill"),
    ("assistant.projects.list", "projects", "assistant-project"),
];

const SETTINGS: [(&str, &str); 3] = [
    ("clients.get", "Business profile"),
    ("payments.settings.get", "Payments"),
    ("payments.checkout-theme.get", "Checkout"),
];

fn name_of(item: &Value) -> Value {
    let said = ["name", "title", "text", "author"].iter().filter_map(|k| item[*k].as_str()).find(|s| !s.trim().is_empty()).unwrap_or("");
    json!(said.lines().next().unwrap_or("").chars().take(80).collect::<String>())
}

async fn site_uses(tools: &Caller, files: &mut [FileUse]) -> Result<(), Error> {
    for block in listed(tools, "sites.blocks.list", "blocks", json!({})).await? {
        for file in files.iter_mut() {
            if let Some(id) = block["id"].as_str().filter(|_| file.holds(&block["component"])) {
                file.ids.insert(id.to_owned());
            }
        }
    }
    for item in listed(tools, "sites.projects.list", "projects", json!({})).await? {
        let id = &item["id"];
        if item["formId"].is_string() && let Some(form) = read(tools, "sites.forms.get", json!({"id":item["formId"]})).await? {
            note(files, "form", id, &item["name"], &form);
        }
        let posts = if item["type"] == "blog" { listed(tools, "sites.blog.posts.list", "posts", json!({"projectId":id})).await? } else { Vec::new() };
        for post in posts {
            if let Some(whole) = read(tools, "sites.blog.posts.get", json!({"id":post["id"]})).await? {
                note(files, "blog-post", &post["id"], &post["title"], &whole);
            }
        }
        let Some(project) = read(tools, "sites.projects.get", json!({"id":id})).await? else { continue };
        let mut reads = vec![json!({"projectId":id})];
        let live = &project["live"]["version"];
        if !live.is_null() && *live != project["version"] {
            reads.push(json!({"projectId":id,"version":live}));
        }
        for input in reads {
            let Some(data) = read(tools, "sites.files.read", input).await? else { continue };
            for entry in data["files"].as_array().into_iter().flatten().filter(|f| f["kind"] != "asset") {
                let text = &entry["content"];
                let content = text.as_str().and_then(|s| serde_json::from_str(s).ok()).unwrap_or_else(|| text.clone());
                if !files.iter().any(|f| f.holds(&content)) {
                    continue;
                }
                let page = matches!(entry["kind"].as_str(), Some("page" | "content")).then(|| entry["path"].as_str()?.rsplit('/').next()?.strip_suffix(".json")).flatten();
                let Some(page) = page.map(|p| json!(p)) else {
                    note(files, "site", id, &item["name"], &content);
                    continue;
                };
                let name = match project["pages"].as_array().into_iter().flatten().find(|p| p["id"] == page) {
                    Some(found) => found["name"].clone(),
                    None => read(tools, "sites.pages.get", json!({"id":page})).await?.map_or_else(|| item["name"].clone(), |p| p["name"].clone()),
                };
                note(files, "page", &page, &name, &content);
            }
        }
    }
    Ok(())
}

pub async fn find_uses(ctx: &Ctx, files: &mut [FileUse]) -> Result<(), Error> {
    if files.is_empty() {
        return Ok(());
    }
    let tools = ctx.tools();
    for (tool, key, kind) in LISTS {
        for item in listed(&tools, tool, key, json!({})).await? {
            note(files, kind, &item["id"], &name_of(&item), &item);
        }
    }
    let place = json!(ctx.tenant.sub_account_id);
    for (tool, name) in SETTINGS {
        let input = if tool == "clients.get" { json!({"id":place}) } else { json!({}) };
        if let Some(data) = read(&tools, tool, input).await? {
            note(files, "settings", &place, &json!(name), &data);
        }
    }
    for item in listed(&tools, "workflows.list", "workflows", json!({})).await? {
        if let Some(whole) = read(&tools, "workflows.get", json!({"id":item["id"]})).await? {
            note(files, "workflow", &item["id"], &item["name"], &whole);
        }
    }
    for project in listed(&tools, "builder.projects.list", "projects", json!({})).await? {
        let kind = match project["kind"].as_str() {
            Some("web") => "page",
            Some("email") => "email",
            _ => continue,
        };
        note(files, kind, &project["id"], &project["name"], &project["pages"]);
    }
    site_uses(&tools, files).await
}
