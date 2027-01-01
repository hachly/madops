// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use madops_base::error::Error;
use madops_base::seams::Seams;
use madops_base::seams::pages::{Document, Fill, FillSpot, PrintOptions, default_tokens, render_pdf};
use serde_json::{Value, json};

pub struct SignedAgreement {
    pub id: String,
    pub body: String,
    pub program_signature: String,
    pub program_signed: String,
    pub owner_signature: String,
    pub owner_signed: String,
    pub digest: String,
}

struct Texts(BTreeMap<String, String>);

impl Fill for Texts {
    fn value(&self, field: &str, _spot: &FillSpot) -> Option<String> {
        self.0.get(field).cloned()
    }

    fn known(&self, _field: &str) -> bool {
        true
    }
}

fn part(kind: &str, props: Value) -> Value {
    json!({ "type": kind, "props": props })
}

fn put(body: &mut Vec<Value>, texts: &mut BTreeMap<String, String>, kind: &str, mut props: Value, text: &str) {
    let key = format!("t{}", texts.len());
    props["text"] = json!(format!("{{{{{key}|}}}}"));
    texts.insert(key, text.to_owned());
    body.push(part(kind, props));
}

fn is_heading(block: &str) -> bool {
    let mut words = block.splitn(2, ' ');
    let number = words.next().unwrap_or_default();
    let rest = words.next().unwrap_or_default();
    !number.is_empty()
        && number.chars().all(|c| c.is_ascii_digit())
        && rest.chars().next().is_some_and(|c| !c.is_ascii_digit())
        && block.len() < 120
        && !block.contains('\n')
}

pub async fn signed_pdf(seams: &Seams, agreement: &SignedAgreement) -> Result<Vec<u8>, Error> {
    let mut texts = BTreeMap::new();
    let mut body = Vec::new();
    let blocks: Vec<&str> = agreement.body.split("\n\n").map(str::trim).filter(|b| !b.is_empty()).collect();
    let title = blocks.first().copied().unwrap_or("Agreement").to_owned();
    for (i, block) in blocks.iter().enumerate() {
        if i == 0 && block.len() < 120 && !block.contains('\n') {
            put(&mut body, &mut texts, "heading", json!({ "level": 1 }), block);
        } else if is_heading(block) {
            body.push(part("spacer", json!({ "height": 8 })));
            put(&mut body, &mut texts, "heading", json!({ "level": 3 }), block);
        } else {
            put(&mut body, &mut texts, "text", json!({}), block);
        }
    }
    body.push(part("spacer", json!({ "height": 16 })));
    put(&mut body, &mut texts, "heading", json!({ "level": 3 }), "Signatures");
    put(&mut body, &mut texts, "text", json!({}), &format!("For the Company: {} · {}", agreement.program_signature, agreement.program_signed));
    put(&mut body, &mut texts, "text", json!({}), &format!("For the Partner: {} · {}", agreement.owner_signature, agreement.owner_signed));
    put(&mut body, &mut texts, "text", json!({}), &format!("Reference {} · Fingerprint {}", agreement.id, agreement.digest));
    let footer = format!("{title} · {}", agreement.id);
    texts.insert("footer".to_owned(), footer);
    body.insert(0, json!({ "type": "page-footer", "props": {}, "children": [part("text", json!({ "text": "{{footer|}}", "align": "center" }))] }));
    let document: Document = serde_json::from_value(json!({
        "format": madops_base::seams::pages::FORMAT_VERSION,
        "kind": "print",
        "body": body,
    }))
    .map_err(|e| Error::other(e.to_string()))?;
    let rendered = render_pdf(
        seams,
        &document,
        PrintOptions {
            title,
            language: "en",
            saved_at: None,
            tokens: default_tokens(),
            fill: Arc::new(Texts(texts)),
            data: None,
            base: None,
            field: None,
            image: None,
            sandbox: None,
            max_pages: None,
            owner: None,
        },
    )
    .await
    .map_err(|e| Error::other(format!("{e:?}")))?;
    Ok(rendered.bytes)
}
