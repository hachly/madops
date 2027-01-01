// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod clean;
mod email;
mod fill;
mod fonts;
mod image;
mod pdf;
mod print;
mod render;
mod sandbox;
mod transcript;

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::Module;
use madops_base::error::Error;
use madops_base::json::stringify;
use madops_base::seams::Seams;
use madops_base::seams::declared::sites::{WebPage, require_site_drawing};
use madops_base::seams::pages::{
    BuiltPage, Document, EmailOptions, Kind, PageOptions, PageRenderer, PrintOptions, RenderError, RenderSandbox, RenderedEmail, RenderedPdf, RenderedTranscript,
    SandboxRefusal, TranscriptJob, TranscriptOptions, register_page_renderer,
};
use madops_base::shared::{html_text::email_text, js::len16};
use serde_json::{Value, json};

pub use sandbox::create_sandbox;

struct Renderer {
    seams: Seams,
    shared: Arc<dyn RenderSandbox>,
}

#[async_trait]
impl PageRenderer for Renderer {
    fn shared_sandbox(&self) -> Arc<dyn RenderSandbox> {
        self.shared.clone()
    }

    async fn render_pdf(&self, document: &Document, options: PrintOptions) -> Result<RenderedPdf, RenderError> {
        render::render_pdf(document, options, self.shared.clone()).await
    }

    async fn render_transcript(&self, job: &TranscriptJob, options: TranscriptOptions) -> Result<RenderedTranscript, RenderError> {
        let sandbox = options.sandbox.unwrap_or_else(|| self.shared_sandbox());
        let limits = sandbox.limits();
        sandbox::submit(sandbox.as_ref(), options.owner, |permit| async move {
            let job = job.clone();
            permit
                .blocking(move || {
                    let definition = transcript::definition(&job);
                    let (bytes, pages) = pdf::draw(definition, &job.saved_at, limits, |current, count| Ok((Value::Null, transcript::footer(&job, current, count))))?;
                    if pages > job.max_pages {
                        return Err(SandboxRefusal::new(format!("The PDF runs to {pages} pages, past the limit of {} pages.", job.max_pages)).into());
                    }
                    render::check_pdf(&bytes, pages, None, limits)?;
                    Ok(RenderedTranscript { bytes, pages })
                })
                .await
        })
        .await
    }

    async fn build_page(&self, document: &Document, options: PageOptions) -> Result<BuiltPage, RenderError> {
        let mut warnings = Vec::new();
        let body = fill::fill_body(Kind::Web, &document.body, &options.tokens, options.fill.as_ref(), "document", &mut warnings)?;
        let page = WebPage { title: options.title, body, tokens: options.tokens };
        let sandbox = options.sandbox.unwrap_or_else(|| self.shared_sandbox());
        sandbox::submit(sandbox.as_ref(), options.owner, |_| async {
            let drawing = require_site_drawing(&self.seams)?;
            let html = drawing.render_web_page(&page).await.map_err(|e| Error::other(format!("The render failed: {e}")))?;
            let limits = sandbox.limits();
            if html.len() as u64 * 6 + 11 > limits.output_bytes {
                sandbox::output_limit(limits, len16(&stringify(&json!({"html":html}))) as u64)?;
            }
            Ok(BuiltPage { html, warnings })
        })
        .await
    }

    async fn render_email(&self, document: &Document, options: EmailOptions) -> Result<RenderedEmail, RenderError> {
        sandbox::submit(self.shared.as_ref(), options.owner.clone(), |permit| async move {
            let document = document.clone();
            let limits = self.shared.limits();
            permit
                .blocking(move || {
                    let rendered = email::render(&document, &options)?;
                    if rendered.html.len() as u64 * 6 + 11 > limits.output_bytes {
                        sandbox::output_limit(limits, len16(&stringify(&json!(rendered.html))) as u64)?;
                    }
                    Ok(rendered)
                })
                .await
        })
        .await
    }

    fn clean_html(&self, html: &str) -> String {
        clean::clean_html(html)
    }
    fn clean_email_html(&self, html: &str) -> String {
        clean::clean_email_html(html)
    }
    fn html_text(&self, html: &str) -> String {
        email_text(html).unwrap_or_default()
    }
    fn printable(&self, text: &str) -> String {
        transcript::printable(text)
    }
}

pub fn module() -> Module {
    Module::new("pages").provide(|platform| {
        register_page_renderer(&platform.seams, Arc::new(Renderer { seams: platform.seams.clone(), shared: create_sandbox(None, None, None) }));
    })
}
