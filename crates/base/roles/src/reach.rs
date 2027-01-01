// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub const PERSON_REACHED: &str = "(u.reach = 'all' OR (SELECT tenancy.whole_account())
    OR ((SELECT tenancy.sub_account_id()) IS NULL AND u.id::text IN ((SELECT tenancy.principal_id()), (SELECT tenancy.on_behalf_of())))
    OR EXISTS (SELECT 1 FROM user_reach r WHERE r.account_id = u.account_id AND r.user_id = u.id AND r.sub_account_id = ANY ((SELECT tenancy.sub_account_ids())::uuid[])))";

pub const INVITATION_REACHED: &str = "(o.sub_account_id IS NOT NULL OR (SELECT tenancy.whole_account()) OR o.data->'reach'->'all' = 'true'::jsonb
    OR o.data->'reach'->'subAccountIds' ?| (SELECT tenancy.sub_account_ids())::text[])";

pub fn reaches_user(id: &str) -> String {
    format!("((SELECT tenancy.whole_account()) OR EXISTS (SELECT 1 FROM users u WHERE u.account_id = tenancy.account_id() AND u.id::text = {id} AND {PERSON_REACHED}))")
}

pub fn approval_reached() -> String {
    format!(
        "(public.approval_in_reach(approvals.named_sub_accounts, approvals.filer_reach)
          AND (approvals.sub_account_id IS NOT NULL OR approvals.input->>'userId' IS NULL OR {}))",
        reaches_user("approvals.input->>'userId'")
    )
}
