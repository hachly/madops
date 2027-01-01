// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod approval;
mod as_seen;
mod source;
mod tools;

pub use approval::{APPROVAL_DECIDED, APPROVAL_KIND, APPROVAL_TTL_MS, details_schema};
pub use source::{ApprovalHost, ApprovalSourceOptions, ApprovalUrl, Decision, Shown, create_approval_source, decision_of, standing_request_input, waiting_request_of, withdraw_request};
pub use tools::{ApprovalToolsOptions, approval_logged_as, create_approval_tools};
