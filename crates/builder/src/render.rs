// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use base64::{Engine, engine::general_purpose::STANDARD};
use madops_base::context::Ctx;
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::identity::{
    crypto::{hmac_sha256, sha256_hex},
    jwt::b64url,
};
use madops_base::ids::new_id;
use madops_base::indexmap::IndexMap;
use madops_base::json::{JsonObject, iso_ms, js_cmp};
use madops_base::params;
use madops_base::record::country::place_language;
use madops_base::record::{EXAMPLE_ID, ID, Place, db_of, invalid, json_param, one, place_of, record_tool};
use madops_base::seams::pages::{
    self, EmailDevice, EmailMode, EmailOptions, FieldValue, Fill, FillSpot, Kind, PageOptions, PrintOptions, RenderError, RenderedEmail, RenderedPdf, STARTERS,
    starter,
};
use madops_base::seams::{Seams, declared::records::file_media};
use madops_base::shared::js;
use madops_base::tool::{Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::format::tokens_for;
use crate::projects::{page_names, refuse};
use crate::reader::{Reader, print_key, reader_for};
use crate::store;

const PREVIEW_MS: i64 = 15 * 60 * 1000;
const REUSE_MS: i64 = 10 * 60 * 1000;
const IMAGE_BYTES: usize = 10 * 1024 * 1024;

struct Target {
    id: String,
    kind: Kind,
    document: Value,
    name: String,
    styles: Value,
    saved_at: String,
    base: String,
}

pub fn words(kind: Kind) -> &'static str {
    match kind {
        Kind::Web => "a web page",
        Kind::Email => "an email",
        Kind::Print => "a print document",
    }
}

async fn target(ctx: &Ctx, place: &Place, input: &Value, expected: Option<Kind>, tool: &str) -> Result<Target, Error> {
    let db = db_of(ctx)?;
    let row = store::require(db, place, input["projectId"].as_str().unwrap_or_default(), false).await?;
    let kind: Kind = serde_json::from_value(row.value("kind"))?;
    if let Some(wanted) = expected
        && wanted != kind
    {
        return Err(invalid("projectId", format!("This project is {}, not {}, so {tool} does not render it.", words(kind), words(wanted))).into());
    }
    let id = row.string("id");
    let saved = match input["version"].as_i64() {
        Some(version) => store::version(db, place, &row, version).await?,
        None => row,
    };
    let pages = saved.value("pages");
    let pages = pages.as_array().map(Vec::as_slice).unwrap_or_default();
    let path = input["page"].as_str();
    let Some((at, page)) = pages.iter().enumerate().find(|(_, p)| path.is_none_or(|name| p["path"] == name)) else {
        return Err(invalid("page", format!("This project has no page \"{}\". Its pages are: {}.", path.unwrap_or_default(), page_names(pages))).into());
    };
    Ok(Target {
        id,
        kind,
        document: page["document"].clone(),
        name: saved.string("name"),
        styles: saved.value("styles"),
        saved_at: saved.string("saved_at"),
        base: format!("pages.{at}.document"),
    })
}

async fn media_image(seams: &Seams, src: &str) -> Result<Option<String>, Error> {
    let Some(media) = file_media(seams) else { return Ok(None) };
    let Some(response) = media.media(src).await? else { return Ok(None) };
    if response.status != 200 || response.body.len() > IMAGE_BYTES {
        return Ok(None);
    }
    let mime = js::trim(response.header("content-type").unwrap_or_default().split(';').next().unwrap_or_default()).to_lowercase();
    if mime != "image/png" && mime != "image/jpeg" {
        return Ok(None);
    }
    Ok(Some(format!("data:{mime};base64,{}", STANDARD.encode(&response.body))))
}

fn email_starter(id: &str) -> Result<Target, Error> {
    let Some(found) = starter(id).filter(|s| s.kind == Kind::Email) else {
        let names = STARTERS.iter().filter(|s| s.kind == Kind::Email).map(|s| s.id.as_str()).collect::<Vec<_>>().join(", ");
        return Err(invalid("starter", format!("There is no ready email layout \"{id}\". The email layouts are: {names}.")).into());
    };
    Ok(Target {
        id: String::new(),
        kind: Kind::Email,
        document: json!(found.document),
        name: found.name.clone(),
        styles: json!({"tokens": {}}),
        saved_at: String::new(),
        base: "starter.document".into(),
    })
}

