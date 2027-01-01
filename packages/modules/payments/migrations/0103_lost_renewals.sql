-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

INSERT INTO engine.scheduled_event (sub_account_id, account_id, key, type, record_kind, record_id, data, run_at, tool)
SELECT s.sub_account_id, s.account_id, 'payments.subscription-lost:' || s.id, 'payments.subscription.renewal-lost', 'subscription', s.id,
       jsonb_build_object('subscriptionId', s.id), now() + interval '1 hour', 'payments.subscriptions.replan'
  FROM payments.subscriptions s
 WHERE s.status <> 'cancelled' AND s.deleted_at IS NULL
   AND NOT EXISTS (SELECT 1 FROM engine.scheduled_event e
                    WHERE e.sub_account_id = s.sub_account_id AND e.account_id = s.account_id AND e.key = 'payments.subscription-renew:' || s.id)
ON CONFLICT (sub_account_id, account_id, key) DO NOTHING;
