// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base_core::error::Error;
use regex::Regex;
use serde::{Deserialize, Serialize};

use super::ReachError;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NetworkIssue {
    pub name: String,
    pub message: String,
    pub code: Option<String>,
    pub cause: Option<Box<NetworkIssue>>,
}

impl NetworkIssue {
    pub fn new(name: impl Into<String>, message: impl Into<String>) -> Self {
        Self { name: name.into(), message: message.into(), code: None, cause: None }
    }

    pub fn never_sent(&self) -> bool {
        static CONNECT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?-u)\bconnect (ECONNREFUSED|EHOSTUNREACH|ENETUNREACH|ETIMEDOUT|EPROTO)\b|\bgetaddrinfo (EAI_AGAIN|ENOTFOUND)\b").expect("connection error"));
        std::iter::successors(Some(self), |at| at.cause.as_deref()).take(4).any(|at| {
            matches!(at.code.as_deref(), Some("ECONNREFUSED" | "EHOSTUNREACH" | "ENETUNREACH" | "EAI_AGAIN" | "ENOTFOUND")) || CONNECT.is_match(&at.message)
        })
    }

    pub fn timed_out(&self) -> bool {
        static TIMEOUT: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)timed? ?out|abort").expect("timeout"));
        matches!(self.name.as_str(), "TimeoutError" | "AbortError") || TIMEOUT.is_match(&self.message)
    }
}

#[derive(Debug)]
pub enum ReachFailure {
    Reach(ReachError),
    Network(NetworkIssue),
}

impl ReachFailure {
    pub(super) fn refused(message: String) -> Self {
        Self::Reach(ReachError::refused(message))
    }

    pub fn into_issue(self) -> NetworkIssue {
        match self {
            Self::Reach(ReachError::Refused(error)) => NetworkIssue::new("Refused", error.message),
            Self::Reach(ReachError::Failed(error)) => NetworkIssue::new("Error", error.to_string()),
            Self::Network(issue) => issue,
        }
    }
}

impl From<NetworkIssue> for ReachFailure {
    fn from(issue: NetworkIssue) -> Self {
        Self::Network(issue)
    }
}

impl From<ReachError> for ReachFailure {
    fn from(error: ReachError) -> Self {
        Self::Reach(error)
    }
}

impl From<ReachFailure> for ReachError {
    fn from(failure: ReachFailure) -> Self {
        match failure {
            ReachFailure::Reach(error) => error,
            ReachFailure::Network(issue) if issue.name == "Refused" => Self::refused(issue.message),
            ReachFailure::Network(issue) => Self::Failed(Error::other(issue.message)),
        }
    }
}
