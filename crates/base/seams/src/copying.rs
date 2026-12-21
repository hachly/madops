// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub(crate) mod digest;

use std::any::{Any, TypeId};
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, LazyLock, Mutex, PoisonError, RwLock};

use async_trait::async_trait;
use madops_base_core::context::{Caller, CheckFor, CheckedFor, Ctx, NestedCallOptions};
use madops_base_core::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base_core::json::{JsonObject, js_cmp, js_ordered, stringify};
use madops_base_core::tool::SensitiveKind;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::OnceCell;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BindingKind {
    PhoneNumber,
    PaymentAccount,
    User,
    ChannelAccount,
    CalendarConnection,
    SendingDomain,
}

impl BindingKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PhoneNumber => "phone-number",
            Self::PaymentAccount => "payment-account",
            Self::User => "user",
            Self::ChannelAccount => "channel-account",
            Self::CalendarConnection => "calendar-connection",
            Self::SendingDomain => "sending-domain",
        }
    }
}

pub const BINDING_KINDS: [BindingKind; 6] =
    [BindingKind::PhoneNumber, BindingKind::PaymentAccount, BindingKind::User, BindingKind::ChannelAccount, BindingKind::CalendarConnection, BindingKind::SendingDomain];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BindingNeed {
    pub kind: BindingKind,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ref {
    pub kind: String,
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Exported {
    pub kind: String,
    pub source_id: String,
    pub name: String,
    pub definition: JsonObject,
    pub refs: Vec<Ref>,
    pub bindings: Vec<BindingNeed>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listed {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Made {
    pub id: String,
    pub enabled: bool,
    pub parts: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warnings: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Placement {
    pub ids: BTreeMap<String, String>,
    pub bound: BTreeMap<String, String>,
    pub parts: BTreeMap<String, String>,
    pub live: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TouchedChange {
    pub record_kind: String,
    pub record_id: String,
    pub fields: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub path: String,
    pub description: String,
}

pub fn id_key(kind: &str, id: &str) -> String {
    format!("{kind}:{id}")
}

pub static NOT_COPYABLE: [(&str, &str); 10] = [
    ("phone-number", "Phone numbers cannot be linked or copied: a number belongs to one Sub-account and its carrier registration. Each Sub-account chooses its own number as a binding."),
    ("payment-account", "Payment accounts cannot be linked or copied: they hold a provider connection and credentials. Each Sub-account chooses its own as a binding."),
    ("sending-domain", "Sending domains cannot be linked or copied: a domain is verified for one sender. Each Sub-account chooses its own as a binding."),
    ("channel-account", "Channel accounts cannot be linked or copied: they hold a provider connection. Each Sub-account chooses its own as a binding."),
    ("calendar-connection", "Connected calendars cannot be linked or copied: they hold a person's credentials. Each Sub-account chooses its own as a binding."),
    ("user", "Users cannot be linked or copied: a person signs in to one Account. Each Sub-account chooses its own Users as bindings."),
    ("contact", "Contacts cannot be linked or copied: they are customer Records, not setup."),
    ("record", "Records cannot be linked or copied: they are customer data, not setup."),
    ("conversation", "Conversations cannot be linked or copied: they are customer data, not setup."),
    ("member", "Members cannot be linked or copied: they are people with their own sign-in."),
];

pub static NOT_YET_COPYABLE: [(&str, &str); 6] = [
    ("certificate", "A certificate design copies with the course that issues it (memberships.courses.export carries its template and print layout): choose that course instead."),
    ("whatsapp-template", "A WhatsApp template is approved by Meta for one WhatsApp account, so each Sub-account submits its own (whatsapp-templates.submit); a copy would need that approval again."),
    ("social-post", "A social post is scheduled to the Sub-account's connected social accounts; its content copies as a Campaign template (campaign-template), and queues and feeds wait for social.queues.copy."),
    ("contact-view", "Contact detail views and saved views have no tools to copy them yet."),
    ("folder", "Folders copy with what they hold (a snippet's or a custom object field's folder by its name); folders of workflows, projects and media wait for their modules' copy tools."),
    ("section-template", "Saved sections of the builder have no tools of their own yet; a site copies its sections in its files."),
];

pub fn not_copyable(kind: &str) -> Option<&'static str> {
    NOT_COPYABLE.iter().find(|(k, _)| *k == kind).map(|(_, why)| *why)
}

pub fn not_yet_copyable(kind: &str) -> Option<&'static str> {
    NOT_YET_COPYABLE.iter().find(|(k, _)| *k == kind).map(|(_, why)| *why)
}

pub const PERMISSION_KINDS: [&str; 1] = ["role"];

pub const COPY_AT_ACCOUNT_SCOPE: &str = "Copying into another Sub-account is done at Account scope (without a Sub-account), where both Sub-accounts are in reach.";

pub fn canonical(value: &Value) -> String {
    match value {
        Value::Array(items) => format!("[{}]", items.iter().map(canonical).collect::<Vec<_>>().join(",")),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| js_cmp(a, b));
            let parts: Vec<String> = keys.into_iter().map(|k| format!("{}:{}", stringify(&Value::String(k.clone())), canonical(&map[k]))).collect();
            format!("{{{}}}", parts.join(","))
        }
        other => stringify(other),
    }
}

pub fn stable_id(parts: &[&str]) -> String {
    let hex = digest::sha256_hex(&parts.join("\n"));
    let nibble = u8::from_str_radix(&hex[16..17], 16).unwrap_or(0);
    let variant = format!("{:x}", (nibble & 0x3) | 0x8);
    format!("{}-{}-8{}-{variant}{}-{}", &hex[0..8], &hex[8..12], &hex[13..16], &hex[17..20], &hex[20..32])
}

pub fn setting_id(sub_account_id: &str, key: &str) -> String {
    stable_id(&["setting", sub_account_id, key])
}

pub fn fingerprint(name: &str, definition: &JsonObject) -> String {
    let mut whole = JsonObject::new();
    whole.insert("name".into(), Value::String(name.to_owned()));
    whole.insert("definition".into(), Value::Object(definition.clone()));
    digest::sha256_hex(&canonical(&Value::Object(whole)))
}

pub fn copy_print(kind: &str, definition: &JsonObject) -> Option<String> {
    let found = setup_kind(kind)?;
    if !found.tells_copies(definition) {
        return None;
    }
    let work: JsonObject = definition.iter().filter(|(key, _)| key.as_str() != "name").map(|(k, v)| (k.clone(), v.clone())).collect();
    let mut whole = JsonObject::new();
    whole.insert("kind".into(), Value::String(kind.to_owned()));
    whole.insert("work".into(), Value::Object(work));
    Some(digest::sha256_hex(&canonical(&Value::Object(whole))))
}

pub fn part_prints(definition: &JsonObject) -> BTreeMap<String, String> {
    definition.iter().map(|(key, value)| (key.clone(), digest::sha256_hex(&canonical(value)))).collect()
}

const REF_FIELDS: [(&str, &str); 12] = [
    ("pipelineId", "pipeline"),
    ("calendarId", "calendar"),
    ("formId", "form"),
    ("surveyId", "form"),
    ("quizId", "form"),
    ("emailTemplateId", "email-template"),
    ("snippetId", "snippet"),
    ("linkId", "trigger-link"),
    ("agentId", "live-ai-agent"),
    ("liveAgentId", "live-ai-agent"),
    ("customValueId", "custom-value"),
    ("workflowIds", "workflow"),
];

fn walk(value: &Value, visit: &mut dyn FnMut(&str, &Value, &JsonObject, Option<&JsonObject>), holder: Option<&JsonObject>) {
    match value {
        Value::Array(items) => {
            for item in items {
                walk(item, visit, holder);
            }
        }
        Value::Object(map) => {
            for (key, item) in map {
                visit(key, item, map, holder);
                walk(item, visit, Some(map));
            }
        }
        _ => {}
    }
}

fn str_of(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str)
}

fn ref_kind_of(key: &str, owner: &JsonObject, holder: Option<&JsonObject>) -> Option<&'static str> {
    if key != "templateId" {
        return REF_FIELDS.iter().find(|(k, _)| *k == key).map(|(_, kind)| *kind);
    }
    if owner.get("kind").and_then(Value::as_str) == Some("send") {
        return (owner.get("channel").and_then(Value::as_str) == Some("email")).then_some("email-template");
    }
    let trigger = str_of(holder.and_then(|h| h.get("kind"))).unwrap_or("");
    if trigger.starts_with("email.") {
        return Some("email-template");
    }
    if trigger.starts_with("document.") {
        return Some("document-template");
    }
    None
}

