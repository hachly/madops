-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE conversations_text_days (
  account_id uuid NOT NULL REFERENCES accounts (id),
  day date NOT NULL,
  texts integer NOT NULL DEFAULT 0 CHECK (texts >= 0),
  PRIMARY KEY (account_id, day)
);
ALTER TABLE conversations_text_days ENABLE ROW LEVEL SECURITY;
ALTER TABLE conversations_text_days FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON conversations_text_days TO mados_migrator USING (true) WITH CHECK (true);

CREATE FUNCTION public.conversations_text_counted(p_sub uuid, p_account uuid, p_message uuid, p_state text) RETURNS boolean
  LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT p_state NOT IN ('refused', 'cancelled', 'blocked')
       AND EXISTS (SELECT 1 FROM public.accounts a WHERE a.id = p_account AND a.created_at > pg_catalog.now() - interval '90 days')
       AND EXISTS (
         SELECT 1 FROM public.messages m
           JOIN public.channel_accounts c ON c.sub_account_id = m.sub_account_id AND c.account_id = m.account_id AND c.id = m.channel_account_id
          WHERE m.sub_account_id = p_sub AND m.account_id = p_account AND m.id = p_message
            AND m.direction = 'outbound' AND m.channel IN ('sms', 'mms') AND NOT c.own_account
       )
  $$;
REVOKE ALL ON FUNCTION public.conversations_text_counted(uuid, uuid, uuid, text) FROM PUBLIC;

CREATE FUNCTION public.conversations_text_days_keep() RETURNS trigger
  LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
  AS $$
  DECLARE
    v_old boolean := false;
    v_new boolean := false;
  BEGIN
    IF TG_OP IN ('UPDATE', 'DELETE') THEN
      v_old := public.conversations_text_counted(OLD.sub_account_id, OLD.account_id, OLD.message_id, OLD.state);
    END IF;
    IF TG_OP IN ('INSERT', 'UPDATE') THEN
      v_new := public.conversations_text_counted(NEW.sub_account_id, NEW.account_id, NEW.message_id, NEW.state);
    END IF;
    IF TG_OP = 'UPDATE' AND v_old AND v_new AND OLD.account_id = NEW.account_id
       AND (OLD.due_at AT TIME ZONE 'UTC')::date = (NEW.due_at AT TIME ZONE 'UTC')::date THEN
      RETURN NULL;
    END IF;
    IF v_old THEN
      UPDATE public.conversations_text_days SET texts = GREATEST(texts - 1, 0)
       WHERE account_id = OLD.account_id AND day = (OLD.due_at AT TIME ZONE 'UTC')::date;
    END IF;
    IF v_new THEN
      INSERT INTO public.conversations_text_days (account_id, day, texts) VALUES (NEW.account_id, (NEW.due_at AT TIME ZONE 'UTC')::date, 1)
        ON CONFLICT (account_id, day) DO UPDATE SET texts = public.conversations_text_days.texts + 1;
    END IF;
    RETURN NULL;
  END
  $$;
REVOKE ALL ON FUNCTION public.conversations_text_days_keep() FROM PUBLIC;

CREATE TRIGGER message_dispatches_text_days
  AFTER INSERT OR DELETE OR UPDATE OF state, due_at, account_id ON message_dispatches
  FOR EACH ROW EXECUTE FUNCTION public.conversations_text_days_keep();

INSERT INTO conversations_text_days (account_id, day, texts)
SELECT d.account_id, (d.due_at AT TIME ZONE 'UTC')::date, count(*)::integer
  FROM message_dispatches d
  JOIN accounts a ON a.id = d.account_id AND a.created_at > now() - interval '90 days'
  JOIN messages m ON m.sub_account_id = d.sub_account_id AND m.account_id = d.account_id AND m.id = d.message_id
  JOIN channel_accounts c ON c.sub_account_id = m.sub_account_id AND c.account_id = m.account_id AND c.id = m.channel_account_id
 WHERE m.direction = 'outbound' AND m.channel IN ('sms', 'mms') AND NOT c.own_account AND d.state NOT IN ('refused', 'cancelled', 'blocked')
 GROUP BY 1, 2;

CREATE OR REPLACE FUNCTION public.conversations_text_volume(p_new_days integer, p_days integer)
  RETURNS TABLE (account_made timestamptz, first_day date, today date, counts integer[], per_day integer[])
  LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
  AS $$
  DECLARE
    t tenancy.tenant := tenancy.current();
    v_account uuid := t.account_id;
    v_made timestamptz;
    v_today date := (pg_catalog.now() AT TIME ZONE 'UTC')::date;
    v_days integer := LEAST(GREATEST(COALESCE(p_days, 1), 1), 31);
  BEGIN
    IF NOT (t.principal_kind IN ('system', 'provider', 'live-ai-agent')
            OR permissions.caller_may_tool('conversations.send') OR permissions.caller_may_tool('conversations.texting-volume.get')) THEN
      RETURN;
    END IF;
    SELECT a.created_at INTO v_made FROM public.accounts a WHERE a.id = v_account;
    IF v_made IS NULL OR v_made + pg_catalog.make_interval(days => LEAST(GREATEST(COALESCE(p_new_days, 0), 0), 90)) <= pg_catalog.now() THEN
      RETURN;
    END IF;
    RETURN QUERY
      SELECT v_made,
             (SELECT pg_catalog.min(x.day) FROM public.conversations_text_days x WHERE x.account_id = v_account AND x.texts > 0),
             v_today,
             ARRAY(SELECT COALESCE((SELECT x.texts FROM public.conversations_text_days x WHERE x.account_id = v_account AND x.day = v_today + g.i), 0)
                     FROM pg_catalog.generate_series(0, v_days - 1) AS g(i) ORDER BY g.i),
             (SELECT r.per_day FROM public.conversations_text_ramps r WHERE r.account_id = v_account);
  END
  $$;

CREATE FUNCTION public.conversations_text_day_hold(p_day date) RETURNS integer
  LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
  AS $$
  DECLARE
    t tenancy.tenant := tenancy.current();
    v_texts integer;
  BEGIN
    IF t.account_id IS NULL OR p_day IS NULL OR NOT (t.principal_kind IN ('system', 'provider', 'live-ai-agent') OR permissions.caller_may_tool('conversations.send')) THEN
      RETURN NULL;
    END IF;
    INSERT INTO public.conversations_text_days (account_id, day) VALUES (t.account_id, p_day) ON CONFLICT (account_id, day) DO NOTHING;
    SELECT x.texts INTO v_texts FROM public.conversations_text_days x WHERE x.account_id = t.account_id AND x.day = p_day FOR UPDATE;
    RETURN v_texts;
  END
  $$;
REVOKE ALL ON FUNCTION public.conversations_text_day_hold(date) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.conversations_text_day_hold(date) TO mados_app;