async fn email_of(ctx: &Ctx, place: &Place, t: &Target, input: &Value) -> Result<RenderedEmail, Error> {
    let reader = reader_for(ctx, place, &t.document, input, false).await?;
    let tokens = tokens_for(ctx, &t.styles).await?;
    let options = EmailOptions {
        tokens,
        fill: Arc::new(reader),
        owner: Some(place.sub_account_id.clone()),
        title: Some(t.name.clone()),
        base: Some(t.base.clone()),
        preview: None,
        mode: input.get("mode").map(|v| if v == "dark" { EmailMode::Dark } else { EmailMode::Light }),
        device: input.get("device").map(|v| if v == "mobile" { EmailDevice::Mobile } else { EmailDevice::Desktop }),
    };
    Ok(pages::render_email(&ctx.services.seams(), &serde_json::from_value(t.document.clone())?, options).await?)
}

pub async fn web_options(ctx: &Ctx, place: &Place, source: &Value, title: String, styles: &Value, input: Option<&Value>) -> Result<PageOptions, Error> {
    let reader = reader_for(ctx, place, source, input.unwrap_or(&Value::Null), input.is_none()).await?;
    let tokens = tokens_for(ctx, styles).await?;
    let sandbox = pages::shared_sandbox(&ctx.services.seams())?;
    Ok(PageOptions { title, tokens, fill: Arc::new(reader), sandbox: Some(sandbox), owner: Some(place.sub_account_id.clone()) })
}

pub async fn web_page(ctx: &Ctx, document: Value, options: PageOptions) -> Result<String, RenderError> {
    let doc = serde_json::from_value(document).map_err(Error::from)?;
    Ok(pages::build_page(&ctx.services.seams(), &doc, options).await?.html)
}

#[derive(Default)]
struct Captured {
    fields: IndexMap<String, FieldValue>,
    unknown: HashSet<String>,
    values: HashMap<String, String>,
}

impl Captured {
    fn keep(&mut self, path: &str, value: Option<&str>) {
        if let Some(value) = value.filter(|s| !s.is_empty()) {
            let key = js::to_lower(js::trim(path));
            if !key.starts_with("data.") {
                self.values.insert(key, value.to_owned());
            }
        }
    }
}

struct PrintFill {
    reader: Reader,
    captured: Mutex<Captured>,
}

impl Fill for PrintFill {
    fn value(&self, field: &str, spot: &FillSpot) -> Option<String> {
        let words = self.reader.value(field, &FillSpot::default());
        let value = self.reader.value(field, spot);
        let mut captured = self.captured.lock().unwrap();
        captured.keep(field, words.as_deref());
        if value != words && !js::to_lower(js::trim(field)).starts_with("data.") {
            captured.keep(&print_key(field, spot), value.as_deref());
        }
        value
    }

    fn known(&self, field: &str) -> bool {
        self.reader.known(field)
    }
}

impl PrintFill {
    fn field(&self, path: &str) -> Option<FieldValue> {
        let found = self.reader.field(path);
        let mut captured = self.captured.lock().unwrap();
        if !self.reader.known(path) {
            captured.unknown.insert(path.to_owned());
        }
        if let Some(field) = &found {
            captured.fields.entry(path.to_owned()).or_insert_with(|| field.clone());
            captured.keep(path, Some(&field.value));
        }
        found
    }
}

async fn pdf_of(ctx: &Ctx, place: &Place, t: &Target, input: &Value) -> Result<(RenderedPdf, Captured), Error> {
    let reader = reader_for(ctx, place, &t.document, input, false).await?;
    let tokens = tokens_for(ctx, &t.styles).await?;
    let fill = Arc::new(PrintFill { reader, captured: Mutex::default() });
    let fields = fill.clone();
    let seams = ctx.services.seams();
    let media = seams.clone();
    let options = PrintOptions {
        title: input["title"].as_str().unwrap_or(&t.name).to_owned(),
        language: place_language(db_of(ctx)?, place).await?,
        saved_at: Some(t.saved_at.clone()),
        tokens,
        fill: fill.clone(),
        data: Some(input["data"].as_object().cloned().unwrap_or_default()),
        base: Some(t.base.clone()),
        field: Some(Arc::new(move |path| {
            let found = fields.field(&path);
            Box::pin(async move { Ok(found) })
        })),
        image: Some(Arc::new(move |src| {
            let media = media.clone();
            Box::pin(async move { media_image(&media, &src).await })
        })),
        sandbox: Some(pages::shared_sandbox(&seams)?),
        max_pages: None,
        owner: Some(place.sub_account_id.clone()),
    };
    let out = pages::render_pdf(&seams, &serde_json::from_value(t.document.clone())?, options).await.map_err(|error| match error {
        RenderError::Refusal(r) => Error::from(invalid("projectId", r.message)),
        RenderError::Failed(e) => e,
    })?;
    let captured = std::mem::take(&mut *fill.captured.lock().unwrap());
    Ok((out, captured))
}