fn ids_in(value: &Value) -> Vec<String> {
    match value {
        Value::String(id) => vec![id.clone()],
        Value::Array(items) => items.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        _ => Vec::new(),
    }
}

fn put_ref(out: &mut Vec<Ref>, found: Ref) {
    match out.iter_mut().find(|r| r.kind == found.kind && r.id == found.id) {
        Some(slot) => *slot = found,
        None => out.push(found),
    }
}

fn refs_in(definition: &Value) -> Vec<Ref> {
    let mut out: Vec<Ref> = Vec::new();
    let ordered = js_ordered(definition.clone());
    walk(
        &ordered,
        &mut |key, value, owner, holder| {
            if let Some(kind) = ref_kind_of(key, owner, holder) {
                for id in ids_in(value) {
                    put_ref(&mut out, Ref { kind: kind.to_owned(), id });
                }
            }
        },
        None,
    );
    out
}

pub fn refs_of(refs: &[Ref], definition: &JsonObject) -> Vec<Ref> {
    let mut out = refs_in(&Value::Object(definition.clone()));
    for found in refs {
        put_ref(&mut out, found.clone());
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct CallFailed {
    pub tool: String,
    pub error: ToolError,
}

impl std::fmt::Display for CallFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.tool, self.error.message)
    }
}

