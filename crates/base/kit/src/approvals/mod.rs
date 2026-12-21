// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod approval;
mod as_seen;
mod source;
mod tools;

pub use approval::{APPROVAL_DECIDED, APPROVAL_KIND, APPROVAL_TTL_MS, APPROVAL_WORK_KIND, ApprovalRow, STATUSES, approval_schema, as_record, find_approval, status_of, summary_of, to_approval};
pub use as_seen::{ApprovalReader, approval_as_seen, sees_records_of};
pub use source::{ApprovalHost, ApprovalSourceOptions, ApprovalUrl, CountOf, Decision, REQUEST_ACTION, WAITING_CAP, count_from_input, create_approval_source, decision_of, waiting_request_of, withdraw_request};
pub use tools::{ApprovalToolsOptions, create_approval_tools};
