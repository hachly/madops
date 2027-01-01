-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

DO $migration$
BEGIN
  EXECUTE replace($sql$
    CREATE OR REPLACE FUNCTION @schema@.outbox_append_events(p_activity_id uuid, p_events jsonb) RETURNS integer
      LANGUAGE plpgsql
      SECURITY DEFINER
      SET search_path = @schema@, pg_catalog, pg_temp
      AS $body$
    DECLARE
      v_tenant tenancy.tenant := tenancy.current();
      v_account uuid := v_tenant.account_id;
      v_sub uuid := v_tenant.sub_account_id;
      v_scope uuid[] := v_tenant.sub_account_ids;
      v_entry_sub uuid;
      v_entry_xmin xid;
      v_top xid8;
      v_ahead bigint;
      v_count integer;
      v_reserved text;
    BEGIN
      IF v_account IS NULL THEN
        RAISE EXCEPTION 'outbox events are appended inside a tenant transaction' USING ERRCODE = 'insufficient_privilege';
      END IF;
      IF jsonb_typeof(p_events) IS DISTINCT FROM 'array' THEN
        RAISE EXCEPTION 'outbox events come as a JSON array' USING ERRCODE = 'invalid_parameter_value';
      END IF;
      SELECT a.sub_account_id, a.xmin INTO v_entry_sub, v_entry_xmin
        FROM activity_log a WHERE a.account_id = v_account AND a.id = p_activity_id;
      IF NOT FOUND OR (v_entry_sub = ANY (v_scope) OR (v_entry_sub IS NULL AND v_sub IS NULL)) IS NOT TRUE THEN
        RAISE EXCEPTION 'Activity log entry % is not in this transaction''s scope', p_activity_id USING ERRCODE = 'insufficient_privilege';
      END IF;
      v_top := pg_current_xact_id_if_assigned();
      v_ahead := (((v_entry_xmin::text::bigint - xid(v_top)::text::bigint) % 4294967296) + 4294967296) % 4294967296;
      IF v_top IS NULL OR v_ahead >= 2147483648
         OR pg_xact_status((v_top::text::numeric + v_ahead)::text::xid8) IS DISTINCT FROM 'in progress' THEN
        RAISE EXCEPTION 'Activity log entry % was not written in this transaction', p_activity_id USING ERRCODE = 'insufficient_privilege';
      END IF;
      IF EXISTS (
        SELECT 1 FROM jsonb_to_recordset(p_events) AS x(sub_account_id uuid)
        WHERE (x.sub_account_id = ANY (v_scope) OR (x.sub_account_id IS NULL AND v_sub IS NULL)) IS NOT TRUE
      ) THEN
        RAISE EXCEPTION 'an outbox event names a Sub-account outside this transaction''s scope' USING ERRCODE = 'insufficient_privilege';
      END IF;
      IF v_tenant.principal_kind IS DISTINCT FROM 'system' THEN
        SELECT r.event_type INTO v_reserved
          FROM jsonb_to_recordset(p_events) AS x(event_type text)
          JOIN outbox_reserved_events r ON r.event_type = x.event_type
         WHERE (v_tenant.principal_kind = ANY (r.principals)) IS NOT TRUE
         LIMIT 1;
        IF FOUND THEN
          RAISE EXCEPTION 'a % event is appended only by the principal that owns it, not by this transaction', v_reserved USING ERRCODE = 'insufficient_privilege';
        END IF;
      END IF;
      INSERT INTO outbox_events (event_id, account_id, sub_account_id, kind, record_kind, record_id, record_version,
        tombstone, event_type, schema_version, data, activity_id)
      SELECT x.event_id, v_account, x.sub_account_id, x.kind, x.record_kind, x.record_id, x.record_version,
        coalesce(x.tombstone, false), x.event_type, x.schema_version, x.data, p_activity_id
      FROM jsonb_array_elements(p_events) WITH ORDINALITY AS e(doc, n),
        jsonb_to_record(e.doc) AS x(event_id uuid, sub_account_id uuid, kind text, record_kind text, record_id uuid,
          record_version bigint, tombstone boolean, event_type text, schema_version integer, data jsonb)
      ORDER BY e.n;
      GET DIAGNOSTICS v_count = ROW_COUNT;
      RETURN v_count;
    END
    $body$
  $sql$, '@schema@', quote_ident(current_schema()));

  EXECUTE replace($sql$
    CREATE OR REPLACE FUNCTION @schema@.outbox_record_receipt(p_consumer text, p_event_id uuid) RETURNS boolean
      LANGUAGE plpgsql
      SECURITY DEFINER
      SET search_path = @schema@, pg_catalog, pg_temp
      AS $body$
    DECLARE
      v_account uuid := tenancy.account_id();
      v_sub uuid := tenancy.sub_account_id();
      v_scope uuid[] := tenancy.sub_account_ids();
      v_event_account uuid;
      v_event_sub uuid;
      v_count integer;
    BEGIN
      IF v_account IS NULL THEN
        RAISE EXCEPTION 'receipts are recorded inside a tenant transaction' USING ERRCODE = 'insufficient_privilege';
      END IF;
      IF coalesce(p_consumer, '') = '' THEN
        RAISE EXCEPTION 'a receipt names its consumer' USING ERRCODE = 'invalid_parameter_value';
      END IF;
      SELECT account_id, sub_account_id INTO v_event_account, v_event_sub FROM outbox_events WHERE event_id = p_event_id;
      IF NOT FOUND OR v_event_account IS DISTINCT FROM v_account
         OR (v_event_sub = ANY (v_scope) OR (v_event_sub IS NULL AND v_sub IS NULL)) IS NOT TRUE THEN
        RAISE EXCEPTION 'event % is not in this transaction''s scope', p_event_id USING ERRCODE = 'insufficient_privilege';
      END IF;
      INSERT INTO outbox_receipts (consumer, event_id, account_id, sub_account_id)
      VALUES (p_consumer, p_event_id, v_event_account, v_event_sub)
      ON CONFLICT (consumer, event_id) DO NOTHING;
      GET DIAGNOSTICS v_count = ROW_COUNT;
      RETURN v_count = 1;
    END
    $body$
  $sql$, '@schema@', quote_ident(current_schema()));
  EXECUTE replace($sql$
    CREATE OR REPLACE FUNCTION @schema@.activity_log_lines_outside_scope(p_entry_id uuid) RETURNS boolean
      LANGUAGE sql STABLE
      SECURITY DEFINER
      SET search_path = @schema@, pg_catalog, pg_temp
      AS $body$
        SELECT EXISTS (
          SELECT 1 FROM activity_log_lines l
          WHERE l.account_id = tenancy.account_id() AND l.entry_id = p_entry_id
            AND l.sub_account_id IS NOT NULL AND (l.sub_account_id = ANY (tenancy.sub_account_ids())) IS NOT TRUE)
      $body$
  $sql$, '@schema@', quote_ident(current_schema()));

  EXECUTE replace($sql$
    CREATE OR REPLACE FUNCTION @schema@.activity_log_undoes_in_scope() RETURNS trigger
      LANGUAGE plpgsql
      SET search_path = @schema@, pg_catalog, pg_temp
      AS $body$
    DECLARE
      v_account uuid := tenancy.account_id();
      v_class text;
      v_sub uuid;
    BEGIN
      SELECT a.action_class, a.sub_account_id INTO v_class, v_sub
        FROM activity_log a WHERE a.account_id = NEW.account_id AND a.id = NEW.undo_of;
      IF NOT FOUND OR (v_account IS NOT NULL AND (
        v_account = NEW.account_id
        AND (v_sub = ANY (tenancy.sub_account_ids()) OR (v_sub IS NULL AND tenancy.sub_account_id() IS NULL))
        AND NOT activity_log_lines_outside_scope(NEW.undo_of)
      ) IS NOT TRUE) THEN
        RAISE EXCEPTION 'Activity log entry % is not in this transaction''s scope', NEW.undo_of
          USING ERRCODE = 'insufficient_privilege';
      END IF;
      IF v_class IS DISTINCT FROM 'reversible' THEN
        RAISE EXCEPTION 'Activity log entry % is not reversible, so nothing undoes it', NEW.undo_of
          USING ERRCODE = 'check_violation';
      END IF;
      RETURN NEW;
    END
    $body$
  $sql$, '@schema@', quote_ident(current_schema()));
END
$migration$;
