// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod check;
mod memo;
pub mod rights;
pub mod sources;
pub mod store;
pub mod visibility;

pub use check::{
    IMPORT_ACTIONS, LIVE_AGENT_NEVER, MEMBER_ACTIONS, OPERATOR_ACTIONS, PermissionCheckOptions, STALE_PERMISSIONS, VISITOR_ACTIONS, VISITOR_OWN_ACTIONS,
    VISITOR_PROVEN_ACTIONS, create_permission_check, ids_in,
};
pub use madops_base_core::permission::RoleRef;
pub use madops_base_core::tool::OPERATOR_OWN_MODULES;
pub use rights::{
    ADMINISTRATION_MODULES, BUILT_IN_ROLE_VERSION, BUILT_IN_ROLES, BUILT_IN_USER_LACKS, BuiltInRole, RangeError, Rights, Role, RoleShape, allows,
    built_in_role, is_built_in_role, missing_rights, normalise_rights, widening_reason,
};
pub use sources::{
    AgentGrant, AppInstall, ApprovalSource, ApprovalStatus, GrantSource, GrantSpends, ImportJob, LiveAgent, MemberAccess, ModuleSwitches,
    OperatorAccess, OperatorSource, PrincipalSources, SendLimitSource, Source, StepGrant, WorkflowAiStep, WorkflowIdentity, later_switches,
};
pub use store::{
    RoleChange, RoleHolder, RoleInput, RolePatch, RoleStore, acting_user_id, assign_role, create_role, create_role_store, delete_role, find_role,
    list_roles, permission_version_of, restore_role, role_holders, role_of_user, unassign_role, update_role,
};
pub use visibility::{Assignment, Visibility, can_see_record, visibility_for, visibility_of, without_hidden_fields};
