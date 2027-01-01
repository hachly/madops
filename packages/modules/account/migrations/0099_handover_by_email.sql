-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE handovers ALTER COLUMN to_account_id DROP NOT NULL;
ALTER TABLE handovers ADD COLUMN to_email text, ADD COLUMN link_hash text;
ALTER TABLE handovers ADD CONSTRAINT handovers_to_someone CHECK (to_account_id IS NOT NULL OR (to_email IS NOT NULL AND account_id = from_account_id));
CREATE INDEX handovers_offered_to ON handovers (to_email) WHERE status = 'open' AND to_email IS NOT NULL;

CREATE FUNCTION public.account_handover_open(p_id uuid, p_sub_account_id uuid, p_to uuid, p_kind text, p_preview jsonb, p_email text) RETURNS boolean
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v_from uuid := tenancy.account_id();
  v_here uuid := tenancy.sub_account_id();
BEGIN
  IF v_from IS NULL THEN
    RAISE EXCEPTION 'no tenant' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF NOT ((p_kind = 'offer' AND v_here IS NULL AND tenancy.caller_is_account_owner())
          OR (p_kind = 'request' AND v_here = p_sub_account_id AND public.account_caller_owns_here())) THEN
    RAISE EXCEPTION 'only an Owner of the Account offers a Sub-account, and only its own Owner asks to move it from inside it' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF p_kind = 'request' AND EXISTS (SELECT 1 FROM public.account_state s WHERE s.account_id = v_from AND s.handovers_locked) THEN
    RAISE EXCEPTION 'the Account locked handovers, so a move is its to offer' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF NOT EXISTS (SELECT 1 FROM public.sub_accounts WHERE id = p_sub_account_id AND account_id = v_from AND deleted_at IS NULL) THEN
    RETURN NULL;
  END IF;
  IF p_email IS NOT NULL THEN
    INSERT INTO public.handovers (account_id, id, client_id, from_account_id, to_email, kind, status, preview)
      VALUES (v_from, p_id, p_sub_account_id, v_from, p_email, p_kind, 'open', p_preview);
    RETURN true;
  END IF;
  IF p_to = v_from OR NOT EXISTS (SELECT 1 FROM public.accounts WHERE id = p_to) THEN
    RETURN false;
  END IF;
  INSERT INTO public.handovers (account_id, id, client_id, from_account_id, to_account_id, kind, status, preview)
    VALUES (v_from, p_id, p_sub_account_id, v_from, p_to, p_kind, 'open', p_preview),
           (p_to, p_id, p_sub_account_id, v_from, p_to, p_kind, 'open', p_preview);
  INSERT INTO public.activity_log (account_id, sub_account_id, id, principal_kind, principal_id, action, action_class, reason)
    VALUES (p_to, NULL, gen_random_uuid(), 'system', 'handover', 'handovers.start', 'irreversible',
            CASE WHEN p_kind = 'offer' THEN 'Another Account offered a Sub-account to this Account' ELSE 'A Sub-account asked to move to this Account' END);
  RETURN true;