async fn email(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let t = match (input.get("projectId"), input["starter"].as_str()) {
        (Some(_), Some(_)) => return Err(invalid("starter", "Name a project (projectId) or a ready email layout (starter), not both.").into()),
        (None, Some(id)) => email_starter(id)?,
        (None, None) => {
            return Err(
                invalid("projectId", "Name the email project to render (projectId), or a ready email layout (starter, from builder.starters.list).").into()
            );
        }
        (Some(_), None) => target(&ctx, &place, &input, Some(Kind::Email), "builder.emails.render").await?,
    };
    let out = email_of(&ctx, &place, &t, &input).await?;
    Ok(json!({"html":out.html, "text":out.text, "warnings":out.warnings}))
}

async fn pdf(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let mut t = target(&ctx, &place, &input, Some(Kind::Print), "builder.pdfs.render").await?;
    if let Some(document) = input.get("document") {
        refuse(pages::check_document(&serde_json::from_value(document.clone())?, "document", Some(Kind::Print))?)?;
        t.document = document.clone();
        t.base = "document".into();
    }
    let (out, captured) = pdf_of(&ctx, &place, &t, &input).await?;
    let fields: Vec<_> = captured.fields.into_iter().map(|(path, f)| json!({"path":path, "label":f.label,"value":f.value})).collect();
    let mut unknown: Vec<_> = captured.unknown.into_iter().collect();
    unknown.sort_by(|a, b| js_cmp(a, b));
    let mut values: Vec<_> = captured.values.into_iter().collect();
    values.sort_by(|(a, _), (b, _)| js_cmp(a, b));
    let values: JsonObject = values.into_iter().map(|(k, v)| (k, Value::String(v))).collect();
    Ok(json!({"pdfBase64":STANDARD.encode(out.bytes), "pages":out.pages, "warnings":out.warnings, "fields":fields, "unknownFields":unknown, "values":values}))
}

pub struct Previews {
    pub origin: String,
    pub key: [u8; 32],
    pub clock: madops_base::clock::SharedClock,
}

impl Previews {
    fn token(&self, id: &str) -> String {
        b64url(&hmac_sha256(&self.key, id.as_bytes()))
    }

    fn link(&self, token: &str, expires: &str) -> Value {
        json!({"url":format!("{}/p/{token}", self.origin), "expiresAt":expires})
    }
}

async fn preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let t = target(&ctx, &place, &input, None, "builder.previews.create").await?;
    let html = "text/html; charset=utf-8";
    let (body, content_type) = match t.kind {
        Kind::Print => (pdf_of(&ctx, &place, &t, &input).await?.0.bytes, "application/pdf"),
        Kind::Email => (email_of(&ctx, &place, &t, &input).await?.html.into_bytes(), html),
        Kind::Web => {
            let options = web_options(&ctx, &place, &t.document, t.name, &t.styles, Some(&input)).await?;
            (web_page(&ctx, t.document, options).await?.into_bytes(), html)
        }
    };
    let p = &ctx.tenant.principal;
    let principal = format!("{}:{}", p.kind.as_str(), p.id);
    let body_hash = madops_base::identity::crypto::hex(&Sha256::new().chain_update(content_type).chain_update(b"\n").chain_update(&body).finalize());
    let previews = ctx.services.seams().get::<Previews>()?;
    let reuse = one(
        db,
        "SELECT id, expires_at FROM builder_previews WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND body_hash = $4 AND principal = $5
           AND expires_at > $6 ORDER BY expires_at DESC LIMIT 1",
        params![&place.sub_account_id, &place.account_id, &t.id, &body_hash, &principal, iso_ms(ctx.now() + REUSE_MS)],
    )
    .await?;
    if let Some(reuse) = reuse {
        return Ok(previews.link(&previews.token(&reuse.string("id")), &reuse.string("expires_at")));
    }
    let id = new_id();
    let token = previews.token(&id);
    let expires = iso_ms(ctx.now() + PREVIEW_MS);
    let link = previews.link(&token, &expires);
    ctx.keep(Box::new(move |tx| Box::pin(async move {
        tx.query(
          "INSERT INTO builder_previews (sub_account_id, account_id, id, token_hash, project_id, principal, body_hash, content_type, body, expires_at, created_at)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
          params![place.sub_account_id, place.account_id, id, sha256_hex(&token), t.id, principal, body_hash, content_type, Param::bytea(&body), expires, iso_ms(previews.clock.now())],
        ).await?;
        Ok(())
    })));
    Ok(link)
}