#[derive(Clone, Debug)]
pub enum SetupError {
    Failed(CallFailed),
    Error(Error),
}

impl From<Error> for SetupError {
    fn from(error: Error) -> Self {
        Self::Error(error)
    }
}

impl From<ToolError> for SetupError {
    fn from(error: ToolError) -> Self {
        Self::Error(Error::Tool(error))
    }
}

impl From<CallFailed> for SetupError {
    fn from(failed: CallFailed) -> Self {
        Self::Failed(failed)
    }
}

impl From<SetupError> for Error {
    fn from(error: SetupError) -> Self {
        match error {
            SetupError::Failed(failed) => Error::other(failed.to_string()),
            SetupError::Error(error) => error,
        }
    }
}

impl std::fmt::Display for SetupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Failed(failed) => failed.fmt(f),
            Self::Error(error) => error.fmt(f),
        }
    }
}

async fn answer(tools: &Caller, tool: &str, input: Value, options: NestedCallOptions) -> Result<Value, SetupError> {
    match tools.call_with(tool, input, options).await?.into_result() {
        Ok(data) => Ok(data),
        Err(error) if error.code == ErrorCode::ApprovalRequired => Err(SetupError::Error(Error::Tool(error))),
        Err(error) => Err(SetupError::Failed(CallFailed { tool: tool.to_owned(), error })),
    }
}

fn shaped<T: DeserializeOwned>(tool: &str, data: Value) -> Result<T, SetupError> {
    serde_json::from_value(data).map_err(|e| SetupError::Error(Error::other(format!("{tool} answered in an unexpected shape: {e}"))))
}

type CallerValues = BTreeMap<(String, TypeId), Arc<OnceCell<Arc<dyn Any + Send + Sync>>>>;

#[derive(Clone)]
pub struct SetupCaller {
    pub sub_account_id: String,
    tools: Caller,
    here: Option<String>,
    own_right: bool,
    key_prefix: String,
    values: Arc<Mutex<CallerValues>>,
}

impl SetupCaller {
    pub fn with_key_prefix(&self, prefix: &str) -> Self {
        Self { key_prefix: format!("{}{prefix}", self.key_prefix), ..self.clone() }
    }

    pub async fn local<T, F>(&self, init: impl FnOnce() -> F) -> Arc<T>
    where
        T: Send + Sync + 'static,
        F: Future<Output = T>,
    {
        let cell = {
            let mut values = self.values.lock().unwrap_or_else(PoisonError::into_inner);
            values.entry((self.sub_account_id.clone(), TypeId::of::<T>())).or_default().clone()
        };
        let value = cell.get_or_init(|| async { Arc::new(init().await) as Arc<dyn Any + Send + Sync> }).await;
        value.clone().downcast::<T>().expect("Caller value is keyed by its type")
    }

