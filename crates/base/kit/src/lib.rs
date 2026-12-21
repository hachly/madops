// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod overlay;

pub mod approval_looks;
pub mod approvals;
pub mod attempts;
pub use madops_base_core::attention;
pub use madops_base_core::bearer;
pub mod cli;
pub mod cloud_storage;
pub mod db;
pub mod define_tool;
pub mod errors;
pub use madops_base_core::event_jobs;
pub mod images;
pub mod ingress;
pub mod robots;
pub mod journal;
pub mod linked_copies;
pub mod links;
pub mod list_query;
pub mod model_notes;
pub mod named_ids;
pub mod origins;
pub mod outbox;
pub mod photo;
pub mod portal_parts;
pub mod recipient_links;
pub mod search;
pub mod signed;
pub mod sweeps;
pub mod tool_names;
pub mod turnstile;
pub use madops_base_core::typed_secrets;
pub mod untrusted;
pub mod usage;
pub mod visibility;
pub mod visitor_sends;

pub use madops_base_core::app_routes::APP_ROUTES;
pub use approval_looks::{APPROVAL_LOOK_FIRST_MS, APPROVAL_LOOK_MOST_MS, approval_look_at};
pub use approvals::*;
pub use attempts::{AttemptRule, Counted, attempt_key_hash, define_attempt_limit, same_attempt_limit};
pub use attention::{ATTENTION_RAISED, cap_attention_key, FixTool, app_link, attention_data, attention_problem, fix_page, fix_problem, is_app_page, mask_app_links, wallet_top_up_page};
pub use bearer::{TextLeaf, bearer_string, bearer_text, covered_by, credential_of, credential_text, has_path, text_leaves, without_bearer, without_secrets_of};
pub use db::{
    APP_ROLE, AppReach, AppReachRefused, ConnectionGate, MIGRATOR_ROLE, NewProviderConnection, NewPublicToken, OperatorAccessDecision, PUBLIC_TOKEN_KIND, PostgresError, ProviderConnection, SubAccountMoveError,
    add_provider_connection, add_public_token, apart, ensure_provider_connection, find_provider_connection, find_visitor_scope, is_tenant_access_error, move_sub_account, offer_sub_account_move, postgres_error,
    purge_closed_account, purge_deleted_sub_accounts, purge_trash, put_app_reach, put_operator_access, remove_public_token, revoke_app_reach, revoke_provider_connection, rotate_provider_secrets, secrets_with,
    url_for_role, withdraw_sub_account_move,
};
pub use define_tool::{Estimate, Need, SURFACES, at_account_price, changes, is_sensitive, needs_of, not_by_a_person};
pub use errors::{ERROR_STATUS, ToolErrorBody, cost_known, http_status, setup_problem};
pub use event_jobs::{event_job_input, takes_event_ids};
pub use ingress::{Algorithm, Encoding, HmacIngressOptions, SIGNED_TIMESTAMP_TOLERANCE_MS, Timestamp, hmac_ingress, sign_delivery, signature_matches, twilio_signature, twilio_signature_matches};
pub use linked_copies::{
    COPIES_LIST, COPIES_LIST_MOST, COPY_DRIFT, COPY_OVERRIDE, LINKED_COPY_CHECK, LinkedChange, LinkedCopy, PLACING_TOOLS, guard_linked_copies, guarded_tools, linked_copy, linked_objects, override_copy_edited,
    persons_edit,
};
pub use links::{TOOL_LINK_PATH, ToolLink, read_tool_link, tool_link_expired, tool_link_path};
pub use model_notes::{is_model_note, model_note};
pub use named_ids::{NamedBy, NamedId, PathPart, named_ids, names_id, names_id_of};
pub use origins::{ORIGIN_REFUSED, origin_host, refused_for_origin};
pub use outbox::{BusinessEvent, ChangeNotice, OUTBOX_RETENTION_MS, OutboxEvent, SnapshotRelay, apply_once, prune_outbox, prune_receipts, read_events, settle_relays, unchanged_since, within_retention};
pub use portal_parts::{PORTAL_PARTS_READ, guard_portal_part};
pub use recipient_links::{Api, LinkDescribe, LinkOutcome, LinkRequest, LinkView, RecipientLink, RecipientLinks, VisitorAnswer, as_visitor, recipient_links};
pub use search::{Searched, search_by, search_tools};
pub use signed::{claims_part, read_claims, sign_claims};
pub use sweeps::{JournalGaps, OperationSweep, journal_gaps, schedule_operation_sweep};
pub use tool_names::{input_json_schema, output_json_schema, remember_tool_names, tool_name};
pub use turnstile::{Turnstile, TurnstilePrompt, create_turnstile, require_turnstile, turnstile_prompt, visitor_prompt};
pub use typed_secrets::{not_a_guess, proof_secret, typed_secret_problems};
pub use untrusted::{because_of, untrusted_in, untrusted_reason, untrusted_write};
pub use usage::{USAGE_RECORDED, USAGE_SCHEMA_VERSION, UsageWhere, record_usage, usage_record};
pub use visibility::{SEES_EVERYTHING, SEES_NOTHING, reader_as, sees_nothing};
pub use visitor_sends::{VISITOR_SENDS, count_visitor_sends};

