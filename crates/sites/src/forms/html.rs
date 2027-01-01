// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::json::stringify;
use madops_base::kit::Turnstile;
use madops_base::record::{db_of, place_of};
use madops_base::url::Url;
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::deps::now_iso;
use crate::form_host::esc;
use crate::forms::definition::{field_values, text_of};
use crate::forms::store::FormRow;
use crate::save::refuse_one;
use crate::store::{LoadOptions, require_project, set_settings};
use crate::tools::submit::live_definition;
use crate::tools::tracking::host_test;
use crate::visitors::site::device_hash;

pub fn mode_schema() -> Schema {
    z::enumeration(&["inline", "popup-click", "popup-timer", "popup-exit", "sticky-bar", "html"]).optional()
}

pub fn embed_schema() -> Schema {
    z::object([
        ("code", z::string()), ("url", z::string()), ("frameOrigin", z::string()),
        ("submissionUrl", z::string().optional()), ("revision", z::string().optional()),
        ("fields", z::array(z::record(z::string(), z::unknown())).optional()),
        ("open", z::boolean().optional()), ("contactless", z::boolean().optional()),
        ("continuation", z::string().nullable().optional()),
    ])
}

const PUBLIC: [&str; 15] = ["key", "label", "type", "required", "multiline", "options", "prefillFrom", "showWhen", "requiredWhen", "consent", "verify", "terms", "text", "description", "pattern"];

pub fn revision(live: &Value) -> String {
    let values: Vec<_> = field_values(live).iter().map(|f| PUBLIC.map(|k| &f[k])).collect();
    device_hash(&stringify(&json!(values)))
}

pub fn continuation(live: &Value, turnstile: bool) -> Option<&'static str> {
    if turnstile {
        return Some("Complete Turnstile in the hosted Form.");
    }
    for f in field_values(live) {
        match text_of(f, "type") {
            Some("payment") => return Some("Complete payment in the hosted Form."),
            Some("phone") if f["verify"] == true => return Some("Verify the SMS code in the hosted Form."),
            Some("address" | "file") => return Some("Use the hosted Form for this kind of field."),
            _ if f.get("showWhen").is_some() || f.get("requiredWhen").is_some() || f.get("html").is_some() => return Some("Use the hosted Form for conditional fields or custom content."),
            _ => {}
        }
    }
    None
}