    pub async fn call_value(&self, tool: &str, input: Value, key: Option<&str>) -> Result<Value, SetupError> {
        let mut options = NestedCallOptions::default();
        if let Some(key) = key {
            options.key = Some(format!("{}:{}{key}", self.sub_account_id, self.key_prefix));
        }
        if self.here.as_deref() != Some(self.sub_account_id.as_str()) {
            options.sub_account_id = Some(self.sub_account_id.clone());
        }
        if self.own_right {
            options.own_right = true;
        }
        answer(&self.tools, tool, input, options).await
    }

    pub async fn call<T: DeserializeOwned>(&self, tool: &str, input: Value, key: Option<&str>) -> Result<T, SetupError> {
        shaped(tool, self.call_value(tool, input, key).await?)
    }
}

#[derive(Clone)]
pub struct HereCaller {
    tools: Caller,
}

impl HereCaller {
    pub async fn call_value(&self, tool: &str, input: Value, key: Option<&str>) -> Result<Value, SetupError> {
        let mut options = NestedCallOptions::default();
        options.key = key.map(str::to_owned);
        answer(&self.tools, tool, input, options).await
    }

    pub async fn call<T: DeserializeOwned>(&self, tool: &str, input: Value, key: Option<&str>) -> Result<T, SetupError> {
        shaped(tool, self.call_value(tool, input, key).await?)
    }
}

pub fn caller_in(ctx: &Ctx, sub_account_id: &str, own_right: bool) -> SetupCaller {
    SetupCaller { sub_account_id: sub_account_id.to_owned(), tools: ctx.tools(), here: ctx.tenant.sub_account_id.clone(), own_right, key_prefix: String::new(), values: Default::default() }
}

pub fn caller_here(ctx: &Ctx) -> HereCaller {
    HereCaller { tools: ctx.tools() }
}

const SOMETHING_WRONG: &str = "Something went wrong on our side.";

pub fn reason_of(error: &SetupError) -> String {
    match error {
        SetupError::Failed(failed) if failed.error.code == ErrorCode::UnknownTool => format!("{} is not available here yet, so this kind of item cannot be copied.", failed.tool),
        SetupError::Failed(failed) => failed.error.message.clone(),
        SetupError::Error(Error::Tool(error)) => error.message.clone(),
        SetupError::Error(_) => SOMETHING_WRONG.to_owned(),
    }
}

pub fn refusal_of(error: &SetupError) -> ToolError {
    match error {
        SetupError::Error(Error::Tool(error)) => error.clone(),
        SetupError::Failed(failed) => {
            let code = if matches!(failed.error.code, ErrorCode::Forbidden | ErrorCode::NotFound) { failed.error.code } else { ErrorCode::InvalidInput };
            ToolError::new(code, reason_of(error))
        }
        SetupError::Error(other) => ToolError::new(ErrorCode::InvalidInput, other.to_string()),
    }
}

pub fn is_missing_tool(error: &SetupError) -> bool {
    matches!(error, SetupError::Failed(failed) if failed.error.code == ErrorCode::UnknownTool)
}

static SWITCHED_OFF: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r" is switched off in this Sub-account\b").expect("switched-off pattern"));

pub fn is_switched_off(error: &SetupError) -> bool {
    matches!(error, SetupError::Failed(failed) if failed.error.code == ErrorCode::Forbidden && SWITCHED_OFF.is_match(&failed.error.message))
}

pub fn is_missing_object(error: &SetupError) -> bool {
    matches!(error, SetupError::Failed(failed) if failed.error.code == ErrorCode::NotFound)
}

pub struct CopyAsk<'a> {
    pub to: Option<&'a str>,
    pub from: Option<&'a str>,
    pub path: &'a str,
    pub as_tool: Option<&'a str>,
}

pub async fn copy_target(ctx: &Ctx, copy: CopyAsk<'_>) -> Result<Option<String>, Error> {
    let target = copy.to.or(copy.from);
    let here = ctx.tenant.sub_account_id.as_deref();
    let Some(target) = target else {
        if here.is_none() {
            return Ok(copy.from.map(str::to_owned));
        }
        return Err(ToolError::not_found("Not found.").into());
    };
    if Some(target) == here {
        return Ok(Some(target.to_owned()));
    }
    if !ctx.services.reaches(target).await? {
        return Err(ToolError::not_found("Not found.").into());
    }
    if here.is_some() {
        return Err(ToolError::invalid(COPY_AT_ACCOUNT_SCOPE).with_fields(vec![FieldProblem::new(copy.path, COPY_AT_ACCOUNT_SCOPE)]).into());
    }
    if let Some(tool) = copy.as_tool {
        copy_allowed_in(ctx, tool, target).await?;
    }
    Ok(Some(target.to_owned()))
}