pub fn tools() -> Vec<Tool> {
    const VIEW: Permission = Permission { module: "builder", action: RoleAction::View };
    let page = z::string().optional();
    let version = z::coerce_number().int().positive().optional();
    let values = z::record(z::string(), z::string());
    let records = z::object([("contact", ID.clone().optional()), ("company", ID.clone().optional()), ("opportunity", ID.clone().optional())]);
    let warnings = z::array(z::object([("code", z::string()), ("message", z::string()), ("path", z::string().nullable())]));
    let fields = z::array(z::object([("path", z::string()), ("label", z::string()), ("value", z::string())]));
    vec![
        record_tool(Tool {
            name: "builder.emails.render",
            title: "Render an email",
            description: "Renders an email project (the draft, or a version) to one HTML email for every main mail app (table layout, inline styles, a width that adapts to phones, a dark-mode version, classic Outlook's markup) and its plain-text part; or, with starter in place of projectId, a ready email layout (builder.starters.list with kind email) as it looks in this Sub-account's Brand, before any project is made from it. Merge fields take a Contact's values (contactId) or the values given, else their fallbacks; a field the caller's Role hides shows its fallback. Unknown fields come back as warnings.",
            input: z::object([
                ("projectId", ID.clone().optional()),
                ("starter", z::string().trim().min(1).max(100).optional()),
                ("page", page.clone()),
                ("version", version.clone()),
                ("contactId", ID.clone().optional()),
                ("values", json_param(values.clone()).optional()),
            ]),
            output: z::object([("html", z::string()), ("text", z::string()), ("warnings", warnings.clone())]),
            includes: vec!["phone-numbers.list"],
            permission: VIEW,
            examples: vec![json!({"projectId":EXAMPLE_ID}), json!({"starter":"newsletter"})],
            handler: handler(email),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "builder.pdfs.render",
            title: "Render a print document to PDF",
            description: "Renders a print project (the draft, or a version) to a paged PDF in the render sandbox: headers and footers on every page, line items (data.lines) across pages, totals (data.totals), Record fields of the Records named as the caller sees them, answered too with their readable labels and values (fields), and any field the page names that does not exist (unknownFields). Images come only from the media library or the request (a data: URL); any other is left out with a warning. A render past 500 pages is refused naming the limit.",
            input: z::object([
                ("projectId", ID.clone()),
                ("page", page.clone()),
                ("version", version.clone()),
                ("document", json_param(pages::document_schema()).optional().describe("Another print document to render in the project's look, in place of its page.")),
                ("records", json_param(records).optional()),
                ("values", json_param(values.clone()).optional()),
                ("data", json_param(pages::print_data_schema()).optional()),
                ("title", z::string().trim().min(1).max(255).optional()),
            ]),
            output: z::object([
                ("pdfBase64", z::string()),
                ("pages", z::number().int().positive()),
                ("warnings", warnings),
                ("fields", fields),
                ("unknownFields", z::array(z::string())),
                ("values", values),
            ]),
            includes: vec!["phone-numbers.list"],
            permission: VIEW,
            examples: vec![json!({"projectId":EXAMPLE_ID})],
            handler: handler(pdf),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "builder.previews.create",
            title: "Preview a project",
            description: "Makes a link that shows a project (the draft, or a version) for 15 minutes on the preview domain, which shares no cookies with the app: an email or web page as HTML, on desktop or mobile, light or dark, with a Contact's data; a print document as a PDF. Previews run no scripts and are never indexed.",
            input: z::object([
                ("projectId", ID.clone()),
                ("page", page),
                ("version", version),
                ("contactId", ID.clone().optional()),
                ("device", z::enumeration(&["desktop", "mobile"]).default("desktop")),
                ("mode", z::enumeration(&["light", "dark"]).default("light")),
            ]),
            output: z::object([("url", z::url()), ("expiresAt", z::bounded_instant())]),
            includes: vec!["phone-numbers.list"],
            permission: VIEW,
            examples: vec![json!({"projectId":EXAMPLE_ID,"device":"mobile","mode":"dark"})],
            handler: handler(preview),
            ..Tool::default()
        }),
    ]
}
