// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod format;
mod print;
mod prose;
mod starters;
mod tokens;
mod transcript;

use std::any::Any;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::error::Error;
use madops_base_core::json::JsonObject;
use madops_base_core::seams::Seams;
use madops_base_core::tool::BoxFuture;
use serde::{Deserialize, Serialize};

pub use format::{
    COMPONENT_SETS, Component, ComponentSpec, Document, EMAIL_SHOW, FORMAT_VERSION, KINDS, Kind, ListField, ListFieldType, MAX_COMPONENTS, MAX_DEPTH, Problem, PropRules, PropSpec, PropType, SECTION_ROLES,
    STYLE_TYPES, SUPPORTED_VERSIONS, TOKENS, check_document, check_styles, component_schema, component_set, component_spec, document_schema, kind_schema, prop_problem, style_safe, token_ref,
};
pub use print::{PDF_MAX_PAGES, certificate_schema, currency_schema, line_schema, money_schema, print_data_schema, signed_schema, totals_schema};
pub use prose::{FILL_KINDS, Fillable, PROSE_LIMITS, ProseLimits, filled_in_schema, fillables_in, map_prose_text, prose_problem};
pub use starters::{STARTERS, Starter, starter};
pub use tokens::{BrandColours, BrandTheme, Fill, FillSpot, NO_FILL, NoFill, Tokens, Warning, default_tokens, resolve_tokens};
pub use transcript::{TRANSCRIPT_TEXT_LIMIT, TranscriptDay, TranscriptEntry, TranscriptJob, TranscriptQuote, TranscriptSection};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SandboxRefusal {
    pub message: String,
}

impl SandboxRefusal {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into() }
    }
}

impl std::fmt::Display for SandboxRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SandboxRefusal {}

#[derive(Debug)]
pub enum RenderError {
    Refusal(SandboxRefusal),
    Failed(Error),
}

impl std::fmt::Display for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refusal(refusal) => refusal.fmt(f),
            Self::Failed(error) => error.fmt(f),
        }
    }
}

impl From<Error> for RenderError {
    fn from(error: Error) -> Self {
        Self::Failed(error)
    }
}

impl From<SandboxRefusal> for RenderError {
    fn from(refusal: SandboxRefusal) -> Self {
        Self::Refusal(refusal)
    }
}

impl From<RenderError> for Error {
    fn from(error: RenderError) -> Self {
        match error {
            RenderError::Refusal(refusal) => Error::other(refusal.message),
            RenderError::Failed(error) => error,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxLimits {
    pub time_ms: u64,
    pub memory_mb: u64,
    pub output_bytes: u64,
}

#[async_trait]
pub trait RenderSandbox: Send + Sync {
    fn limits(&self) -> SandboxLimits;
    async fn close(&self);
    fn as_any(&self) -> &dyn Any;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldValue {
    pub label: String,
    pub value: String,
}

pub type FieldLookup = Arc<dyn Fn(String) -> BoxFuture<Result<Option<FieldValue>, Error>> + Send + Sync>;
pub type ImageLookup = Arc<dyn Fn(String) -> BoxFuture<Result<Option<String>, Error>> + Send + Sync>;

#[derive(Clone)]
pub struct PrintOptions {
    pub title: String,
    pub saved_at: Option<String>,
    pub tokens: Tokens,
    pub fill: Arc<dyn Fill>,
    pub data: Option<JsonObject>,
    pub base: Option<String>,
    pub field: Option<FieldLookup>,
    pub image: Option<ImageLookup>,
    pub sandbox: Option<Arc<dyn RenderSandbox>>,
    pub max_pages: Option<u32>,
    pub owner: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderedPdf {
    pub bytes: Vec<u8>,
    pub pages: u32,
    pub warnings: Vec<Warning>,
}

#[derive(Clone, Default)]
pub struct TranscriptOptions {
    pub sandbox: Option<Arc<dyn RenderSandbox>>,
    pub owner: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderedTranscript {
    pub bytes: Vec<u8>,
    pub pages: u32,
}

#[derive(Clone)]
pub struct PageOptions {
    pub title: String,
    pub tokens: Tokens,
    pub fill: Arc<dyn Fill>,
    pub sandbox: Option<Arc<dyn RenderSandbox>>,
    pub owner: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuiltPage {
    pub html: String,
    pub warnings: Vec<Warning>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EmailMode {
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EmailDevice {
    Desktop,
    Mobile,
}

#[derive(Clone)]
pub struct EmailOptions {
    pub tokens: Tokens,
    pub fill: Arc<dyn Fill>,
    pub owner: Option<String>,
    pub title: Option<String>,
    pub preview: Option<String>,
    pub base: Option<String>,
    pub mode: Option<EmailMode>,
    pub device: Option<EmailDevice>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderedEmail {
    pub html: String,
    pub text: String,
    pub warnings: Vec<Warning>,
}

#[async_trait]
pub trait PageRenderer: Send + Sync {
    fn shared_sandbox(&self) -> Arc<dyn RenderSandbox>;
    async fn render_pdf(&self, document: &Document, options: PrintOptions) -> Result<RenderedPdf, RenderError>;
    async fn render_transcript(&self, job: &TranscriptJob, options: TranscriptOptions) -> Result<RenderedTranscript, RenderError>;
    async fn build_page(&self, document: &Document, options: PageOptions) -> Result<BuiltPage, RenderError>;
    async fn render_email(&self, document: &Document, options: EmailOptions) -> Result<RenderedEmail, RenderError>;
    fn clean_html(&self, html: &str) -> String;
    fn html_text(&self, html: &str) -> String;
    fn printable(&self, text: &str) -> String;
}

pub fn register_page_renderer(seams: &Seams, renderer: Arc<dyn PageRenderer>) {
    seams.put::<dyn PageRenderer>(renderer);
}

pub fn page_renderer(seams: &Seams) -> Result<Arc<dyn PageRenderer>, Error> {
    seams.find::<dyn PageRenderer>().ok_or_else(|| Error::other("No page renderer is registered: the pages crate provides it"))
}

pub fn shared_sandbox(seams: &Seams) -> Result<Arc<dyn RenderSandbox>, Error> {
    Ok(page_renderer(seams)?.shared_sandbox())
}

pub async fn render_pdf(seams: &Seams, document: &Document, options: PrintOptions) -> Result<RenderedPdf, RenderError> {
    page_renderer(seams)?.render_pdf(document, options).await
}

pub async fn render_transcript(seams: &Seams, job: &TranscriptJob, options: TranscriptOptions) -> Result<RenderedTranscript, RenderError> {
    page_renderer(seams)?.render_transcript(job, options).await
}

pub async fn build_page(seams: &Seams, document: &Document, options: PageOptions) -> Result<BuiltPage, RenderError> {
    page_renderer(seams)?.build_page(document, options).await
}

pub async fn render_email(seams: &Seams, document: &Document, options: EmailOptions) -> Result<RenderedEmail, RenderError> {
    page_renderer(seams)?.render_email(document, options).await
}

pub fn clean_html(seams: &Seams, html: &str) -> Result<String, Error> {
    Ok(page_renderer(seams)?.clean_html(html))
}

pub fn html_text(seams: &Seams, html: &str) -> Result<String, Error> {
    Ok(page_renderer(seams)?.html_text(html))
}

pub fn printable(seams: &Seams, text: &str) -> Result<String, Error> {
    Ok(page_renderer(seams)?.printable(text))
}