pub async fn copy_allowed_in(ctx: &Ctx, tool: &str, sub_account_id: &str) -> Result<(), Error> {
    if ctx.tenant.sub_account_id.as_deref() == Some(sub_account_id) {
        return Ok(());
    }
    let decided = ctx.services.check_for(CheckFor { tool: Some(tool.to_owned()), sub_account_id: Some(Some(sub_account_id.to_owned())), ..CheckFor::default() }).await?;
    match decided {
        CheckedFor::Allow(_) => Ok(()),
        CheckedFor::Refused { reason, .. } => Err(ToolError::forbidden(reason).into()),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AsksPerson {
    pub kind: SensitiveKind,
    pub reason: String,
}

#[async_trait]
pub trait SetupKind: Send + Sync {
    fn kind(&self) -> &str;
    fn module(&self) -> &str;
    fn label(&self) -> &str;
    fn check(&self, definition: &Value) -> Option<String>;
    fn bindings_of(&self, definition: &JsonObject) -> Vec<BindingNeed>;
    async fn list(&self, c: &SetupCaller) -> Result<Vec<Listed>, SetupError>;
    async fn export(&self, c: &SetupCaller, id: &str) -> Result<Exported, SetupError>;
    async fn create(&self, c: &SetupCaller, name: &str, definition: &JsonObject, at: &Placement) -> Result<Made, SetupError>;
    async fn replace(&self, c: &SetupCaller, id: &str, name: &str, definition: &JsonObject, at: &Placement) -> Result<Made, SetupError>;
    async fn lacks(&self, _c: &SetupCaller, _name: &str, _definition: &JsonObject) -> Result<Vec<String>, SetupError> {
        Ok(Vec::new())
    }
    fn differences(&self, current: &JsonObject, wanted: &JsonObject) -> Vec<Change>;
    fn touched(&self, _sub_account_id: &str, _change: &TouchedChange) -> Vec<String> {
        Vec::new()
    }
    fn lands_on(&self, _sub_account_id: &str, _definition: &JsonObject) -> Option<String> {
        None
    }
    fn own_right(&self) -> bool {
        false
    }
    fn tells_copies_at_all(&self) -> bool {
        false
    }
    fn tells_copies(&self, _definition: &JsonObject) -> bool {
        false
    }
    fn part_overrides(&self) -> bool {
        false
    }
    fn card_only(&self) -> bool {
        false
    }
    fn card_type_of(&self, _definition: &JsonObject) -> Option<String> {
        None
    }
    fn needs_person(&self, _definition: &JsonObject) -> Option<AsksPerson> {
        None
    }
}

static SETUP_KINDS: RwLock<Vec<Arc<dyn SetupKind>>> = RwLock::new(Vec::new());

pub fn register_setup_kinds(kinds: Vec<Arc<dyn SetupKind>>) {
    let mut held = SETUP_KINDS.write().unwrap_or_else(PoisonError::into_inner);
    for kind in kinds {
        match held.iter().position(|k| k.kind() == kind.kind()) {
            Some(at) => held[at] = kind,
            None => held.push(kind),
        }
    }
}

pub fn setup_kinds() -> Vec<Arc<dyn SetupKind>> {
    SETUP_KINDS.read().unwrap_or_else(PoisonError::into_inner).clone()
}

pub fn setup_kind(kind: &str) -> Option<Arc<dyn SetupKind>> {
    SETUP_KINDS.read().unwrap_or_else(PoisonError::into_inner).iter().find(|k| k.kind() == kind).cloned()
}

pub fn objects_touched(sub_account_id: &str, changes: &[TouchedChange]) -> Vec<String> {
    let kinds = setup_kinds();
    let mut out: Vec<String> = Vec::new();
    let mut add = |id: String| {
        if !out.contains(&id) {
            out.push(id);
        }
    };
    for change in changes {
        add(change.record_id.clone());
        for kind in &kinds {
            for id in kind.touched(sub_account_id, change) {
                add(id);
            }
        }
    }
    out
}
