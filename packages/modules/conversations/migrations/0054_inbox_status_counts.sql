-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

-- Drain writers that lock a conversation FOR UPDATE before inserting a message.
LOCK TABLE public.conversations IN EXCLUSIVE MODE;
ALTER TABLE public.conversation_counts ADD COLUMN status text NOT NULL DEFAULT 'open';

-- Split the existing totals without changing what earlier releases sum.
WITH moved AS (
  SELECT sub_account_id, account_id, status, count(*) AS shown, count(*) FILTER (WHERE unread_count > 0) AS unread
  FROM public.conversations
  WHERE deleted_at IS NULL AND status NOT IN ('open', 'spam') AND last_message_id IS NOT NULL
  GROUP BY 1, 2, 3
)
INSERT INTO public.conversation_counts (sub_account_id, account_id, status, shown, unread)
  SELECT sub_account_id, account_id, status, shown, unread FROM moved
  UNION ALL
  SELECT sub_account_id, account_id, 'open', -sum(shown), -sum(unread) FROM moved GROUP BY 1, 2;

CREATE OR REPLACE FUNCTION public.conversation_counts_fold(p_sub_account_id uuid, p_account_id uuid) RETURNS void
  LANGUAGE plpgsql
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  IF (SELECT count(*) FROM public.conversation_counts WHERE sub_account_id = p_sub_account_id AND account_id = p_account_id) > 32
     AND pg_try_advisory_xact_lock(hashtextextended('conversation_counts:' || p_sub_account_id::text, 0)) THEN
    WITH gone AS (
      DELETE FROM public.conversation_counts WHERE sub_account_id = p_sub_account_id AND account_id = p_account_id RETURNING status, shown, unread)
    INSERT INTO public.conversation_counts (sub_account_id, account_id, status, shown, unread)
      SELECT p_sub_account_id, p_account_id, status, sum(shown), sum(unread) FROM gone
      GROUP BY status HAVING sum(shown) <> 0 OR sum(unread) <> 0;
  END IF;
END
$$;
REVOKE ALL ON FUNCTION public.conversation_counts_fold(uuid, uuid) FROM PUBLIC;

CREATE OR REPLACE FUNCTION public.conversation_counts_added() RETURNS trigger
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  INSERT INTO public.conversation_counts (sub_account_id, account_id, status, shown, unread)
    SELECT sub_account_id, account_id, status, count(*), count(*) FILTER (WHERE unread_count > 0)
    FROM added WHERE deleted_at IS NULL AND status <> 'spam' AND last_message_id IS NOT NULL
    GROUP BY 1, 2, 3;
  IF FOUND THEN
    PERFORM public.conversation_counts_fold(k.sub_account_id, k.account_id) FROM (SELECT DISTINCT sub_account_id, account_id FROM added) k;
  END IF;
  RETURN NULL;
END
$$;

CREATE OR REPLACE FUNCTION public.conversation_counts_changed() RETURNS trigger
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  INSERT INTO public.conversation_counts (sub_account_id, account_id, status, shown, unread)
    SELECT n.sub_account_id, n.account_id, d.status, sum(d.step), sum(d.unread)
    FROM new_rows n JOIN old_rows o ON o.id = n.id AND o.sub_account_id = n.sub_account_id
    CROSS JOIN LATERAL (VALUES
      (n.status, n.deleted_at, n.last_message_id,  1,  (n.unread_count > 0)::int),
      (o.status, o.deleted_at, o.last_message_id, -1, -(o.unread_count > 0)::int)
    ) AS d(status, deleted_at, last_message_id, step, unread)
    WHERE d.deleted_at IS NULL AND d.status <> 'spam' AND d.last_message_id IS NOT NULL
    GROUP BY 1, 2, 3 HAVING sum(d.step) <> 0 OR sum(d.unread) <> 0;
  IF FOUND THEN
    PERFORM public.conversation_counts_fold(k.sub_account_id, k.account_id)
      FROM (SELECT DISTINCT n.sub_account_id, n.account_id FROM new_rows n) k;
  END IF;
  RETURN NULL;
END
$$;

CREATE OR REPLACE FUNCTION public.conversation_counts_removed() RETURNS trigger
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  INSERT INTO public.conversation_counts (sub_account_id, account_id, status, shown, unread)
    SELECT sub_account_id, account_id, status, -count(*), -count(*) FILTER (WHERE unread_count > 0)
    FROM removed WHERE deleted_at IS NULL AND status <> 'spam' AND last_message_id IS NOT NULL
    GROUP BY 1, 2, 3;
  IF FOUND THEN
    PERFORM public.conversation_counts_fold(k.sub_account_id, k.account_id) FROM (SELECT DISTINCT sub_account_id, account_id FROM removed) k;
  END IF;
  RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION public.conversation_counts_added() FROM PUBLIC;
REVOKE ALL ON FUNCTION public.conversation_counts_changed() FROM PUBLIC;
REVOKE ALL ON FUNCTION public.conversation_counts_removed() FROM PUBLIC;
