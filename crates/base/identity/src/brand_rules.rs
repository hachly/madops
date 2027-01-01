// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub const ACCOUNT_STAFF_BRAND: &str = "SELECT b.id FROM brands b
  JOIN accounts a ON a.id = b.account_id
  WHERE b.account_id = u.account_id AND b.is_default AND a.kind = 'agency'
    AND EXISTS (SELECT 1 FROM account_user_roles ar WHERE ar.account_id = u.account_id AND ar.user_id = u.id)";

pub const APP_HOST_ORDER: &str = "EXISTS (SELECT 1 FROM public.brand_settings n WHERE n.account_id = h.account_id AND n.brand_id = h.brand_id AND n.neutral_host = h.host AND n.deleted_at IS NULL), h.host";
