// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{CallResult, Ctx, NestedCallOptions, kept};
use madops_base::error::Error;
use madops_base::record::{record_tool, schemas::ID};
use madops_base::tool::{ActionClass, Calls, Permission, RoleAction, Tool, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::deps::{Deps, deps};
use crate::form_host::esc;
use crate::forms::html::{destination, embed_schema};
use crate::save::refuse_one;
use crate::store::MODULE;
use crate::tools::tracking::host_test;
use crate::url::parse;

const DESCRIPTION: &str = r#"Use this to connect a website or add a contact form to it. Example {"host":"shop.example.com","forms":["Contact"]}. Use project instead of host for a Site. Choose by name or id. For a new Form use sites.forms.create with publish true. Pass tracking, consent (false for your own banner using pst.consent), chatWidget, enhanceForms, calendar or paymentLinks as needed. thankYouUrl is a path or HTTPS address on the same host. To check existing HTML pass forms [{form, fields, revision, contactWorkflow}]. Capture is advanced, only for forms you cannot edit. Resolve choices by id, then paste the returned snippet once and place the examples where needed."#;

fn name() -> Schema {
    z::string().trim().min(1).max(255)
}

pub fn tool() -> Tool {
    let form = z::object([("form", name()), ("fields", z::array(name()).max(200).optional()), ("revision", z::string().max(100).optional()), ("contactWorkflow", z::boolean().optional())]);
    let link = z::object([("id", ID.clone()), ("name", z::string()), ("url", z::string()), ("code", z::string())]);
    record_tool(Tool {
        name: "sites.connect",
        title: "Connect a website",
        description: DESCRIPTION,
        mcp_core: true,
        asked_as: vec!["connect my website", "add a contact form to my website", "connect an existing website", "embed a form on my website"],
        input: z::object([
            ("host", z::string().trim().min(1).max(253).optional()), ("project", name().optional()),
            ("forms", z::array(z::union(vec![name(), form])).max(20).optional()), ("thankYouUrl", z::string().max(2000).optional()),
            ("chatWidget", name().optional()), ("tracking", z::boolean().optional()), ("consent", z::boolean().optional()),
            ("enhanceForms", z::boolean().optional()), ("capture", z::boolean().optional()), ("calendar", name().optional()), ("paymentLinks", z::array(name()).max(20).optional()),
        ]),
        output: z::object([
            ("host", z::string().nullable()), ("url", z::string().nullable()), ("snippet", z::string()),
            ("forms", z::array(embed_schema().extend([("id", ID.clone()), ("name", z::string())]))),
            ("calendar", link.clone().nullable()), ("paymentLinks", z::array(link)),
            ("choices", z::array(z::object([("kind", z::string()), ("requested", z::string()), ("id", ID.clone()), ("name", z::string())]))),
            ("warnings", z::array(z::string())),
        ]),
        tables: vec!["sites_projects", "sites_tracking", "sites_chat_widgets"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        includes: vec!["sites.projects.list", "sites.forms.embed-code", "sites.forms.update", "sites.tracking.install", "sites.chat-widgets.list", "sites.chat-widgets.update"],
        calls: Some(Calls::Only(LOOKUPS.to_vec())),
        examples: vec![json!({ "host": "shop.example.com", "tracking": true })],
        handler: handler(connect),
        ..Tool::default()
    })
}

const LOOKUPS: [&str; 3] = ["calendars.list", "calendars.get", "payments.links.list"];

async fn call(ctx: &Ctx, tool: &'static str, input: Value) -> Result<Value, Error> {
    let options = NestedCallOptions { own_right: LOOKUPS.contains(&tool), ..NestedCallOptions::default() };
    match ctx.tools().call_with(tool, input, options).await? {
        CallResult::Ok { data, .. } => Ok(data),
        CallResult::Err(error) => Err(error.into()),
    }
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v[key].as_array().map_or(&[], Vec::as_slice)
}

async fn all(ctx: &Ctx, tool: &'static str, key: &str) -> Result<Vec<Value>, Error> {
    let mut args = json!({});
    let mut rows = Vec::new();
    loop {
        let page = call(ctx, tool, args).await?;
        rows.extend_from_slice(list(&page, key));
        let Some(cursor) = page["cursor"].as_str() else { return Ok(rows) };
        args = json!({ "cursor": cursor });
    }
}

#[derive(Default)]
struct Checks {
    choices: Vec<Value>,
    warnings: Vec<String>,
}

impl Checks {
    fn resolve<'a>(&mut self, kind: &str, requested: &str, rows: &'a [Value]) -> Option<&'a Value> {
        if let Some(row) = rows.iter().find(|r| r["id"] == requested) { return Some(row); }
        let matches: Vec<_> = rows.iter().filter(|r| text(r, "name").to_lowercase() == requested.to_lowercase()).collect();
        match matches.as_slice() {
            [] => self.warnings.push(format!("{kind} “{requested}” is unavailable. Check its name or choose another id.")),
            [row] => return Some(row),
            _ => for row in matches {
                self.choices.push(json!({ "kind": kind, "requested": requested, "id": row["id"], "name": row["name"] }));
            }
        }
        None
    }

    fn check_form(&mut self, name: &str, embed: &Value, check: &Value) {
        if embed["open"] != true { self.warnings.push(format!("{name} is closed. Open the Form and check its dates.")); }
        if let Some(keys) = check["fields"].as_array() {
            for field in list(embed, "fields") {
                if (field["required"] == true || field.get("requiredWhen").is_some()) && !matches!(text(field, "type"), "content" | "hidden" | "calculated" | "consent") && !keys.contains(&field["key"]) {
                    self.warnings.push(format!("{name} is missing the required field {}. Add it to the HTML.", text(field, "key")));
                }
            }
        }
        if check.get("revision").is_some() && check["revision"] != embed["revision"] {
            self.warnings.push(format!("{name} has a stale revision. Replace the fields and consent wording with the published HTML."));
        }
        if check["contactWorkflow"] == true && embed["contactless"] == true {
            self.warnings.push(format!("{name} is contactless. Enable Contact matching and map an email or phone for Contact Workflows."));
        }
        if let Some(step) = embed["continuation"].as_str() {
            self.warnings.push(format!("{name}: {step}"));
        }
    }
}

