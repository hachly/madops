-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION payments.account_disconnect(p_id uuid) RETURNS boolean
  LANGUAGE plpgsql VOLATILE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  there boolean := t.principal_kind IS NOT DISTINCT FROM 'provider';
BEGIN
  IF there THEN
    IF NOT EXISTS (
      SELECT 1 FROM tenancy.provider_connections c
       JOIN payments.accounts a ON a.account_id = c.account_id AND a.id = p_id
       WHERE c.account_id = t.account_id AND c.id::text = t.principal_id AND c.revoked_at IS NULL
         AND c.provider = a.provider AND c.ref = p_id::text
    ) THEN
      RAISE EXCEPTION 'this event was not signed for that Payment account' USING ERRCODE = 'insufficient_privilege';
    END IF;
  ELSIF NOT permissions.caller_may('payments', 'manage-settings') THEN
    RAISE EXCEPTION 'only a caller whose Role may manage Payments settings disconnects a Payment account' USING ERRCODE = 'insufficient_privilege';
  END IF;
  UPDATE payments.accounts a SET status = 'disconnected', is_default = false, version = a.version + 1
   WHERE a.account_id = tenancy.account_id() AND a.id = p_id AND a.status <> 'disconnected'
     AND (there OR a.sub_account_id = ANY (tenancy.sub_account_ids()) OR (a.sub_account_id IS NULL AND tenancy.sub_account_id() IS NULL));
  RETURN FOUND;
END
$$;
