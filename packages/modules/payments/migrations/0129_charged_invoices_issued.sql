-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

WITH charged AS (
  SELECT i.sub_account_id, i.account_id, i.id, gen_random_uuid() AS entry_id, to_jsonb(i) - 'version' AS state
    FROM payments.invoices i
   WHERE i.state = 'draft' AND (i.paid_micros > 0 OR i.processing_micros > 0)
     FOR UPDATE
), issued AS (
  UPDATE payments.invoices i SET state = 'sent', version = i.version + 1
    FROM charged c
   WHERE i.sub_account_id = c.sub_account_id AND i.account_id = c.account_id AND i.id = c.id
  RETURNING i.*, c.entry_id, c.state AS was
), entries AS (
  INSERT INTO public.activity_log (account_id, sub_account_id, id, principal_kind, principal_id, action, action_class, reason)
  SELECT account_id, sub_account_id, entry_id, 'system', 'payments.charged-invoices', 'payments.invoices.schedules.issue', 'irreversible',
         'Its saved card was charged, so this invoice is issued and no longer a draft.'
    FROM issued
), lines AS (
  INSERT INTO public.activity_log_lines (account_id, entry_id, line, sub_account_id, record_kind, record_id, relation, before, after, version_before, version_after)
  SELECT account_id, entry_id, 0, sub_account_id, 'invoice', id, 'payments.invoices', was, was || '{"state": "sent"}', version - 1, version
    FROM issued
), changes AS (
  INSERT INTO public.outbox_events (event_id, account_id, sub_account_id, kind, record_kind, record_id, record_version, tombstone, activity_id)
  SELECT gen_random_uuid(), account_id, sub_account_id, 'change', 'invoice', id, version, false, entry_id
    FROM issued
), told AS (
  SELECT i.*, EXISTS (SELECT 1 FROM payments.payments p
                       WHERE p.sub_account_id = i.sub_account_id AND p.account_id = i.account_id AND p.invoice_id = i.id
                         AND p.status IN ('succeeded', 'processing') AND p.contact_id <> i.contact_id) AS moved
    FROM issued i
   WHERE i.deleted_at IS NULL AND (i.processing_micros > 0 OR i.refunded_micros < i.paid_micros)
)
INSERT INTO public.outbox_events (event_id, account_id, sub_account_id, kind, record_kind, record_id, event_type, schema_version, data, activity_id)
SELECT gen_random_uuid(), account_id, sub_account_id, 'business', 'invoice', id, 'payments.invoice.unsent', 1,
       jsonb_build_object('invoiceId', id, 'contactId', contact_id, 'attention', jsonb_build_object(
         'key', 'invoice-unsent:' || id, 'kind', 'invoice-unsent',
         'title', 'The recurring invoice ' || number || ' was not sent',
         'detail', CASE WHEN paid_micros >= total_micros THEN 'It is paid.' WHEN paid_micros > 0 THEN 'It is partly paid.' ELSE 'Its payment has started.' END
           || CASE WHEN refunded_micros > 0 THEN ' Part of the payment was refunded.' ELSE '' END
           || CASE WHEN moved THEN ' Its Contact was changed after the payment.' ELSE '' END,
         'about', jsonb_build_object('kind', 'invoice', 'id', id),
         'fix', jsonb_build_object('label', 'Send invoice', 'tool', CASE WHEN NOT moved THEN 'payments.invoices.send' END,
           'input', CASE WHEN NOT moved THEN jsonb_build_object('ids', jsonb_build_array(id), 'channels', jsonb_build_array('email')) END, 'url', NULL),
         'deadline', NULL,
         'right', jsonb_build_object('module', 'payments', 'action', 'create'))),
       entry_id
  FROM told;
