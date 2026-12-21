// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::seams::Seams;
use serde_json::{Map, Value, json};

use crate::feeds::FeedReader;

pub const MAX_CHOSEN_LOCATIONS: usize = 25;
pub const WEEKDAYS: [&str; 7] = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];

#[derive(Clone, Debug)]
pub struct Thrown {
    pub name: String,
    pub class: String,
    pub message: String,
    pub fields: Map<String, Value>,
}

impl Thrown {
    pub fn error(message: impl Into<String>) -> Self {
        Self { name: "Error".into(), class: "Error".into(), message: message.into(), fields: Map::new() }
    }

    pub fn is(&self, name: &str) -> bool {
        self.name == name || self.class == name
    }

    pub fn to_json(&self) -> Value {
        let mut out = self.fields.clone();
        out.insert("name".into(), json!(self.name));
        out.insert("class".into(), json!(self.class));
        out.insert("message".into(), json!(self.message));
        Value::Object(out)
    }

    pub fn from_json(value: &Value) -> Self {
        let mut fields = value.as_object().cloned().unwrap_or_default();
        let take = |fields: &mut Map<String, Value>, key: &str| fields.remove(key).and_then(|v| v.as_str().map(str::to_owned));
        let name = take(&mut fields, "name").unwrap_or_else(|| "Error".into());
        let class = take(&mut fields, "class").unwrap_or_else(|| name.clone());
        let message = take(&mut fields, "message").unwrap_or_default();
        Self { name, class, message, fields }
    }
}

impl From<Thrown> for Error {
    fn from(thrown: Thrown) -> Self {
        if thrown.is("ToolError")
            && let Some(Value::String(code)) = thrown.fields.get("code")
        {
            return crate::objects::tool_error(code, thrown.message).into();
        }
        Error::other(thrown.message)
    }
}

impl From<Error> for Thrown {
    fn from(error: Error) -> Self {
        match &error {
            Error::Tool(tool) => {
                let mut out = Thrown::error(tool.message.clone());
                out.name = "ToolError".into();
                out.class = "ToolError".into();
                out.fields.insert("code".into(), json!(tool.code.as_str()));
                out
            }
            _ => Thrown::error(error.to_string()),
        }
    }
}

/// One network, review site, ad network or listings service, as the TS object it stands for. Its facts are the object's
/// plain fields (name, label, kind, rules, ...) plus "methods": every function it has, nested ones dotted ("profile.get",
/// "signIn.authorize"). A call names the method and passes the TS positional arguments; trailing absent ones are left out.
#[async_trait]
pub trait Provider: Send + Sync {
    async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, Thrown>;
}

#[derive(Clone)]
pub struct Net {
    pub facts: Arc<Value>,
    pub port: Arc<dyn Provider>,
}

impl Net {
    pub fn new(facts: Value, port: Arc<dyn Provider>) -> Self {
        Self { facts: Arc::new(facts), port }
    }

    pub fn fact(&self, key: &str) -> &Value {
        self.facts.get(key).unwrap_or(&Value::Null)
    }

    pub fn str_fact(&self, key: &str) -> String {
        self.fact(key).as_str().unwrap_or_default().to_owned()
    }

    pub fn bool_fact(&self, key: &str) -> bool {
        self.fact(key).as_bool() == Some(true)
    }

    pub fn name(&self) -> String {
        self.str_fact("name")
    }

    pub fn label(&self) -> String {
        self.str_fact("label")
    }

    pub fn has(&self, method: &str) -> bool {
        self.fact("methods").as_array().is_some_and(|m| m.iter().any(|n| n.as_str() == Some(method)))
    }

    pub async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, Thrown> {
        self.port.call(method, args).await
    }

    pub async fn call_some(&self, method: &str, args: Vec<Option<Value>>) -> Result<Value, Thrown> {
        let mut args = args;
        while matches!(args.last(), Some(None)) {
            args.pop();
        }
        self.port.call(method, args.into_iter().map(|a| a.unwrap_or(Value::Null)).collect()).await
    }
}

#[async_trait]
pub trait NetList: Send + Sync {
    async fn offered(&self) -> Result<Vec<Net>, Error>;
    async fn get(&self, name: &str) -> Result<Option<Net>, Error> {
        Ok(self.offered().await?.into_iter().find(|n| n.name() == name))
    }
}

pub struct FixedNets(pub Vec<Net>);

#[async_trait]
impl NetList for FixedNets {
    async fn offered(&self) -> Result<Vec<Net>, Error> {
        Ok(self.0.clone())
    }
}

pub struct JoinedNets(pub Vec<Arc<dyn NetList>>);

#[async_trait]
impl NetList for JoinedNets {
    async fn offered(&self) -> Result<Vec<Net>, Error> {
        let mut out = Vec::new();
        for list in &self.0 {
            out.extend(list.offered().await?);
        }
        Ok(out)
    }

    async fn get(&self, name: &str) -> Result<Option<Net>, Error> {
        for list in &self.0 {
            if let Some(found) = list.get(name).await? {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }
}

#[async_trait]
pub trait SocialAvailability: Send + Sync {
    async fn on(&self) -> Result<Option<Vec<String>>, Error>;
    async fn known(&self) -> Result<Vec<Value>, Error>;
}

pub struct Networks {
    pub review_sites: Arc<dyn NetList>,
    pub social: Arc<dyn NetList>,
    pub social_availability: Option<Arc<dyn SocialAvailability>>,
    pub feeds: Arc<dyn FeedReader>,
    pub listings: Arc<dyn NetList>,
    pub ads: Arc<dyn NetList>,
}

pub fn put_networks(seams: &Seams, networks: Arc<Networks>) {
    seams.put::<Networks>(networks);
}

pub fn networks_in(seams: &Seams) -> Arc<Networks> {
    seams.find::<Networks>().unwrap_or_else(|| Arc::new(no_networks(seams)))
}

pub fn networks(ctx: &Ctx) -> Arc<Networks> {
    networks_in(&ctx.services.seams())
}

pub fn no_networks(seams: &Seams) -> Networks {
    Networks {
        review_sites: Arc::new(FixedNets(Vec::new())),
        social: Arc::new(FixedNets(Vec::new())),
        social_availability: None,
        feeds: crate::feeds::web_feeds(seams.clone()),
        listings: Arc::new(FixedNets(Vec::new())),
        ads: Arc::new(FixedNets(Vec::new())),
    }
}

pub fn ok_false(reason: impl Into<String>) -> Value {
    json!({ "ok": false, "reason": reason.into() })
}

pub fn is_ok(answer: &Value) -> bool {
    answer.get("ok").and_then(Value::as_bool) == Some(true)
}

pub fn reason_of(answer: &Value) -> String {
    answer.get("reason").and_then(Value::as_str).unwrap_or_default().to_owned()
}
