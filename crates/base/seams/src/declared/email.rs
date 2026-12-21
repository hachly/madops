// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::error::Error;
use madops_base_core::seams::Seams;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AwsAnswer {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AwsOutcome {
    Answered(AwsAnswer),
    NotWritten,
    Uncertain,
}

pub type MayWrite = Arc<dyn Fn() -> bool + Send + Sync>;

#[derive(Clone)]
pub struct AwsCall {
    pub host: String,
    pub method: String,
    pub path: String,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
    pub timeout_ms: u64,
    pub may_write: Option<MayWrite>,
}

#[async_trait]
pub trait AwsTransport: Send + Sync {
    async fn send(&self, call: AwsCall) -> AwsOutcome;
}

pub fn put_aws_transport(seams: &Seams, transport: Arc<dyn AwsTransport>) {
    seams.put::<dyn AwsTransport>(transport);
}

pub fn require_aws_transport(seams: &Seams) -> Result<Arc<dyn AwsTransport>, Error> {
    seams.find::<dyn AwsTransport>().ok_or_else(|| Error::other("No HTTPS transport is registered: the email crate provides it"))
}

pub fn xml_text(xml: &str, name: &str) -> Option<String> {
    use madops_base_shared::html_text::{HtmlNode, parse_xml, text_content};

    let nodes = parse_xml(xml);
    let mut pending = vec![nodes.iter()];
    while let Some(level) = pending.last_mut() {
        match level.next() {
            Some(HtmlNode::Element(element)) if element.name == name => {
                return Some(madops_base_shared::js::trim(&text_content(&element.children)).to_owned());
            }
            Some(HtmlNode::Element(element)) => pending.push(element.children.iter()),
            Some(_) => {}
            None => { pending.pop(); }
        }
    }
    None
}