pub fn snippet(deps: &Deps, key: &str, widget: &str, tracking: bool, consent: bool, enhance: bool, capture: bool) -> String {
    let mut flags = String::new();
    if tracking || consent { flags.push_str(&format!(r#" data-site-key="{}""#, esc(key))); }
    if tracking { flags.push_str(" data-tracking"); }
    if consent { flags.push_str(" data-consent"); }
    if capture && tracking { flags.push_str(" data-capture"); }
    if !widget.is_empty() { flags.push_str(&format!(r#" data-widget-key="{}""#, esc(widget))); }
    if enhance { flags.push_str(" data-forms"); }
    if flags.is_empty() { return String::new(); }
    format!(r#"<script defer src="{}://{}/_ps/connect.js"{flags}></script>"#, deps.sites_scheme, deps.sites_domain)
}

async fn connect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if input.get("host").is_some() == input.get("project").is_some() {
        return Err(refuse_one("host", "Give either an outside hostname or a Site name or id."));
    }
    let deps = deps(&ctx)?;
    let mut checks = Checks::default();
    let mut result = json!({ "host": null, "url": null, "snippet": "", "forms": [], "calendar": null, "paymentLinks": [], "choices": [], "warnings": [] });
    let mut sites = Vec::new();
    let mut forms = Vec::new();
    if input.get("project").is_some() || !list(&input, "forms").is_empty() {
        for mut row in all(&ctx, "sites.projects.list", "projects").await? {
            if row["formId"].is_string() {
                row["id"] = row["formId"].clone();
                forms.push(row);
            } else { sites.push(row); }
        }
    }
    let project = input["project"].as_str().and_then(|name| checks.resolve("Site", name, &sites));
    let host = if let Some(project) = project {
        if project["status"] != "published" { checks.warnings.push("Publish the Site to make its address available.".into()); }
        parse(text(project, "url")).map(|u| u.hostname).unwrap_or_default()
    } else { text(&input, "host").to_lowercase() };
    let valid = host_test(&host) && (project.is_some() || !(host == deps.sites_domain || host.ends_with(&format!(".{}", deps.sites_domain))));
    if !valid && input.get("host").is_some() {
        checks.warnings.push("Host disallowed. Use an outside hostname such as shop.example.com, or select a Site by id.".into());
    }
    if valid {
        result["host"] = json!(host);
        result["url"] = project.map_or_else(|| json!(format!("https://{host}/")), |s| s["url"].clone());
        if let Some(url) = input["thankYouUrl"].as_str() && destination(&host, url).is_none() {
            return Err(refuse_one("thankYouUrl", "Use a thank-you path or HTTPS address on the connected host."));
        }
    }
    let mut embeds = Vec::new();
    for check in list(&input, "forms") {
        let Some(form) = checks.resolve("Form", check.as_str().unwrap_or_else(|| text(check, "form")), &forms) else { continue };
        let name = text(form, "name");
        if form["status"] != "published" {
            checks.warnings.push(format!("{name} is closed or unpublished. Publish and open the Form."));
            continue;
        }
        let mut embed = call(&ctx, "sites.forms.embed-code", json!({"id": form["id"], "mode": "html"})).await?;
        checks.check_form(name, &embed, check);
        embed["id"] = form["id"].clone();
        embed["name"] = form["name"].clone();
        if !embeds.iter().any(|v: &Value| v["id"] == form["id"]) { embeds.push(embed); }
    }
    if let Some(name) = input["calendar"].as_str() {
        let calendars = call(&ctx, "calendars.list", json!({})).await?;
        if let Some(cal) = checks.resolve("Calendar", name, list(&calendars, "calendars")) {
            let item = call(&ctx, "calendars.get", json!({ "id": cal["id"] })).await?;
            if item["active"] != true || item["published"] != true {
                checks.warnings.push(format!("Calendar “{name}” is unavailable. Activate and publish its page."));
            }
            result["calendar"] = json!({ "id": item["id"], "name": item["name"], "url": item.get("customLink").filter(|v| v.is_string()).unwrap_or(&item["url"]), "code": item["embed"] });
        }
    }
    if !list(&input, "paymentLinks").is_empty() {
        let links = all(&ctx, "payments.links.list", "links").await?;
        let mut payments = Vec::new();
        for name in list(&input, "paymentLinks").iter().filter_map(Value::as_str) {
            if let Some(link) = checks.resolve("Payment link", name, &links) {
                if link["active"] != true { checks.warnings.push(format!("Payment link “{name}” is inactive. Activate it before publishing.")); }
                let label = link["name"].as_str().unwrap_or("Pay");
                let code = format!(r#"<a href="{}">{}</a>"#, esc(text(link, "url")), esc(label));
                payments.push(json!({ "id": link["id"], "name": label, "url": link["url"], "code": code }));
            }
        }
        result["paymentLinks"] = json!(payments);
    }
    let widgets = if input.get("chatWidget").is_some() { all(&ctx, "sites.chat-widgets.list", "widgets").await? } else { Vec::new() };
    let widget = input["chatWidget"].as_str().and_then(|name| checks.resolve("Chat widget", name, &widgets));
    if valid && checks.choices.is_empty() {
        let mut widget_key = "";
        if let Some(widget) = widget {
            let hosts = list(widget, "allowedHosts");
            let projects = list(widget, "projectIds");
            let add_host = !hosts.is_empty() && !hosts.contains(&json!(host));
            let add_project = project.is_some_and(|p| !projects.contains(&p["id"]));
            if widget["status"] != "active" {
                checks.warnings.push("Turn on the Chat widget before publishing.".into());
            } else if (add_host && hosts.len() >= 50) || (add_project && projects.len() >= 50) {
                checks.warnings.push("Host disallowed by the Chat widget. Free a website slot and reconnect.".into());
            } else {
                if add_host || add_project {
                    let mut update = json!({"id": widget["id"], "addHost": host});
                    if let Some(p) = project { update["addProjectId"] = p["id"].clone(); }
                    call(&ctx, "sites.chat-widgets.update", update).await?;
                }
                if project.is_none() { widget_key = text(widget, "widgetKey"); }
                else { checks.warnings.push("Publish the Site to install the Chat widget on its pages.".into()); }
            }
        }
        for embed in &embeds {
            let mut allow = json!({ "host": host });
            if let Some(url) = input.get("thankYouUrl") { allow["thankYouUrl"] = url.clone(); }
            call(&ctx, "sites.forms.update", json!({ "id": embed["id"], "allowHost": allow })).await?;
        }
        let tracking = input["tracking"] == true;
        let consent = project.is_none() && input["consent"].as_bool().unwrap_or(tracking);
        let install = if project.is_none() && (tracking || consent) {
            call(&ctx, "sites.tracking.install", json!({ "hosts": [host] })).await?
        } else if let Some(site) = project.filter(|p| p["source"] == "static") {
            json!({"siteKey": text(site, "id").replace('-', "")})
        } else { json!({"siteKey": "site"}) };
        result["snippet"] = json!(snippet(&deps, text(&install, "siteKey"), widget_key, tracking, consent, input["enhanceForms"] == true, input["capture"] == true));
    }
    result["forms"] = json!(embeds);
    result["choices"] = json!(checks.choices);
    result["warnings"] = json!(checks.warnings);
    Ok(if ctx.activity.recorded() { result } else { kept(&ctx, result) })
}
