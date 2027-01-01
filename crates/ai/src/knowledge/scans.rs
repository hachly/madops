// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use madops_base::context::{CallResult, Caller, Ctx, OutsideAgain, OutsideOptions};
use madops_base::error::{Error, ErrorCode};
use madops_base::pricing::say_whole_cost;
use madops_base::record::invalid;
use madops_base::shared::js::trim as js_trim;
use serde_json::{Value, json};

use crate::knowledge::store::knowledge_feature;
use crate::files::is_office;
use crate::ports::ModelFile;
use crate::state::ai_of;
use crate::tools::gateway::GATEWAY_TOOL;

pub const MOST_SCANNED: usize = 100;
const AT_ONCE: usize = 20;

const OFFICE_WITHIN_MS: i64 = 150_000;

pub struct Scanned {
    pub path: String,
    pub file: ModelFile,
    pub pages: Option<Vec<usize>>,
}

type Pages = BTreeMap<usize, String>;

impl Scanned {
    fn office(&self) -> bool {
        is_office(&self.file.content_type)
    }

    fn reader(&self) -> &'static str {
        if self.office() { "text" } else { "transcribe" }
    }

    fn requests(&self) -> i64 {
        if self.office() { 1 } else { self.pages.as_ref().map_or(MOST_SCANNED, Vec::len).div_ceil(AT_ONCE) as i64 }
    }
}

async fn read_pages(tools: &Caller, feature: &str, model: &str, file: &ModelFile, pages: &[usize]) -> Result<Pages, Error> {
    let office = is_office(&file.content_type);
    let which = if office {
        "in the attached file, page by page, or sheet by sheet with each sheet's name first".to_owned()
    } else {
        format!("on these pages of the attached file: {}", pages.iter().map(usize::to_string).collect::<Vec<_>>().join(", "))
    };
    let ask = format!(
        "Write out all the words {which}. Keep them exactly as they are, in their own language, with each table row on one line and its cells separated by \" | \". For a picture without words, say in one sentence what it shows. A blank page has an empty text; leave out a page the file does not have. Add nothing of your own."
    );
    let page = json!({ "type": "object", "properties": { "page": { "type": "integer" }, "text": { "type": "string" } }, "required": ["page", "text"], "additionalProperties": false });
    let schema = json!({ "type": "object", "properties": { "pages": { "type": "array", "items": page } }, "required": ["pages"], "additionalProperties": false });
    let mut request = json!({ "feature": feature, "model": model, "thinking": "low", "messages": [{ "role": "user", "content": ask }], "files": [file], "responseSchema": schema });
    if office {
        request["timeoutMs"] = json!(OFFICE_WITHIN_MS);
    }
    let data = match tools.call(GATEWAY_TOOL, request).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) => return Err(error.into()),
    };
    let said: Value = serde_json::from_str(data["reply"]["text"].as_str().unwrap_or_default()).unwrap_or_default();
    Ok(said["pages"].as_array().into_iter().flatten().filter_map(|p| Some((p["page"].as_u64()? as usize, js_trim(p["text"].as_str()?).to_owned()))).filter(|(page, _)| office || pages.contains(page)).collect())
}

async fn read_scan(tools: &Caller, feature: &str, model: &str, scan: &Scanned) -> Result<Pages, Error> {
    if scan.office() {
        return read_pages(tools, feature, model, &scan.file, &[]).await;
    }
    let mut out = Pages::new();
    if let Some(pages) = &scan.pages {
        for pages in pages.chunks(AT_ONCE) {
            out.extend(read_pages(tools, feature, model, &scan.file, pages).await?);
        }
        return Ok(out);
    }
    while out.len() < MOST_SCANNED {
        let next: Vec<usize> = (out.len() + 1..=out.len() + AT_ONCE).collect();
        let more = read_pages(tools, feature, model, &scan.file, &next).await?;
        let last = more.len() < AT_ONCE;
        out.extend(more);
        if last {
            break;
        }
    }
    Ok(out)
}

pub async fn say_reading_cost(ctx: &Ctx, scans: &[Scanned]) -> Result<(), Error> {
    let gateway = &ai_of(ctx)?.gateway;
    let mut requests = Vec::new();
    for scan in scans {
        requests.push((gateway.token_item(ctx, &gateway.model(scan.reader())).await?, scan.requests()));
    }
    say_whole_cost(ctx, &requests, "AI reading the files".to_owned()).await
}

fn unread(scan: &Scanned, error: Error) -> Error {
    let name = scan.file.name.as_deref().unwrap_or("The file");
    match error.as_tool().map(|refused| &refused.code) {
        Some(ErrorCode::InvalidInput) if !scan.office() => invalid(&scan.path, &format!("{name} could not be read. Add it as a new PDF, or type its text in.")).into(),
        Some(ErrorCode::InvalidInput | ErrorCode::Internal) if scan.office() => {
            invalid(&scan.path, &format!("The AI did not get through {name}, so it was not added. If it holds a long list, save that as CSV and add it as a table; otherwise split the file, or save it as a PDF.")).into()
        }
        _ => error,
    }
}

async fn read_all(tools: &Caller, feature: &str, models: &[String], scans: &[Scanned]) -> Result<Vec<Pages>, Error> {
    let mut out = Vec::new();
    for (scan, model) in scans.iter().zip(models) {
        out.push(read_scan(tools, feature, model, scan).await.map_err(|error| unread(scan, error))?);
    }
    Ok(out)
}

pub async fn read_scans(ctx: &Ctx, scans: Vec<Scanned>) -> Result<Vec<Pages>, Error> {
    let Some(last) = scans.last() else { return Ok(Vec::new()) };
    let pages: usize = scans.iter().map(|scan| scan.pages.as_ref().map_or(1, Vec::len)).sum();
    if pages > MOST_SCANNED {
        return Err(invalid(&last.path, &format!("These files have {pages} scanned pages together, and a knowledge base reads {MOST_SCANNED} at a time. Add them a few at a time.")).into());
    }
    let feature = knowledge_feature(ctx, None).await?;
    let gateway = &ai_of(ctx)?.gateway;
    let models: Vec<String> = scans.iter().map(|scan| gateway.model(scan.reader())).collect();
    if ctx.not_by_a_person() {
        return read_all(&ctx.tools(), &feature, &models, &scans).await;
    }
    let read = ctx
        .services
        .outside(
            Box::new(move |tools| Box::pin(async move { Ok(json!(read_all(&tools, &feature, &models, &scans).await?)) })),
            Some(OutsideOptions { limit_seconds: Some(300), again: Ok(OutsideAgain::KeptAnswers) }),
        )
        .await?;
    Ok(serde_json::from_value(read)?)
}
