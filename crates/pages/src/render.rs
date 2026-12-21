// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use futures::future::BoxFuture;
use madops_base::error::Error;
use madops_base::js::js_keys;
use madops_base::json::{js_number, stringify};
use madops_base::seams::declared::sites::Filled;
use madops_base::seams::pages::{
    Document, Kind, PDF_MAX_PAGES, PrintOptions, RenderError, RenderSandbox, RenderedPdf, SandboxLimits, SandboxRefusal, Tokens, Warning,
};
use madops_base::shared::js::{len16, trim};
use serde_json::{Value, json};

use crate::{fill::fill_body, image, pdf, print, sandbox};

pub(crate) struct PrintJob {
    pub body: Vec<Filled>,
    pub data: Value,
    pub tokens: Tokens,
    pub title: String,
    pub saved_at: String,
    pub max_pages: u32,
}

struct Resolve<'a> {
    options: &'a PrintOptions,
    warnings: Vec<Warning>,
    bytes: u64,
}

fn text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(value) => value.as_f64().map(js_number).unwrap_or_default(),
        None => String::new(),
    }
}

impl Resolve<'_> {
    fn charge(&mut self, src: &str) -> bool {
        if image::printable(src)
            && let Some(decoded) = image::decoded_size(src)
        {
            self.bytes = self.bytes.saturating_add(decoded).saturating_add(len16(src) as u64);
            return true;
        }
        false
    }

    fn warn(&mut self, message: String, path: String) {
        self.warnings.push(Warning { code: "image-left-out".into(), message, path: Some(path) });
    }

    async fn image(&mut self, src: &str, path: String) -> Result<Option<String>, Error> {
        let inline = src.starts_with("data:");
        let bytes = if inline {
            Some(src.to_owned())
        } else if (src.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("http://")) || src.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("https://")))
            && let Some(image) = &self.options.image
        {
            image(src.to_owned()).await?
        } else {
            None
        };
        let shown = if inline { "an image given in the document" } else { src };
        let reason = match &bytes {
            None => "is not in the media library",
            Some(data) if !image::printable(data) => "is not a PNG or JPEG",
            Some(data) if !self.charge(data) => "is damaged or is not a PNG or JPEG",
            _ => return Ok(bytes),
        };
        self.warn(format!("The image at {shown} {reason}, so it is left out."), path);
        Ok(None)
    }

    fn prose<'a>(&'a mut self, mut node: Value, path: String) -> BoxFuture<'a, Result<Option<Value>, Error>> {
        Box::pin(async move {
            if node["type"] == "image" {
                let src = trim(node["attrs"]["src"].as_str().unwrap_or(""));
                let Some(image) = self.image(src, path).await? else { return Ok(None) };
                node["attrs"]["src"] = Value::String(image);
            } else if node["content"].is_array()
                && let Value::Array(children) = node["content"].take()
            {
                let mut out = Vec::new();
                for (i, child) in children.into_iter().enumerate() {
                    if let Some(item) = self.prose(child, format!("{path}.content.{i}")).await? {
                        out.push(item);
                    }
                }
                node["content"] = Value::Array(out);
            }
            Ok(Some(node))
        })
    }

    fn walk<'a>(&'a mut self, body: Vec<Filled>) -> BoxFuture<'a, Result<Vec<Filled>, Error>> {
        Box::pin(async move {
            let mut out = Vec::with_capacity(body.len());
            for mut c in body {
                c.children = self.walk(c.children).await?;
                match c.type_.as_str() {
                    "field" => {
                        let path = trim(&text(c.props.get("path"))).to_owned();
                        let found = if !path.is_empty()
                            && let Some(field) = &self.options.field
                        {
                            field(path.clone()).await?
                        } else {
                            None
                        };
                        let label = trim(&text(c.props.get("label"))).to_owned();
                        c.props.clear();
                        c.props.insert("path".into(), Value::String(path));
                        if let Some(field) = found {
                            c.props.insert("label".into(), Value::String(if label.is_empty() { field.label } else { label }));
                            c.props.insert("value".into(), Value::String(field.value));
                        }
                    }
                    "image" => {
                        let Some(src) = self.image(trim(&text(c.props.get("src"))), format!("{}.props.src", c.path)).await? else { continue };
                        c.props.insert("src".into(), Value::String(src));
                    }
                    "prose" => {
                        if let Some(doc) = c.props.get_mut("doc") {
                            *doc = self.prose(doc.take(), format!("{}.props.doc.doc", c.path)).await?.unwrap_or_default();
                        }
                    }
                    _ => {}
                }
                out.push(c);
            }
            Ok(out)
        })
    }

    fn data(&mut self, data: &mut Value) {
        for key in ["fields", "signatures"] {
            let Some(items) = data.get_mut(key).and_then(Value::as_object_mut) else { continue };
            for name in js_keys(items).into_iter().cloned().collect::<Vec<_>>() {
                let Some(entry) = items.get_mut(&name).and_then(Value::as_object_mut) else { continue };
                if let Some(value) = entry.get("image").and_then(Value::as_str)
                    && !self.charge(value)
                {
                    let subject = if key == "fields" { format!("picture in field {name}") } else { format!("drawn signature of {name}") };
                    self.warn(format!("The {subject} is damaged or is not a PNG or JPEG, so it is left out."), format!("data.{key}.{name}.image"));
                    entry.shift_remove("image");
                    if key == "signatures" {
                        entry.retain(|k, _| matches!(k.as_str(), "text" | "at"));
                    }
                }
            }
        }
    }
}