fn control(f: &Value) -> String {
    let name = esc(text_of(f, "key").unwrap_or(""));
    let label = esc(text_of(f, "label").unwrap_or(""));
    let required = if f["required"] == true && f["type"] != "consent" { " required" } else { "" };
    let options: Vec<_> = f["options"].as_array().into_iter().flatten().filter_map(Value::as_str).map(esc).collect();
    let kind = text_of(f, "type").unwrap_or("");
    match kind {
        "content" => format!("<p>{}</p>", esc(text_of(f, "text").unwrap_or(""))),
        "calculated" => String::new(),
        "hidden" => format!(r#"<input type="hidden" name="{name}">"#),
        "checkbox" if !options.is_empty() => {
            let boxes: String = options.iter().map(|o| format!(r#"<label><input type="checkbox" name="{name}" value="{o}">{o}</label>"#)).collect();
            format!("<fieldset><legend>{label}</legend>{boxes}</fieldset>")
        }
        "checkbox" | "consent" => {
            let words = text_of(&f["consent"], "wording").map(esc).unwrap_or(label);
            let ticked = if f["consent"]["checkedByDefault"] == true { " checked" } else { "" };
            format!(r#"<label><input type="checkbox" name="{name}" value="true"{ticked}{required}>{words}</label>"#)
        }
        "choice" if !options.is_empty() => {
            let choices: String = options.iter().map(|o| format!(r#"<option value="{o}">{o}</option>"#)).collect();
            format!(r#"<label>{label}<select name="{name}"{required}><option value=""></option>{choices}</select></label>"#)
        }
        "text" if f["multiline"] == true => format!(r#"<label>{label}<textarea name="{name}"{required}></textarea></label>"#),
        _ => {
            let ty = match kind { "email" | "date" | "number" => kind, "phone" => "tel", _ => "text" };
            let step = if ty == "number" { r#" step="any""# } else { "" };
            format!(r#"<label>{label}<input type="{ty}" name="{name}"{step}{required}></label>"#)
        }
    }
}

pub fn html_embed(ctx: &Ctx, row: &FormRow, url: &str, origin: &str, frame: &str) -> Result<Value, Error> {
    let live = row.live().ok_or_else(|| refuse_one("id", "Publish this Form before requesting its HTML."))?;
    let revision = revision(live);
    let continuation = continuation(live, ctx.services.seams().find::<dyn Turnstile>().is_some());
    let fields: Vec<Map<_, _>> = field_values(live).iter().map(|f| PUBLIC.iter().filter_map(|&k| f.get(k).map(|v| (k.to_owned(), v.clone()))).collect()).collect();
    let code = if continuation.is_some() {
        frame.to_owned()
    } else {
        let controls: String = field_values(live).iter().map(control).collect();
        let button = esc(text_of(live, "submitText").unwrap_or("Submit"));
        format!(r#"<form method="post" action="{url}" data-ps-form><input type="hidden" name="_revision" value="{revision}">{controls}<button type="submit">{button}</button></form>"#)
    };
    Ok(json!({ "code": code, "url": url, "frameOrigin": origin, "submissionUrl": url, "revision": revision, "fields": fields,
        "open": live_definition(row, ctx.now()).is_ok(), "contactless": live["contactless"] == true, "continuation": continuation }))
}

pub fn destination(host: &str, address: &str) -> Option<String> {
    let base = Url::parse(&format!("https://{host}/")).ok()?;
    let url = base.join(address).ok()?;
    (url.scheme() == "https" && url.host_str() == Some(host) && url.origin() == base.origin() && url.username().is_empty() && url.password().is_none()).then(|| url.to_string())
}

pub async fn allow_host(ctx: &Ctx, row: &FormRow, connection: &Value) -> Result<bool, Error> {
    let host = text_of(connection, "host").unwrap_or("").trim().to_lowercase();
    if !host_test(&host) {
        return Err(refuse_one("allowHost.host", "Enter a hostname such as shop.example.com."));
    }
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(ctx);
    let project = require_project(db, &place, &row.project_id, &now, LoadOptions { lock: true, ..LoadOptions::default() }).await?;
    let mut settings = project.settings.clone();
    let mut hosts = settings["formHosts"].as_object().cloned().unwrap_or_default();
    let address = text_of(connection, "thankYouUrl").or_else(|| hosts.get(&host).and_then(Value::as_str)).unwrap_or("/");
    let target = destination(&host, address).ok_or_else(|| refuse_one("allowHost.thankYouUrl", "Use a thank-you path or HTTPS address on the connected host."))?;
    if hosts.get(&host) == Some(&json!(target)) {
        return Ok(false);
    }
    if !hosts.contains_key(&host) && hosts.len() >= 100 {
        return Err(refuse_one("allowHost.host", "This Form already allows 100 hosts."));
    }
    hosts.insert(host, json!(target));
    settings["formHosts"] = Value::Object(hosts);
    set_settings(ctx, db, &place, &project, &settings, &now).await?;
    Ok(true)
}

fn posted(live: &Value, body: &[u8]) -> Value {
    let mut entries = std::collections::HashMap::<_, Vec<String>>::new();
    for (name, value) in madops_base::url::form_urlencoded::parse(body) {
        entries.entry(name.into_owned()).or_default().push(value.into_owned());
    }
    let mut answers = Map::new();
    for field in field_values(live) {
        let name = text_of(field, "key").unwrap_or("");
        let Some(values) = entries.remove(name) else { continue };
        let answer = match text_of(field, "type") {
            Some("checkbox") if field["options"].as_array().is_some_and(|o| !o.is_empty()) => json!(values),
            Some("checkbox" | "consent") => json!(matches!(values[0].as_str(), "true" | "on" | "1")),
            _ => json!(values[0]),
        };
        answers.insert(name.to_owned(), answer);
    }
    let mut input = json!({ "answers": answers, "revision": entries.get("_revision").map_or("", |v| &v[0]) });
    if let Some(key) = entries.get("_request") {
        input["idempotencyKey"] = json!(key[0]);
    }
    input
}

pub async fn submit(platform: &madops_base::Platform, request: &madops_base::front::Incoming, id: &str, api: &str, live: &Value, hosts: &Value) -> madops_base::front::Answer {
    use madops_base::front::{Reply, routes::FrontHandle};
    use axum::http::HeaderValue;
    let mut reply = Reply::default();
    reply.header("cache-control", "no-store");
    reply.header("x-content-type-options", "nosniff");
    let origin = request.header("origin").unwrap_or_default();
    let Some(page) = crate::url::parse(&origin).filter(|u| u.origin == origin && matches!(u.protocol.as_str(), "http:" | "https:")) else { return reply.empty(403) };
    let Some(target) = text_of(hosts, &page.host).and_then(|url| destination(&page.host, url)) else { return reply.empty(403) };
    let target = text_of(&live["after"], "url").and_then(|to| Url::parse(&target).ok()?.join(to).ok()).map_or(target, |url| url.to_string());
    if !request.header("content-type").is_some_and(|v| v.split(';').next().unwrap_or("").trim().eq_ignore_ascii_case("application/x-www-form-urlencoded")) {
        return reply.empty(415);
    }
    reply.header("access-control-allow-origin", origin.clone());
    reply.header("vary", "Origin");
    let enhanced = request.header("accept").as_deref() == Some("application/json");
    let hosted = format!("{}{}", request.url.origin().ascii_serialization(), request.url.path());
    let finish = |mut reply: Reply, url: &str| {
        if enhanced {
            reply.json(200, &json!({ "redirect": url }))
        } else {
            reply.header("location", url);
            reply.empty(303)
        }
    };
    if continuation(live, platform.seams.find::<dyn Turnstile>().is_some()).is_some() {
        return finish(reply, &hosted);
    }
    let body = request.body.as_deref().unwrap_or_default();
    if body.len() > 1_048_576 { return reply.empty(413); }
    let mut input = posted(live, body);
    input["formId"] = json!(id);
    let source = request.header("referer").filter(|v| v.len() <= 2000 && crate::url::parse(v).is_some_and(|u| u.origin == origin)).unwrap_or_else(|| format!("{origin}/"));
    input["pageUrl"] = json!(source);
    if input["idempotencyKey"].as_str().is_none_or(str::is_empty) {
        let cookies = request.header("cookie").unwrap_or_default();
        let visitor = cookies.split(';').find_map(|part| part.trim().strip_prefix("__Secure-madops-form="))
            .filter(|v| v.len() == 36 && v.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'));
        let token = visitor.map(str::to_owned).unwrap_or_else(madops_base::ids::new_id);
        if visitor.is_none() {
            reply.header("set-cookie", format!("__Secure-madops-form={token}; Path={}; Max-Age=86400; Secure; HttpOnly; SameSite=None", request.url.path()));
        }
        let digest = device_hash(&stringify(&json!([token, source, input["revision"], input["answers"]])));
        input["idempotencyKey"] = json!(format!("html:{digest}"));
    }
    let Some(front) = FrontHandle::of(&platform.seams).front() else { return reply.empty(503) };
    let mut call = request.clone();
    let Ok(url) = Url::parse(&format!("{api}/sites/forms/submit")) else { return reply.empty(503) };
    let Ok(host) = HeaderValue::from_str(url.host_str().unwrap_or_default()) else { return reply.empty(503) };
    call.url = url;
    for key in ["authorization", "cookie", "operation-id", "approval-id", "content-length", "x-forwarded-host", "forwarded"] {
        call.headers.remove(key);
    }
    call.headers.insert("host", host);
    call.headers.insert("content-type", HeaderValue::from_static("application/json"));
    call.body = Some(stringify(&input).into_bytes().into());
    let response = front.api(call).await;
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 1_048_576).await.unwrap_or_default();
    let result: Value = serde_json::from_slice(&bytes).unwrap_or_default();
    match result["data"]["status"].as_str() {
        Some("saved" | "spam" | "awaiting-confirmation") => finish(reply, &target),
        Some(_) => finish(reply, &hosted),
        None if enhanced => reply.json(status, &json!({ "error": result["error"] })),
        None => {
            let message = result["error"]["fields"][0]["message"].as_str().or_else(|| result["error"]["message"].as_str()).unwrap_or("Could not send this Form. Please try again.");
            reply.body(status, Some("text/plain; charset=utf-8"), message.as_bytes().to_vec())
        }
    }
}
