-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.payments ADD COLUMN sale jsonb;
CREATE INDEX payments_uncounted ON payments.payments (created_at DESC)
  WHERE status = 'succeeded' AND deleted_at IS NULL AND (sale IS NULL OR (sale ->> 'refunded')::bigint IS DISTINCT FROM refunded_micros);
CREATE INDEX payments_by_invoice ON payments.payments (sub_account_id, invoice_id) WHERE invoice_id IS NOT NULL;

CREATE FUNCTION payments.sales_waiting(p_account_id uuid, p_sub_account_ids uuid[], p_from timestamptz, p_to timestamptz) RETURNS boolean
  LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
  SELECT EXISTS (SELECT 1 FROM payments.payments
                  WHERE status = 'succeeded' AND deleted_at IS NULL AND (sale IS NULL OR (sale ->> 'refunded')::bigint IS DISTINCT FROM refunded_micros)
                    AND account_id = p_account_id AND sub_account_id = ANY (p_sub_account_ids) AND created_at >= p_from AND created_at < p_to)
$$;
COMMENT ON FUNCTION payments.sales_waiting IS 'Whether net sales does not hold every payment of these days yet: Reporting shows no figure that is too low.';
REVOKE ALL ON FUNCTION payments.sales_waiting FROM PUBLIC;
GRANT EXECUTE ON FUNCTION payments.sales_waiting TO mados_app;