fn without_images(body: &mut Vec<Filled>) -> bool {
    fn prune(n: &mut Value) {
        if let Some(kids) = n.get_mut("content").and_then(Value::as_array_mut) {
            kids.retain(|k| k["type"] != "image");
            kids.iter_mut().for_each(prune);
        }
    }
    let before = body.len();
    body.retain(|c| c.type_ != "image");
    let mut found = body.len() != before;
    for c in body {
        if c.type_ == "prose"
            && let Some(doc) = c.props.get_mut("doc")
            && stringify(doc).contains("\"image\"")
        {
            found = true;
            prune(doc);
        }
        found |= without_images(&mut c.children);
    }
    found
}

pub(crate) fn check_pdf(bytes: &[u8], pages: u32, images: Option<bool>, limits: SandboxLimits) -> Result<(), RenderError> {
    let mut result = json!({"pdf":"","pages":pages});
    if let Some(left_out) = images {
        result["imagesLeftOut"] = Value::Bool(left_out);
    }
    sandbox::output_limit(limits, len16(&stringify(&result)) as u64 + 4 * (bytes.len() as u64).div_ceil(3))
}

fn render(mut job: PrintJob, limits: SandboxLimits, mut warnings: Vec<Warning>) -> Result<RenderedPdf, RenderError> {
    let at = print::pages_at_least(&job.body);
    if at > job.max_pages {
        return Err(SandboxRefusal::new(format!("The document runs to at least {at} pages, past the limit of {} pages.", job.max_pages)).into());
    }
    let draw = |job: &PrintJob| {
        let definition = print::definition(&job.body, &job.title, &job.tokens, &job.data, 1, 1, limits.memory_mb)?;
        pdf::draw(definition, &job.saved_at, limits, |current, count| print::repeat(&job.body, &job.title, &job.tokens, &job.data, current, count, limits.memory_mb))
    };
    let (bytes, pages, left_out) = match draw(&job) {
        Ok((bytes, pages)) => (bytes, pages, false),
        Err(RenderError::Failed(_)) if without_images(&mut job.body) => {
            let (bytes, pages) = draw(&job)?;
            (bytes, pages, true)
        }
        Err(e) => return Err(e),
    };
    if pages > job.max_pages {
        return Err(SandboxRefusal::new(format!("The document runs to {pages} pages, past the limit of {} pages.", job.max_pages)).into());
    }
    check_pdf(&bytes, pages, Some(left_out), limits)?;
    if left_out {
        warnings.push(Warning { code: "image-left-out".into(), message: "An image is damaged, so the document is printed without its images.".into(), path: None });
    }
    Ok(RenderedPdf { bytes, pages, warnings })
}

pub(crate) async fn render_pdf(document: &Document, mut options: PrintOptions, shared: Arc<dyn RenderSandbox>) -> Result<RenderedPdf, RenderError> {
    let mut warnings = Vec::new();
    let filled = fill_body(Kind::Print, &document.body, &options.tokens, options.fill.as_ref(), options.base.as_deref().unwrap_or("document"), &mut warnings)?;
    let mut data = Value::Object(options.data.take().unwrap_or_default());
    let sandbox = options.sandbox.take().unwrap_or(shared);
    let limits = sandbox.limits();
    let mut resolve = Resolve { options: &options, warnings, bytes: 0 };
    let body = resolve.walk(filled).await?;
    resolve.data(&mut data);
    let length = len16(&stringify(&serde_json::to_value(&body).map_err(Error::from)?)) + len16(&stringify(&data));
    let budget = resolve.bytes.saturating_add(length as u64);
    if budget > limits.memory_mb.saturating_mul(1048576) {
        return Err(SandboxRefusal::new(format!(
            "The document's images decode to {} MB, past the memory limit of {} MB.",
            budget.div_ceil(1048576),
            limits.memory_mb
        ))
        .into());
    }
    let warnings = resolve.warnings;
    let job = PrintJob {
        body,
        data,
        title: options.title,
        tokens: options.tokens,
        saved_at: options.saved_at.unwrap_or_else(|| "2026-01-01T00:00:00.000Z".into()),
        max_pages: options.max_pages.unwrap_or(PDF_MAX_PAGES),
    };
    sandbox::submit(sandbox.as_ref(), options.owner, |permit| permit.blocking(move || render(job, limits, warnings))).await
}
