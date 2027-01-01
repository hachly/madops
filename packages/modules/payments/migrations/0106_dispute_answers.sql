-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.payment_disputes DROP CONSTRAINT payment_disputes_stage_check,
  ADD CONSTRAINT payment_disputes_stage_check CHECK (stage IN ('inquiry', 'closed', 'created', 'won', 'lost')),
  ADD COLUMN reason text, ADD COLUMN answer_by timestamptz, ADD COLUMN answer_link text;
COMMENT ON COLUMN payments.payment_disputes.answer_link IS 'Where the business answers it at the provider; null once no answer is awaited.';

DROP FUNCTION payments.payment_dispute_set(uuid, text, bigint, text);
CREATE FUNCTION payments.payment_dispute_set(p_payment uuid, p_stage text, p_amount_micros bigint, p_dispute text DEFAULT '', p_reason text DEFAULT NULL, p_answer_by timestamptz DEFAULT NULL, p_answer_link text DEFAULT NULL) RETURNS boolean
  LANGUAGE plpgsql VOLATILE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  p record;
  d text := coalesce(p_dispute, '');
  was text;
BEGIN
  IF t.account_id IS NULL OR t.principal_kind IS DISTINCT FROM 'provider' OR t.principal_id !~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' THEN
    RAISE EXCEPTION 'a payment''s dispute comes only from the payment provider''s signed event' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF p_stage IS NULL OR p_stage NOT IN ('inquiry', 'closed', 'created', 'won', 'lost') THEN
    RAISE EXCEPTION 'a dispute is an inquiry, closed, created, won or lost' USING ERRCODE = 'invalid_parameter_value';
  END IF;
  SELECT y.sub_account_id, y.account_id, y.id, y.amount_micros INTO p
    FROM payments.payments y
   WHERE y.account_id = t.account_id AND y.sub_account_id = ANY (tenancy.sub_account_ids()) AND y.id = p_payment AND y.deleted_at IS NULL
     AND EXISTS (
       SELECT 1 FROM tenancy.provider_connections c
        JOIN payments.accounts a ON a.account_id = c.account_id AND a.id = y.payment_account_id
        WHERE c.account_id = t.account_id AND c.id = t.principal_id::uuid AND c.revoked_at IS NULL
          AND c.provider = a.provider AND c.ref = a.id::text);
  IF NOT FOUND THEN
    RETURN false;
  END IF;
  IF d <> '' THEN
    UPDATE payments.payment_disputes x SET dispute_id = d
     WHERE x.sub_account_id = p.sub_account_id AND x.account_id = p.account_id AND x.payment_id = p.id AND x.dispute_id = '' AND x.stage = 'created'
       AND NOT EXISTS (SELECT 1 FROM payments.payment_disputes y WHERE y.sub_account_id = p.sub_account_id AND y.account_id = p.account_id AND y.payment_id = p.id AND y.dispute_id = d);
  END IF;
  SELECT x.stage INTO was FROM payments.payment_disputes x WHERE x.sub_account_id = p.sub_account_id AND x.account_id = p.account_id AND x.payment_id = p.id AND x.dispute_id = d;
  INSERT INTO payments.payment_disputes AS x (sub_account_id, account_id, payment_id, dispute_id, stage, amount_micros, reason, answer_by, answer_link, updated_at)
  VALUES (p.sub_account_id, p.account_id, p.id, d, p_stage, least(greatest(coalesce(p_amount_micros, p.amount_micros), 0), p.amount_micros), p_reason, p_answer_by, p_answer_link, statement_timestamp())
  ON CONFLICT (sub_account_id, account_id, payment_id, dispute_id) DO UPDATE
     SET stage = excluded.stage, amount_micros = excluded.amount_micros, reason = coalesce(excluded.reason, x.reason), answer_by = excluded.answer_by, answer_link = excluded.answer_link, updated_at = excluded.updated_at
   WHERE (x.stage = 'inquiry' AND excluded.stage <> 'inquiry')
      OR (x.stage = 'created' AND excluded.stage IN ('won', 'lost'))
      OR (x.stage = excluded.stage AND x.answer_link IS NOT NULL);
  RETURN FOUND AND was IS DISTINCT FROM p_stage;
END
$$;
REVOKE ALL ON FUNCTION payments.payment_dispute_set(uuid, text, bigint, text, text, timestamptz, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION payments.payment_dispute_set(uuid, text, bigint, text, text, timestamptz, text) TO mados_app;
