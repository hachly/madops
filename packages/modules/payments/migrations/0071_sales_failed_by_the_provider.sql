-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.account_sales DROP CONSTRAINT account_sales_status_check;
ALTER TABLE payments.account_sales ADD CONSTRAINT account_sales_status_check CHECK (status IN ('paid', 'pending', 'failed'));

CREATE FUNCTION payments.account_sale_failed(p_payment_account_id uuid, p_provider text, p_provider_payment_id text) RETURNS jsonb
  LANGUAGE plpgsql VOLATILE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_sale jsonb;
BEGIN
  IF t.account_id IS NULL OR t.principal_kind IS DISTINCT FROM 'provider' OR t.principal_id !~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' THEN
    RAISE EXCEPTION 'a sale is marked failed only from the payment provider''s signed event' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF NOT EXISTS (
    SELECT 1 FROM tenancy.provider_connections c
     JOIN payments.accounts a ON a.account_id = c.account_id AND a.id = p_payment_account_id
     WHERE c.account_id = t.account_id AND c.id = t.principal_id::uuid AND c.revoked_at IS NULL
       AND c.provider = p_provider AND c.ref = p_payment_account_id::text
       AND a.provider = p_provider AND a.sub_account_id IS NULL AND a.deleted_at IS NULL
  ) THEN
    RAISE EXCEPTION 'this event was not signed for that Payment account' USING ERRCODE = 'insufficient_privilege';
  END IF;
  SELECT jsonb_build_object('id', s.id, 'before', to_jsonb(s) - 'version', 'version', s.version) INTO v_sale
    FROM payments.account_sale_charges c
    JOIN payments.account_sales s
      ON s.account_id = c.account_id AND s.counterparty_account_id = c.buyer_account_id AND s.direction = 'sold' AND s.reference = c.reference
   WHERE c.account_id = t.account_id AND c.payment_account_id = p_payment_account_id AND c.provider_payment_id = p_provider_payment_id
     AND s.payment_account_id = c.payment_account_id AND s.status = 'pending'
     FOR UPDATE OF s;
  IF v_sale IS NULL THEN
    RETURN NULL;
  END IF;
  UPDATE payments.account_sales SET status = 'failed', provider_payment_id = p_provider_payment_id, version = version + 1
   WHERE account_id = t.account_id AND id = (v_sale ->> 'id')::uuid;
  RETURN v_sale;
END
$$;
REVOKE ALL ON FUNCTION payments.account_sale_failed(uuid, text, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION payments.account_sale_failed(uuid, text, text) TO mados_app;
