// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::db::{CONFLICT, DbError, NO_CONNECTION};
use crate::tool::{CostEstimate, SensitiveKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidInput,
    Unauthenticated,
    Forbidden,
    ApprovalRequired,
    ClosedToSurface,
    NotFound,
    UnknownTool,
    OperationConflict,
    OperationInProgress,
    QuotaExceeded,
    Internal,
}

impl ErrorCode {
    pub fn status(self) -> u16 {
        match self {
            Self::InvalidInput => 400,
            Self::Unauthenticated => 401,
            Self::Forbidden | Self::ApprovalRequired | Self::ClosedToSurface => 403,
            Self::NotFound | Self::UnknownTool => 404,
            Self::OperationConflict | Self::OperationInProgress => 409,
            Self::QuotaExceeded => 429,
            Self::Internal => 500,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidInput => "invalid_input",
            Self::Unauthenticated => "unauthenticated",
            Self::Forbidden => "forbidden",
            Self::ApprovalRequired => "approval_required",
            Self::ClosedToSurface => "closed_to_surface",
            Self::NotFound => "not_found",
            Self::UnknownTool => "unknown_tool",
            Self::OperationConflict => "operation_conflict",
            Self::OperationInProgress => "operation_in_progress",
            Self::QuotaExceeded => "quota_exceeded",
            Self::Internal => "internal",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldProblem {
    pub path: String,
    pub message: String,
}

impl FieldProblem {
    pub fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self { path: path.into(), message: message.into() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum AccountStanding {
    AccountSuspended { why: String },
    ServiceUnavailable,
    AccountClosed,
    SubAccountPaused,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRef {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<crate::tool::SensitiveKind>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoppedOutside {
    pub tool: String,
    pub never: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitsFor {
    pub kind: String,
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "OutsideToolError", into = "OutsideToolError")]
pub struct ToolError {
    pub code: ErrorCode,
    pub reason: Option<String>,
    pub message: String,
    pub fields: Option<Vec<FieldProblem>>,
    pub suggestions: Option<Vec<String>>,
    pub next: Option<String>,
    pub approval: Option<ApprovalRef>,
    pub retry_after_seconds: Option<u64>,
    pub retry_after_exact: Option<serde_json::Number>,
    pub stopped_outside: Option<StoppedOutside>,
    pub not_delivered: bool,
    pub sent_already: bool,
    pub waits_for: Option<WaitsFor>,
    pub setup: Option<bool>,
    pub standing: Option<AccountStanding>,
    pub problems: Option<Vec<Value>>,
}

impl ToolError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            reason: None,
            message: message.into(),
            fields: None,
            suggestions: None,
            next: None,
            approval: None,
            retry_after_seconds: None,
            retry_after_exact: None,
            stopped_outside: None,
            not_delivered: false,
            sent_already: false,
            waits_for: None,
            setup: None,
            standing: None,
            problems: None,
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidInput, message)
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Forbidden, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Internal, message)
    }

    pub fn wallet_refused(reason: impl Into<String>, message: impl Into<String>) -> Self {
        let reason = reason.into();
        let reason = if reason == "agency_wallet_empty" { "wallet_empty".to_owned() } else { reason };
        Self { reason: Some(reason), ..Self::new(ErrorCode::QuotaExceeded, message) }
    }

    pub fn not_delivered(mut self) -> Self {
        self.not_delivered = true;
        self
    }

    pub fn sent_already(mut self) -> Self {
        self.sent_already = true;
        self
    }

    pub fn with_fields(mut self, fields: Vec<FieldProblem>) -> Self {
        self.fields = Some(fields);
        self
    }

    pub fn with_field(self, path: impl Into<String>, message: impl Into<String>) -> Self {
        self.with_fields(vec![FieldProblem::new(path, message)])
    }

    pub fn with_retry_after_seconds(self, seconds: f64) -> OutsideToolError {
        let mut error = OutsideToolError::from(self);
        error.retry_after_seconds = crate::json::num(seconds).as_number().cloned();
        error
    }

    pub fn retry_after_seconds(&self) -> Option<f64> {
        self.retry_after_seconds.map(|n| n as f64).or_else(|| self.retry_after_exact.as_ref()?.as_f64())
    }

    pub fn with_next(mut self, next: impl Into<String>) -> Self {
        self.next = Some(next.into());
        self
    }

    pub fn with_suggestions(mut self, suggestions: Vec<String>) -> Self {
        self.suggestions = Some(suggestions);
        self
    }

    pub fn status(&self) -> u16 {
        self.code.status()
    }

    pub fn body(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    pub fn setup_problem(mut self) -> Self {
        self.setup = Some(true);
        self
    }
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutsideToolError {
    code: ErrorCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fields: Option<Vec<FieldProblem>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    suggestions: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    approval: Option<ApprovalRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retry_after_seconds: Option<serde_json::Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stopped_outside: Option<StoppedOutside>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    waits_for: Option<WaitsFor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    setup: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    standing: Option<AccountStanding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    problems: Option<Vec<Value>>,
}

impl OutsideToolError {
    pub fn retry_after_seconds(&self) -> Option<f64> {
        self.retry_after_seconds.as_ref()?.as_f64()
    }

    pub fn status(&self) -> u16 {
        self.code.status()
    }

    pub fn body(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

impl From<ToolError> for OutsideToolError {
    fn from(error: ToolError) -> Self {
        Self {
            code: error.code,
            reason: error.reason,
            message: error.message,
            fields: error.fields,
            suggestions: error.suggestions,
            next: error.next,
            approval: error.approval,
            retry_after_seconds: error.retry_after_seconds.map(Into::into).or(error.retry_after_exact),
            stopped_outside: error.stopped_outside,
            waits_for: error.waits_for,
            setup: error.setup,
            standing: error.standing,
            problems: error.problems,
        }
    }
}

impl From<OutsideToolError> for ToolError {
    fn from(error: OutsideToolError) -> Self {
        let retry_after_seconds = error.retry_after_seconds.as_ref().and_then(serde_json::Number::as_u64);
        Self {
            code: error.code,
            reason: error.reason,
            message: error.message,
            fields: error.fields,
            suggestions: error.suggestions,
            next: error.next,
            approval: error.approval,
            retry_after_seconds,
            retry_after_exact: error.retry_after_seconds.filter(|_| retry_after_seconds.is_none()),
            not_delivered: false,
            sent_already: false,
            stopped_outside: error.stopped_outside,
            waits_for: error.waits_for,
            setup: error.setup,
            standing: error.standing,
            problems: error.problems,
        }
    }
}

impl From<OutsideToolError> for Error {
    fn from(error: OutsideToolError) -> Self {
        Self::Tool(error.into())
    }
}

impl std::fmt::Display for OutsideToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

pub const SIGNED_OUT: &str = "You are not signed in, or your session ended. Sign in again.";

pub fn unauthenticated() -> ToolError {
    ToolError::new(ErrorCode::Unauthenticated, SIGNED_OUT)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyEnded {
    Revoked,
    Expired,
    Unknown,
    SubAccount,
}

pub const NO_SUCH_SUB_ACCOUNT: &str = "No Sub-account you can use here has the id in Sub-Account-Id. Check the id.";

pub fn key_ended(why: KeyEnded) -> ToolError {
    ToolError::new(
        ErrorCode::Unauthenticated,
        match why {
            KeyEnded::Revoked => "This API key was revoked. Make a new key in Settings, API keys.",
            KeyEnded::Expired => "This API key expired. Make a new key in Settings, API keys.",
            KeyEnded::Unknown => "This API key does not work here. Check that all of it was copied, or make a new key in Settings, API keys.",
            KeyEnded::SubAccount => NO_SUCH_SUB_ACCOUNT,
        },
    )
}

const FIELDS_SAID: usize = 12;

pub fn fields_in_words(message: &str, all: &[FieldProblem]) -> Option<String> {
    let fields = &all[..all.len().min(FIELDS_SAID)];
    let name = |f: &FieldProblem| if f.path.is_empty() { "the input".to_owned() } else { f.path.clone() };
    let said: Vec<String> = fields.iter().filter(|f| f.message != message).map(|f| format!("{}: {}", name(f), f.message)).collect();
    let mut parts = Vec::new();
    if !said.is_empty() {
        parts.push(format!("Fields at fault: {}", said.join("; ")));
    } else if !fields.is_empty() {
        parts.push(format!("Field at fault: {}", fields.iter().map(name).collect::<Vec<_>>().join(", ")));
    }
    if all.len() > FIELDS_SAID {
        parts.push(format!("and {} more fields", all.len() - FIELDS_SAID));
    }
    if parts.is_empty() { None } else { Some(parts.join(" ")) }
}

#[derive(Clone, Debug)]
pub struct NeedsPerson {
    pub kind: SensitiveKind,
    pub message: String,
    pub count: Option<u64>,
    pub cost: Option<CostEstimate>,
    pub later: bool,
}

#[derive(Clone, Debug)]
pub enum Error {
    Tool(ToolError),
    NeedsPerson(NeedsPerson),
    CostKnown(CostEstimate),
    Db(DbError),
    Other(String),
}

impl Error {
    pub fn other(message: impl Into<String>) -> Self {
        Self::Other(message.into())
    }

    pub fn as_tool(&self) -> Option<&ToolError> {
        match self {
            Self::Tool(error) => Some(error),
            _ => None,
        }
    }

    pub fn pg_code(&self) -> Option<&str> {
        match self {
            Self::Db(error) => error.code(),
            _ => None,
        }
    }

    pub fn no_connection(&self) -> bool {
        self.pg_code() == Some(NO_CONNECTION)
    }

    pub fn conflict(&self) -> bool {
        matches!(self.pg_code(), Some("40P01" | CONFLICT))
    }

    pub fn waits_turn(&self) -> bool {
        matches!(self, Self::Db(error) if error.is_waiting_turn())
    }

    pub fn may_go_again(&self) -> Option<ToolError> {
        let message = if self.no_connection() || self.waits_turn() {
            "We are busier than usual and could not finish this. Send it again in a moment."
        } else if self.conflict() {
            "This call met another changing the same things at once and gave way. Send it again with the same operation id."
        } else {
            return None;
        };
        let mut error = ToolError::new(ErrorCode::OperationInProgress, message);
        error.retry_after_seconds = Some(1);
        Some(error)
    }

    pub fn in_progress(&self) -> bool {
        self.may_go_again().is_some() || self.as_tool().is_some_and(|error| error.code == ErrorCode::OperationInProgress)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Tool(error) => write!(f, "{}", error.message),
            Self::NeedsPerson(needs) => write!(f, "{}", needs.message),
            Self::CostKnown(cost) => write!(f, "{}", cost.description),
            Self::Db(error) => write!(f, "{error}"),
            Self::Other(message) => f.write_str(message),
        }
    }
}

impl From<ToolError> for Error {
    fn from(error: ToolError) -> Self {
        Self::Tool(error)
    }
}

impl From<DbError> for Error {
    fn from(error: DbError) -> Self {
        Self::Db(error)
    }
}

impl From<NeedsPerson> for Error {
    fn from(needs: NeedsPerson) -> Self {
        Self::NeedsPerson(needs)
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Other(error.to_string())
    }
}
