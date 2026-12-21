// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub const UNASSIGNED_STAFF_BRAND: &str = "SELECT b.id FROM brands b
  JOIN accounts a ON a.id = b.account_id
  WHERE b.account_id = u.account_id AND b.is_default AND a.kind = 'agency'
    AND u.reach IN ('chosen', 'none')
    AND EXISTS (SELECT 1 FROM account_user_roles ar WHERE ar.account_id = u.account_id AND ar.user_id = u.id)
    AND NOT EXISTS (SELECT 1 FROM user_reach r WHERE r.account_id = u.account_id AND r.user_id = u.id)";
