-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE record_files
  ADD COLUMN original_id uuid,
  ADD COLUMN erased_at timestamptz,
  ADD FOREIGN KEY (sub_account_id, account_id, original_id) REFERENCES record_files (sub_account_id, account_id, id);
CREATE INDEX record_files_by_original ON record_files (sub_account_id, original_id) WHERE original_id IS NOT NULL;

CREATE OR REPLACE FUNCTION public.record_erase_shared(p_sub_account uuid, p_account uuid, p_record uuid, OUT erased_ids uuid[], OUT record_version bigint)
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
DECLARE
  v_files uuid[];
  v_keys text[];
  v_notes uuid[];
  v_lonely uuid[];
BEGIN
  UPDATE public.record_state SET owner_id = NULL, fields = '{}', updated_at = now()
   WHERE sub_account_id = p_sub_account AND account_id = p_account AND record_id = p_record;
  DELETE FROM public.custom_field_index WHERE sub_account_id = p_sub_account AND account_id = p_account AND record_id = p_record;
  DELETE FROM public.record_followers WHERE sub_account_id = p_sub_account AND account_id = p_account AND record_id = p_record;
  DELETE FROM public.record_tags WHERE sub_account_id = p_sub_account AND account_id = p_account AND record_id = p_record;
  UPDATE public.record_links SET deleted_at = coalesce(deleted_at, now()), version = record_links.version + 1
   WHERE sub_account_id = p_sub_account AND account_id = p_account AND (from_id = p_record OR to_id = p_record);
  WITH gone AS (
    UPDATE public.record_files SET name = 'erased', deleted_at = coalesce(deleted_at, now()), erased_at = now(), version = record_files.version + 1
     WHERE sub_account_id = p_sub_account AND account_id = p_account AND record_id = p_record
     RETURNING id, storage_key, original_id)
  SELECT coalesce(array_agg(id), '{}'), coalesce(array_agg(storage_key) FILTER (WHERE original_id IS NULL), '{}') INTO v_files, v_keys FROM gone;
  IF cardinality(v_keys) > 0 THEN
    WITH gone AS (
      UPDATE public.record_files SET name = 'erased', erased_at = now(), version = record_files.version + 1
       WHERE sub_account_id = p_sub_account AND account_id = p_account AND original_id = ANY (v_files) AND erased_at IS NULL
       RETURNING id)
    SELECT v_files || coalesce(array_agg(id), '{}') INTO v_files FROM gone;
    UPDATE public.record_file_blobs SET content = '\x'::bytea
     WHERE sub_account_id = p_sub_account AND account_id = p_account AND storage_key = ANY (v_keys);
  END IF;
  WITH gone AS (
    DELETE FROM public.record_note_records WHERE sub_account_id = p_sub_account AND account_id = p_account AND record_id = p_record
    RETURNING note_id)
  SELECT coalesce(array_agg(note_id), '{}') INTO v_notes FROM gone;
  WITH gone AS (
    UPDATE public.record_notes n SET body = '', deleted_at = coalesce(n.deleted_at, now()), version = n.version + 1
     WHERE n.sub_account_id = p_sub_account AND n.account_id = p_account AND n.id = ANY (v_notes)
       AND NOT EXISTS (SELECT 1 FROM public.record_note_records o WHERE o.sub_account_id = n.sub_account_id AND o.account_id = n.account_id AND o.note_id = n.id)
     RETURNING n.id)
  SELECT coalesce(array_agg(id), '{}') INTO v_lonely FROM gone;
  UPDATE public.records SET deleted_at = coalesce(deleted_at, now()), version = records.version + 1
   WHERE sub_account_id = p_sub_account AND account_id = p_account AND id = p_record
   RETURNING records.version INTO record_version;
  erased_ids := ARRAY(SELECT DISTINCT x FROM unnest(v_lonely || v_files) AS x);
  record_version := coalesce(record_version, 0);
END
$$;