END
$$;
REVOKE ALL ON FUNCTION public.account_handover_open(uuid, uuid, uuid, text, jsonb, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.account_handover_open(uuid, uuid, uuid, text, jsonb, text) TO mados_app;

CREATE OR REPLACE FUNCTION public.account_handover_open(p_id uuid, p_sub_account_id uuid, p_to uuid, p_kind text, p_preview jsonb) RETURNS boolean
  LANGUAGE sql
  SET search_path = pg_catalog, pg_temp
  AS $$ SELECT public.account_handover_open(p_id, p_sub_account_id, p_to, p_kind, p_preview, NULL) $$;

CREATE FUNCTION public.account_handover_standing(p_id uuid) RETURNS text
  LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
  SELECT CASE
           WHEN h.status <> 'open' OR h.created_at <= now() - interval '14 days' OR s.id IS NULL OR s.deleted_at IS NOT NULL THEN 'gone'
           WHEN s.paused_at IS NOT NULL THEN 'paused'
           ELSE 'open'
         END
    FROM public.handovers h
    LEFT JOIN public.sub_accounts s ON s.id = h.client_id AND s.account_id = h.from_account_id
   WHERE h.id = p_id AND h.account_id = h.from_account_id
$$;
REVOKE ALL ON FUNCTION public.account_handover_standing(uuid) FROM PUBLIC;

CREATE FUNCTION public.account_confirmed_email_of(p_account_id uuid, p_user_id text) RETURNS text
  LANGUAGE plpgsql STABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  RETURN (
    SELECT lower(u.email) FROM public.users u
     WHERE u.account_id = p_account_id AND u.id::text = p_user_id AND u.deactivated_at IS NULL
       AND NOT EXISTS (
         SELECT 1 FROM public.platform_objects o
          WHERE o.account_id = u.account_id AND o.kind = 'sign-in' AND o.deleted_at IS NULL
            AND o.data->>'what' = 'email-unconfirmed' AND o.data->>'userId' = u.id::text
       )
  );
END
$$;
REVOKE ALL ON FUNCTION public.account_confirmed_email_of(uuid, text) FROM PUBLIC;

CREATE FUNCTION public.account_confirmed_email() RETURNS text
  LANGUAGE plpgsql STABLE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
BEGIN
  RETURN public.account_confirmed_email_of(t.account_id, CASE
    WHEN t.principal_kind = 'user' AND t.on_behalf_of IS NULL THEN t.principal_id
    WHEN t.principal_kind IN ('connected-assistant', 'in-app-assistant', 'routine') THEN t.on_behalf_of
  END);
END
$$;
REVOKE ALL ON FUNCTION public.account_confirmed_email() FROM PUBLIC;

CREATE FUNCTION public.account_handover_offers() RETURNS TABLE (id uuid, client_id uuid, from_account_id uuid, to_account_id uuid, to_email text, kind text, status text, preview jsonb, version bigint, created_at timestamptz,
                                                              sub_account_name text, from_account_name text, here boolean)
  LANGUAGE plpgsql STABLE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  RETURN QUERY
  SELECT h.id, h.client_id, h.from_account_id, h.to_account_id, h.to_email, h.kind, h.status, h.preview, h.version, h.created_at,
         s.name, f.name, tenancy.caller_is_account_owner() AND h.from_account_id <> tenancy.account_id()
    FROM (SELECT o.id, o.from_account_id FROM public.handovers o
           WHERE o.status = 'open' AND o.to_email = public.account_confirmed_email() AND o.account_id = o.from_account_id
          UNION ALL
          SELECT o.id, o.from_account_id FROM public.handovers o
           WHERE o.status = 'open' AND o.to_email IS NULL AND o.account_id = tenancy.account_id() AND o.to_account_id = o.account_id AND tenancy.caller_is_account_owner()) mine
    JOIN public.handovers h ON h.account_id = mine.from_account_id AND h.id = mine.id
    JOIN public.sub_accounts s ON s.id = h.client_id AND s.account_id = h.from_account_id
    JOIN public.accounts f ON f.id = h.from_account_id
   WHERE public.account_handover_standing(h.id) <> 'gone'
   ORDER BY h.created_at DESC;
END
$$;
REVOKE ALL ON FUNCTION public.account_handover_offers() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.account_handover_offers() TO mados_app;

CREATE FUNCTION public.account_handover_said(p_id uuid) RETURNS TABLE (sub_account_name text, from_account_name text, offered_here boolean)
  LANGUAGE plpgsql STABLE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  RETURN QUERY
  SELECT s.name, f.name, h.from_account_id <> tenancy.account_id() OR coalesce(h.to_email = public.account_confirmed_email(), false)
    FROM public.handovers h
    JOIN public.sub_accounts s ON s.id = h.client_id AND s.account_id IN (h.from_account_id, h.to_account_id)
    JOIN public.accounts f ON f.id = h.from_account_id
   WHERE h.id = p_id AND h.account_id = h.from_account_id
     AND (s.account_id = tenancy.account_id() OR public.account_handover_standing(h.id) <> 'gone')
     AND (h.to_email = public.account_confirmed_email()
          OR (tenancy.account_id() IN (h.from_account_id, h.to_account_id)
              AND (tenancy.caller_is_account_owner() OR (tenancy.sub_account_id() = h.client_id AND public.account_caller_owns_here())))
          OR EXISTS (
            SELECT 1 FROM public.approvals a
             WHERE a.account_id = tenancy.account_id() AND a.tool IN ('handovers.accept', 'handovers.cancel') AND a.input->>'id' = p_id::text
               AND (a.sub_account_id = ANY (tenancy.sub_account_ids()) OR (a.sub_account_id IS NULL AND tenancy.sub_account_id() IS NULL))
               AND (tenancy.principal_kind() = 'user' OR (a.principal_kind = tenancy.principal_kind() AND a.principal_id = tenancy.principal_id()))
               AND public.approval_in_reach(a.named_sub_accounts, a.filer_reach)
               AND (a.account_id IN (h.from_account_id, h.to_account_id)
                    OR h.to_email = public.account_confirmed_email_of(a.account_id, coalesce(a.on_behalf_of::text, a.principal_id)))
          ));
END
$$;
REVOKE ALL ON FUNCTION public.account_handover_said(uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.account_handover_said(uuid) TO mados_app;

CREATE FUNCTION public.account_handover_answer(p_id uuid, p_take boolean, p_secret text) RETURNS text
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v_me uuid := tenancy.account_id();
  v_owner boolean := coalesce(tenancy.caller_is_account_owner(), false);
  v_row public.handovers%ROWTYPE;
  v_standing text;
  v_done text := CASE WHEN p_take THEN 'accepted' ELSE 'declined' END;
BEGIN
  SELECT * INTO v_row FROM public.handovers h WHERE h.id = p_id AND h.account_id = h.from_account_id FOR UPDATE;
  IF NOT FOUND OR NOT coalesce(v_row.to_email = public.account_confirmed_email() OR (v_row.to_email IS NULL AND v_row.to_account_id = v_me AND v_owner), false) THEN
    RETURN 'not-theirs';
  END IF;
  v_standing := public.account_handover_standing(p_id);
  IF v_standing = 'gone' OR (p_take AND v_standing <> 'open') THEN
    RETURN v_standing;
  END IF;
  IF p_take AND (NOT v_owner OR v_me = v_row.from_account_id) THEN
    RETURN 'no-account';
  END IF;
  IF p_take AND v_row.to_email IS NOT NULL AND v_row.link_hash IS DISTINCT FROM encode(sha256(convert_to(coalesce(p_secret, ''), 'UTF8')), 'hex') THEN
    RETURN 'no-link';
  END IF;
  IF NOT p_take THEN
    UPDATE public.handovers SET status = 'cancelled', version = version + 1 WHERE id = p_id AND account_id IN (v_row.from_account_id, v_row.to_account_id);
    DELETE FROM tenancy.sub_account_moves WHERE sub_account_id = v_row.client_id AND account_id = v_row.from_account_id;
  ELSIF v_row.to_account_id IS NULL THEN
    UPDATE public.handovers SET to_account_id = v_me WHERE id = p_id AND account_id = v_row.account_id;
    INSERT INTO public.handovers (account_id, id, client_id, from_account_id, to_account_id, to_email, kind, status, preview, version, created_at)
      VALUES (v_me, p_id, v_row.client_id, v_row.from_account_id, v_me, v_row.to_email, v_row.kind, 'open', v_row.preview, v_row.version, v_row.created_at);
    INSERT INTO tenancy.sub_account_moves (sub_account_id, account_id, to_account_id, asked)
      VALUES (v_row.client_id, v_row.from_account_id, v_me, v_row.kind = 'request')
      ON CONFLICT (sub_account_id, account_id) DO UPDATE SET to_account_id = EXCLUDED.to_account_id, asked = EXCLUDED.asked, offered_at = now();
  END IF;
  INSERT INTO public.activity_log (account_id, sub_account_id, id, principal_kind, principal_id, action, action_class, reason)
    SELECT v_row.from_account_id, NULL, gen_random_uuid(), 'system', 'handover', CASE WHEN p_take THEN 'handovers.accept' ELSE 'handovers.cancel' END, 'irreversible',
           format('%s %s %s', coalesce(v_row.to_email, a.name), v_done, s.name)
      FROM public.accounts a, public.sub_accounts s WHERE a.id = v_me AND s.id = v_row.client_id;
  RETURN v_done;
END
$$;
REVOKE ALL ON FUNCTION public.account_handover_answer(uuid, boolean, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.account_handover_answer(uuid, boolean, text) TO mados_app;

CREATE FUNCTION public.account_handover_becomes_own(p_id uuid) RETURNS void
  LANGUAGE sql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
  UPDATE public.accounts a
     SET operating_business_id = (SELECT s.id FROM public.sub_accounts s WHERE s.id = h.client_id AND s.account_id = a.id AND s.deleted_at IS NULL)
    FROM public.handovers h
   WHERE a.id = tenancy.account_id() AND a.kind = 'agency' AND tenancy.sub_account_id() IS NULL AND tenancy.caller_is_account_owner()
     AND h.account_id = a.id AND h.id = p_id AND h.to_account_id = a.id AND h.status IN ('open', 'accepted')
$$;
REVOKE ALL ON FUNCTION public.account_handover_becomes_own(uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.account_handover_becomes_own(uuid) TO mados_app;

CREATE FUNCTION public.account_handover_withdraw(p_sub_account_id uuid) RETURNS integer
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v_from uuid := tenancy.account_id();
  v_here uuid := tenancy.sub_account_id();
  v_ended integer;
BEGIN
  IF NOT coalesce(CASE WHEN v_here IS NULL THEN tenancy.caller_is_account_owner() OR permissions.caller_may_tool('clients.delete')
                       ELSE v_here = p_sub_account_id AND public.account_caller_owns_here() END, false) THEN
    RAISE EXCEPTION 'an offer is withdrawn by its Account, or a request by the Sub-account''s own Owner' USING ERRCODE = 'insufficient_privilege';
  END IF;
  UPDATE public.handovers h SET status = 'cancelled', version = h.version + 1
   WHERE h.from_account_id = v_from AND h.client_id = p_sub_account_id AND h.status = 'open' AND (v_here IS NULL OR h.kind = 'request');
  GET DIAGNOSTICS v_ended = ROW_COUNT;
  IF v_ended > 0 THEN
    DELETE FROM tenancy.sub_account_moves WHERE sub_account_id = p_sub_account_id AND account_id = v_from;
  END IF;
  RETURN v_ended;
END
$$;
REVOKE ALL ON FUNCTION public.account_handover_withdraw(uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.account_handover_withdraw(uuid) TO mados_app;

CREATE FUNCTION public.account_email_in_use(p_email text) RETURNS boolean
  LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
  SELECT EXISTS (SELECT 1 FROM public.account_creations c WHERE c.owner_email = p_email)
      OR EXISTS (
        SELECT 1 FROM public.users u
         WHERE lower(u.email) = p_email
           AND ((u.deactivated_at IS NULL AND EXISTS (SELECT 1 FROM public.account_user_roles r WHERE r.account_id = u.account_id AND r.user_id = u.id AND r.built_in = 'owner'))
                OR NOT EXISTS (SELECT 1 FROM public.handovers h WHERE h.account_id = h.from_account_id AND h.to_email = p_email AND public.account_handover_standing(h.id) <> 'gone'))
      )
$$;
REVOKE ALL ON FUNCTION public.account_email_in_use(text) FROM PUBLIC;

CREATE OR REPLACE FUNCTION accounts_signup_start(p_email text, p_name text, p_account_name text, p_opened_from text, p_token_hash text,
                                                 OUT signup_id uuid, OUT link_expires_at timestamptz, OUT in_use boolean, OUT retry_after integer)
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v_install uuid := public.account_signup_visitor();
  v_email text := lower(btrim(coalesce(p_email, '')));
  v_domain text := split_part(lower(btrim(coalesce(p_email, ''))), '@', 2);
  v_oldest timestamptz;
  v_count integer;
BEGIN
  IF v_email !~ '^[^@[:space:]]+@[^@[:space:]]+$' OR v_domain = '' THEN
    RAISE EXCEPTION 'a sign-up is made with an email address' USING ERRCODE = 'check_violation';
  END IF;
  IF coalesce(p_token_hash, '') !~ '^[0-9a-f]{64}$' THEN
    RAISE EXCEPTION 'a sign-up''s link is kept as its hash' USING ERRCODE = 'check_violation';
  END IF;
  PERFORM pg_advisory_xact_lock(hashtextextended('account-signup-email:' || v_email, 0));
  IF p_opened_from IS NOT NULL THEN
    PERFORM pg_advisory_xact_lock(hashtextextended('account-signup-from:' || p_opened_from, 0));
    SELECT count(*), min(s.created_at) INTO v_count, v_oldest FROM public.account_signups s
     WHERE s.account_id = v_install AND s.opened_from = p_opened_from AND s.created_at > now() - interval '1 hour';
    IF v_count >= 5 THEN
      retry_after := greatest(1, ceil(extract(epoch FROM (v_oldest + interval '1 hour' - now())))::integer);
      RETURN;
    END IF;
  END IF;
  SELECT count(*), min(s.created_at) INTO v_count, v_oldest FROM public.account_signups s
   WHERE s.account_id = v_install AND s.email = v_email AND s.created_at > now() - interval '1 day';
  IF v_count >= 5 THEN
    retry_after := greatest(1, ceil(extract(epoch FROM (v_oldest + interval '1 day' - now())))::integer);
    RETURN;
  END IF;
  in_use := public.account_email_in_use(v_email);
  signup_id := gen_random_uuid();
  link_expires_at := now() + interval '24 hours';
  INSERT INTO public.account_signups (account_id, id, email, email_domain, name, account_name, opened_from, token_hash, expires_at)
  VALUES (v_install, signup_id, v_email, v_domain, btrim(p_name), btrim(p_account_name), p_opened_from,
          CASE WHEN in_use THEN NULL ELSE p_token_hash END, link_expires_at);
END
$$;

CREATE OR REPLACE FUNCTION accounts_signup_verify(p_token_hash text, OUT made_account uuid, OUT made_brand uuid, OUT owner_email text, OUT owner_name text)
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v_install uuid := public.account_signup_visitor();
  v public.account_signups;
  v_made uuid;
  v_brand uuid;
BEGIN
  SELECT * INTO v FROM public.account_signups s WHERE s.account_id = v_install AND s.token_hash = p_token_hash;
  IF NOT FOUND THEN
    RAISE EXCEPTION 'this link is not one of ours' USING ERRCODE = 'no_data_found';
  END IF;
  PERFORM pg_advisory_xact_lock(hashtextextended('account-creation:' || v.email, 0));
  SELECT * INTO v FROM public.account_signups s WHERE s.account_id = v_install AND s.id = v.id FOR UPDATE;
  IF v.used_at IS NOT NULL
     OR EXISTS (SELECT 1 FROM public.account_signups n WHERE n.account_id = v_install AND n.email = v.email AND n.created_at > v.created_at)
     OR public.account_email_in_use(v.email) THEN
    RAISE EXCEPTION 'this link no longer creates an Account' USING ERRCODE = 'no_data_found';
  END IF;
  IF v.expires_at <= now() THEN
    RAISE EXCEPTION 'this link expired; sign up again for a new one' USING ERRCODE = 'invalid_parameter_value';
  END IF;
  SELECT m.made_account, m.made_brand INTO v_made, v_brand FROM public.account_creation_make(v.email, 'signup', v.account_name, v.kind) m;
  UPDATE public.account_signups s SET used_at = now(), made_account = v_made WHERE s.account_id = v_install AND s.id = v.id;
  made_account := v_made;
  made_brand := v_brand;
  owner_email := v.email;
  owner_name := v.name;
END
$$;
