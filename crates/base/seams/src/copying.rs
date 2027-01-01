// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub(crate) mod digest;

use std::any::{Any, TypeId};
use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::sync::{Arc, LazyLock, Mutex, PoisonError, RwLock};

use async_trait::async_trait;
use madops_base_core::context::{Caller, CheckFor, CheckedFor, Ctx, NestedCallOptions};
use madops_base_core::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base_core::json::{JsonObject, js_cmp, stringify};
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
    CustomValue,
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
            Self::CustomValue => "custom-value",
        }
    }
}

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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<String>,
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

pub fn banner_print(definition: &JsonObject) -> Option<String> {
    definition.get("site")?.get("banner").filter(|b| !b.is_null()).map(|b| digest::sha256_hex(&canonical(b)))
}

pub fn without_banner(definition: &JsonObject) -> JsonObject {
    let mut out = definition.clone();
    if let Some(site) = out.get_mut("site").and_then(Value::as_object_mut) {
        site.shift_remove("banner");
    }
    out
}

pub fn fingerprint(name: &str, definition: &JsonObject) -> String {
    let mut whole = JsonObject::new();
    whole.insert("name".into(), Value::String(name.to_owned()));
    let mut definition = without_banner(definition);
    for variant in definition.get_mut("variants").and_then(Value::as_array_mut).into_iter().flatten().filter_map(Value::as_object_mut) {
        variant.shift_remove("key");
    }
    whole.insert("definition".into(), Value::Object(definition));
    digest::sha256_hex(&canonical(&Value::Object(whole)))
}

pub fn copy_print(kind: &str, definition: &JsonObject) -> Option<String> {
    let found = setup_kind(kind)?;
    if !found.tells_copies(definition) {
        return None;
    }
    let work: JsonObject = without_banner(definition).into_iter().filter(|(key, _)| key.as_str() != "name").collect();
    let mut whole = JsonObject::new();
    whole.insert("kind".into(), Value::String(kind.to_owned()));
    whole.insert("work".into(), Value::Object(work));
    Some(digest::sha256_hex(&canonical(&Value::Object(whole))))
}

pub fn part_prints(definition: &JsonObject) -> BTreeMap<String, String> {
    definition.iter().map(|(key, value)| (key.clone(), digest::sha256_hex(&canonical(value)))).collect()
}

static ID: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new("[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}").expect("id pattern"));

fn find_ids(value: &Value, key: &str, named: &mut Vec<String>, carried: &mut Vec<String>) {
    match value {
        Value::String(text) => {
            let into = if key == "id" { carried } else { named };
            into.extend(ID.find_iter(text).map(|found| found.as_str().to_owned()));
        }
        Value::Array(items) => items.iter().for_each(|item| find_ids(item, key, named, carried)),
        Value::Object(map) => map.iter().for_each(|(key, item)| find_ids(item, key, named, carried)),
        _ => {}
    }
}

pub fn ids_in(definition: &JsonObject) -> Vec<String> {
    let (mut named, mut carried) = (Vec::new(), Vec::new());
    definition.iter().for_each(|(key, value)| find_ids(value, key, &mut named, &mut carried));
    let mut seen: HashSet<String> = carried.into_iter().collect();
    named.retain(|id| seen.insert(id.clone()));
    named
}

fn move_ids(value: &mut Value, ids: &BTreeMap<String, String>) {
    match value {
        Value::String(text) => {
            if let std::borrow::Cow::Owned(next) = ID.replace_all(text, |found: &regex::Captures| ids.get(&found[0]).cloned().unwrap_or_else(|| found[0].to_owned())) {
                *text = next;
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| move_ids(item, ids)),
        Value::Object(map) => map.values_mut().for_each(|item| move_ids(item, ids)),
        _ => {}
    }
}

pub const CUSTOM_VALUE_NAMES: &str = "customValues";

pub fn moved(definition: &JsonObject, ids: &BTreeMap<String, String>) -> JsonObject {
    let mut out = definition.clone();
    out.values_mut().for_each(|value| move_ids(value, ids));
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

pub fn is_forbidden(error: &SetupError) -> bool {
    matches!(error, SetupError::Failed(failed) if failed.error.code == ErrorCode::Forbidden)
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InPlace {
    Chosen,
    Unset,
    Same,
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
    async fn is_on(&self, _c: &SetupCaller, _id: &str) -> Result<Option<bool>, SetupError> {
        Ok(None)
    }
    async fn switched_off(&self, _c: &SetupCaller, _id: &str, _was_on: bool) -> Result<bool, SetupError> {
        Ok(false)
    }
    async fn switch_on(&self, _c: &SetupCaller, _id: &str) -> Result<(), SetupError> {
        Ok(())
    }
    async fn lacks(&self, _c: &SetupCaller, _name: &str, _definition: &JsonObject) -> Result<Vec<String>, SetupError> {
        Ok(Vec::new())
    }
    async fn taken(&self, _from: &SetupCaller, exported: Exported) -> Result<Exported, SetupError> {
        Ok(exported)
    }
    fn carried(&self, _definition: &mut JsonObject) {}
    fn sends_to(&self, _definition: &JsonObject) -> Vec<String> {
        Vec::new()
    }
    async fn portable(&self, _from: &SetupCaller, definition: JsonObject) -> Result<JsonObject, SetupError> {
        Ok(definition)
    }
    async fn fitted(&self, _c: &SetupCaller, definition: &JsonObject) -> Result<(JsonObject, Vec<String>), SetupError> {
        Ok((definition.clone(), Vec::new()))
    }
    async fn in_place(&self, _c: &SetupCaller, _id: &str, _wanted: &JsonObject) -> Result<InPlace, SetupError> {
        Ok(InPlace::Chosen)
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
    fn untold(&self, _current: &JsonObject, _wanted: &JsonObject) -> JsonObject {
        JsonObject::new()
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

#[async_trait]
pub trait ProtectedSetup: Send + Sync {
    async fn placed(&self, account_id: &str, sub_account_id: &str) -> Result<HashSet<String>, Error>;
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
