// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod check;
mod memo;
pub mod reach;
pub mod rights;
pub mod sources;
pub mod store;
pub mod visibility;

pub use check::{PermissionCheckOptions, STALE_PERMISSIONS, create_permission_check, ids_in};
pub use madops_base_core::permission::{RoleRef, also_allowed_by};
pub use madops_base_core::tool::OPERATOR_OWN_MODULES;
pub use reach::{INVITATION_REACHED, PERSON_REACHED, approval_reached, reaches_user};
pub use rights::{
    BUILT_IN_ROLE_VERSION, BUILT_IN_ROLES, BuiltInRole, RangeError, Rights, Role, RoleShape, allows, built_in_role, is_built_in_role, missing_rights,
    normalise_rights, widening_reason,
};
pub use sources::{
    AgentGrant, AppInstall, ApprovalSource, ApprovalStatus, GrantSpends, ImportJob, LiveAgent, MemberAccess, ModuleSwitches,
    OperatorAccess, OperatorSource, PrincipalSources, SendLimitSource, Source, StepGrant, WorkflowAiStep, WorkflowIdentity,
};
pub use store::{
    RoleChange, RoleHolder, RoleInput, RolePatch, assign_role, create_role, delete_role, find_role, held_by, list_roles, role_holders, role_of_user, update_role,
};
pub use visibility::{Assignment, Visibility, can_see_record, visibility_of, without_hidden_fields};
