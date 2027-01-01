-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

DO $$
DECLARE
  v_gone integer;
  v_stay integer;
BEGIN
  WITH held AS MATERIALIZED (
    SELECT account_id, sub_account_id FROM engine.restored_work
    UNION SELECT account_id, sub_account_id FROM activity_log WHERE action = 'restored-work.drop'
  )
  DELETE FROM engine.scheduled_event e
   WHERE e.key LIKE 'payments.subscription-lost:%' AND e.tool = 'payments.subscriptions.replan'
     AND (EXISTS (SELECT 1 FROM held h WHERE h.account_id = e.account_id AND coalesce(h.sub_account_id, e.sub_account_id) = e.sub_account_id)
          OR NOT EXISTS (SELECT 1 FROM payments.subscriptions s LEFT JOIN payments.settings p ON p.sub_account_id = s.sub_account_id AND p.account_id = s.account_id
                          WHERE s.sub_account_id = e.sub_account_id AND s.account_id = e.account_id AND s.id = e.record_id AND s.deleted_at IS NULL AND s.status <> 'cancelled'
                            AND (s.status IN ('active', 'moving') OR s.cancel_at_period_end OR s.moved_to_id IS NOT NULL OR s.status = 'paused' AND s.resumes_on IS NOT NULL
                                 OR s.status = 'past-due' AND (s.retrying OR s.retry_count < coalesce(cardinality(p.retry_days), 3)))));
  GET DIAGNOSTICS v_gone = ROW_COUNT;
  SELECT count(*) INTO v_stay FROM engine.scheduled_event WHERE key LIKE 'payments.subscription-lost:%';
  RAISE WARNING 'looks at lost renewals: % removed, % stay', v_gone, v_stay;
END
$$;
