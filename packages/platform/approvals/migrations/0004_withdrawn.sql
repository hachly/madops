-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE approvals DROP CONSTRAINT approvals_status_check;
ALTER TABLE approvals ADD CONSTRAINT approvals_status_check CHECK (status IN ('waiting', 'approved', 'rejected', 'used', 'withdrawn'));

CREATE OR REPLACE FUNCTION approvals_guard() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
BEGIN
  IF TG_OP = 'INSERT' THEN
    IF NEW.status <> 'waiting' OR NEW.used_at IS NOT NULL OR NEW.decision_reason IS NOT NULL OR NEW.version <> 1 THEN
      RAISE EXCEPTION 'approvals: a new request starts waiting and undecided';
    END IF;
    IF NEW.through IS NOT NULL AND NEW.principal_kind <> 'user' THEN
      RAISE EXCEPTION 'approvals: only a User''s request is made through code acting as them';
    END IF;
    RETURN NEW;
  END IF;

  IF (NEW.account_id, NEW.sub_account_id, NEW.id, NEW.principal_kind, NEW.principal_id, NEW.on_behalf_of, NEW.surface,
      NEW.tool, NEW.module, NEW.action, NEW.action_class, NEW.input, NEW.input_hash, NEW.sensitive, NEW.record_count,
      NEW.amount_micros, NEW.currency, NEW.cost_description, NEW.reason, NEW.created_at, NEW.expires_at)
     IS DISTINCT FROM
     (OLD.account_id, OLD.sub_account_id, OLD.id, OLD.principal_kind, OLD.principal_id, OLD.on_behalf_of, OLD.surface,
      OLD.tool, OLD.module, OLD.action, OLD.action_class, OLD.input, OLD.input_hash, OLD.sensitive, OLD.record_count,
      OLD.amount_micros, OLD.currency, OLD.cost_description, OLD.reason, OLD.created_at, OLD.expires_at) THEN
    RAISE EXCEPTION 'approvals: what a request asks for never changes';
  END IF;
  IF NEW.version <> OLD.version + 1 THEN
    RAISE EXCEPTION 'approvals: every change bumps the version by one';
  END IF;

  IF OLD.status = 'waiting' AND NEW.status IN ('approved', 'rejected') THEN
    IF tenancy.principal_kind() IS DISTINCT FROM 'user' OR NEW.decided_by::text IS DISTINCT FROM tenancy.principal_id() THEN
      RAISE EXCEPTION 'approvals: only a signed-in User decides, as themselves';
    END IF;
    IF NEW.principal_kind = 'user' AND NEW.principal_id = NEW.decided_by::text AND NEW.through IS NULL THEN
      RAISE EXCEPTION 'approvals: no one decides their own request';
    END IF;
    IF NEW.decided_at >= OLD.expires_at THEN
      RAISE EXCEPTION 'approvals: the request expired before it was decided';
    END IF;
    IF NEW.used_at IS NOT NULL THEN
      RAISE EXCEPTION 'approvals: a decision does not use the approval';
    END IF;
  ELSIF OLD.status = 'approved' AND NEW.status = 'used' THEN
    IF tenancy.principal_kind() IS DISTINCT FROM NEW.principal_kind OR tenancy.principal_id() IS DISTINCT FROM NEW.principal_id THEN
      RAISE EXCEPTION 'approvals: only the principal that asked uses the approval';
    END IF;
    IF NEW.used_at >= OLD.expires_at THEN
      RAISE EXCEPTION 'approvals: the approval expired before it was used';
    END IF;
    IF (NEW.decided_by, NEW.decided_at, NEW.decision_reason) IS DISTINCT FROM (OLD.decided_by, OLD.decided_at, OLD.decision_reason) THEN
      RAISE EXCEPTION 'approvals: using an approval does not change its decision';
    END IF;
  ELSIF OLD.status = 'waiting' AND NEW.status = 'withdrawn' THEN
    IF current_setting('mados.approvals_withdraw', true) IS DISTINCT FROM 'on' THEN
      RAISE EXCEPTION 'approvals: a request is withdrawn only by the work that asked it';
    END IF;
    IF NEW.decided_by IS NOT NULL OR NEW.decided_at IS NULL OR NEW.used_at IS NOT NULL THEN
      RAISE EXCEPTION 'approvals: a withdrawn request is decided by no one and used by nothing';
    END IF;
  ELSE
    RAISE EXCEPTION 'approvals: a request cannot go from % to %', OLD.status, NEW.status;
  END IF;
  RETURN NEW;
END $$;

CREATE FUNCTION public.approvals_withdraw(p_id uuid, p_reason text) RETURNS boolean
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, public, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_xact xid8 := pg_current_xact_id_if_assigned();
  v_done boolean;
BEGIN
  IF t.account_id IS NULL OR p_id IS NULL OR coalesce(p_reason, '') = '' THEN
    RAISE EXCEPTION 'a request is withdrawn inside a tenant transaction, by its id, saying why' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF t.principal_kind IS DISTINCT FROM 'system' AND (v_xact IS NULL OR NOT EXISTS (
    SELECT 1 FROM tenancy.call_claims c
     WHERE c.backend = pg_backend_pid() AND c.xact = v_xact AND c.place = tenancy.claim_place(t)
       AND c.tool IN ('routines.run', 'routines.due', 'routines.account.due')
       AND permissions.caller_may_tool(c.tool)
  )) THEN
    RAISE EXCEPTION 'a request is withdrawn only by the work that asked it' USING ERRCODE = 'insufficient_privilege';
  END IF;
  PERFORM set_config('mados.approvals_withdraw', 'on', true);
  UPDATE approvals a SET status = 'withdrawn', decided_at = now(), decision_reason = left(p_reason, 1000), version = a.version + 1
   WHERE a.account_id = t.account_id AND a.sub_account_id IS NOT DISTINCT FROM t.sub_account_id AND a.id = p_id
     AND a.status = 'waiting' AND a.principal_kind = 'routine';
  v_done := FOUND;
  PERFORM set_config('mados.approvals_withdraw', 'off', true);
  RETURN v_done;
END $$;
REVOKE ALL ON FUNCTION public.approvals_withdraw(uuid, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.approvals_withdraw(uuid, text) TO mados_app;