pub use madops_base_core::context::{
    Activity as ActivityRecorder, BusinessEventInput, CallResult, ChangeLine, CheckFor, CheckedFor, ClientPlace, Ctx, NestedCallOptions, OperationInfo, OutsideAgain, OutsideOptions, Place, ToolCaller,
    VisitorPage, kept,
};
pub use madops_base_core::db::{Database, Db, DbError, database_now};
pub use madops_base_core::error::{AccountStanding, ErrorCode, FieldProblem, KeyEnded, NeedsPerson, SIGNED_OUT, ToolError, fields_in_words, key_ended, unauthenticated};
pub use madops_base_core::ids::{is_uuid_v7, new_id, uuidv7_time};
pub use madops_base_core::json::{JsonObject, canonical_json, same_value};
pub use madops_base_core::outbox::{WORK_REFERENCE, append_action};
pub use madops_base_core::permission::{GrantHolds, GrantSpend, PermissionCheck, PermissionDecision, PermissionRequest, RequestCovers};
pub use madops_base_core::secrets::{open_sealed_secret, secrets};
pub use madops_base_core::tenant::{INTERNAL_AGENTS, PRINCIPAL_KINDS, Principal, PrincipalKind, TenantContext, acting_user_of, acts_for_a_user, is_internal_agent};
pub use madops_base_core::tool::{
    ActionClass, AttemptLimit, CopyRule, CostEstimate, Exposure, GuidePrice, HeldReservation, IngressQuota, IngressRequest, OPERATOR_OWN_MODULES, PerformedAction, PublicToken, ROLE_ACTIONS, ReserveRequest,
    RoleAction, RunsAs, SensitiveKind, Sensitivity, SignedIngress, Spends, Surface, Tool, ToolNeed, ToolScope, UndoRule, VerifiedEvent, VisitorEntry, estimate_at, may_call,
};
pub use madops_base_core::visibility::{RecordAssignment, RecordVisibility, is_record_visible};
pub use madops_base_core::words::{lacks_right, module_in_words, right_in_words};
pub use madops_base_runtime::hidden::{NO_SUCH_TOOL, answers_as_missing, hidden_from, internal_tool, is_unknown_tool, no_such_tool, offered_to, unknown_tool, unlisted};
pub use madops_base_runtime::operations::{OperationStore, DERIVED_OPERATION_TTL_MS, OPERATION_TTL_MS, derive_operation_id, derives_operation_id, hash_input, is_valid_operation_id, model_call};
pub use madops_base_runtime::runtime::{AGENT_BULK_LIMIT, DERIVED_REPLAY_NOTE, INGRESS_OPERATION_TTL_MS, MAX_NESTED_DEPTH, WRITES_PER_TRANSACTION};
pub use madops_base_runtime::{CallOptions, JournalFlush, Registry, Runtime, RuntimeOptions, WalletRefusal, deletes};
pub use madops_base_schema::{
    BIG_INTEGER_FORMAT, INTEGER_MAX, INTEGER_MIN, InternalField, big_whole_number, internal_field, internal_fields_of, nul_characters, platform_field, query_boolean, whole_number, with_booleans_read,
};

pub type ToolContext = Ctx;
pub type TenantDatabase = Database;
pub type TenantTransaction = Db;
pub type AnyTool = Tool;
pub type ToolDefinition = Tool;

pub fn uuidv7() -> String {
    new_id()
}
