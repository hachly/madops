// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::error::{Error, ErrorCode, ToolError};
use madops_base_core::tool::CostEstimate;

pub type ToolErrorBody = ToolError;

pub const ERROR_STATUS: [(ErrorCode, u16); 11] = [
    (ErrorCode::InvalidInput, 400),
    (ErrorCode::Unauthenticated, 401),
    (ErrorCode::Forbidden, 403),
    (ErrorCode::ApprovalRequired, 403),
    (ErrorCode::ClosedToSurface, 403),
    (ErrorCode::NotFound, 404),
    (ErrorCode::UnknownTool, 404),
    (ErrorCode::OperationConflict, 409),
    (ErrorCode::OperationInProgress, 409),
    (ErrorCode::QuotaExceeded, 429),
    (ErrorCode::Internal, 500),
];

pub fn http_status(code: ErrorCode) -> u16 {
    code.status()
}

pub fn setup_problem(error: ToolError) -> ToolError {
    error.setup_problem()
}

pub fn cost_known(cost: CostEstimate) -> Error {
    Error::CostKnown(cost)
}
