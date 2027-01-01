-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

DO $$
DECLARE
  v_back text;
BEGIN
  WITH want (sub_account_id, account_id, key, type, record_kind, record_id, data, due, tool) AS (
    SELECT sub_account_id, account_id, 'payments.invoice-schedule-lost:' || id, 'payments.invoice-schedule-lost', 'invoice-schedule', id, jsonb_build_object('scheduleId', id), NULL::timestamptz, 'payments.invoices.schedules.replan'
      FROM payments.schedules s WHERE deleted_at IS NULL AND (count IS NULL OR cardinality(issued_invoice_ids) < count)
       AND (ends_on IS NULL OR starts_on + cardinality(issued_invoice_ids) * every * ('1 ' || interval)::interval <= ends_on)
       AND NOT EXISTS (SELECT 1 FROM engine.scheduled_event e WHERE e.sub_account_id = s.sub_account_id AND e.account_id = s.account_id AND e.key = 'payments.invoice-schedule:' || s.id)
    UNION ALL
    SELECT sub_account_id, account_id, 'payments.subscription-lost:' || id, 'payments.subscription.renewal-lost', 'subscription', id, jsonb_build_object('subscriptionId', id), NULL, 'payments.subscriptions.replan'
      FROM payments.subscriptions s WHERE status = 'paused' AND resumes_on IS NOT NULL AND deleted_at IS NULL
       AND NOT EXISTS (SELECT 1 FROM engine.scheduled_event e WHERE e.sub_account_id = s.sub_account_id AND e.account_id = s.account_id AND e.key = 'payments.subscription-renew:' || s.id)
    UNION ALL
    SELECT sub_account_id, account_id, 'payments.order-release:' || order_id, 'payments.order-unpaid-due', 'order', order_id, jsonb_build_object('orderId', order_id), NULL, 'payments.orders.release-unpaid'
      FROM payments.payments p WHERE status = 'processing' AND payment_account_id IS NULL AND provider_key IS NULL AND provider_payment_id IS NULL AND method IN ('cash', 'check', 'bank-transfer') AND deleted_at IS NULL
       AND EXISTS (SELECT 1 FROM payments.orders o, jsonb_array_elements(CASE jsonb_typeof(o.lines) WHEN 'array' THEN o.lines ELSE '[]' END) l WHERE o.sub_account_id = p.sub_account_id AND o.account_id = p.account_id AND o.id = p.order_id AND o.deleted_at IS NULL
                    AND coalesce(l ->> 'variantId', '') <> '' AND coalesce(l ->> 'stockTaken', l ->> 'quantity')::numeric > 0)
    UNION ALL
    SELECT s.sub_account_id, s.account_id, 'client-plans.' || e.kind || '-end:' || s.id, 'client-plans.subscription-period-end-due', 'plan-subscription', s.id, jsonb_build_object('kind', e.kind, 'at', to_char(e.at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')), greatest(e.at, now() + interval '1 hour'), 'client-plans.subscriptions.period-end'
      FROM plan_subscriptions s, LATERAL (VALUES ('trial', 'trialing', s.current_period_end), ('cancel', 'cancelling', s.cancel_at)) e (kind, status, at) WHERE s.status = e.status AND e.at IS NOT NULL
    UNION ALL
    SELECT sub_account_id, account_id, 'reselling.subscription-end:' || id, 'reselling.subscription-end-due', 'resale-subscription', id, '{}', greatest(cancel_at, now() + interval '1 hour'), 'reselling.subscriptions.end'
      FROM resale_subscriptions WHERE status = 'cancelling' AND cancel_at IS NOT NULL
    UNION ALL
    SELECT o.sub_account_id, o.account_id, 'phone.month:' || o.id, 'phone.month-due', o.kind, o.id,
           jsonb_build_object('kind', o.kind, 'id', o.id, 'item', o.item, 'from', to_char(o.at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'), 'n', m.n, 'phase', 'charge'), m.start, 'phone.months.charge'
      FROM (SELECT n.id, n.account_id, n.sub_account_id, 'number' AS kind, 'number.' || (n.data ->> 'type') || '.month' || coalesce('.' || lower(nullif(n.data ->> 'country', 'US')), '') AS item,
                   coalesce((n.data ->> 'monthsFrom')::timestamptz, greatest(n.created_at, (
                     SELECT max(e.at) FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
                      WHERE l.account_id = n.account_id AND l.record_kind = 'phone-number' AND l.record_id = n.id
                        AND ((l.before -> 'data' ->> 'status' = 'released' AND l.after -> 'data' ->> 'status' = 'active')
                          OR (l.before ->> 'subAccountId' IS NOT NULL AND l.after ->> 'subAccountId' IS NOT NULL AND l.before ->> 'subAccountId' IS DISTINCT FROM l.after ->> 'subAccountId'))))) AS at
              FROM phone.objects n
             WHERE n.kind = 'number' AND n.deleted_at IS NULL AND n.sub_account_id IS NOT NULL
               AND n.data ->> 'status' = 'active' AND n.data ->> 'source' IN ('bought', 'ported') AND coalesce(n.data ->> 'channel', '') <> 'whatsapp'
            UNION ALL
            SELECT c.id, c.account_id, c.sub_account_id, 'campaign', 'a2p.campaign.month.standard',
                   coalesce((SELECT max(e.at) FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
                              WHERE l.account_id = c.account_id AND l.record_kind = 'phone-campaign' AND l.record_id = c.id AND l.after -> 'data' ->> 'status' = 'approved'
                                AND coalesce(l.before -> 'data' ->> 'status', '') <> 'approved' AND coalesce(l.before -> 'data' ->> 'standing', '') <> 'suspended'), c.created_at)
              FROM phone.objects c
             WHERE c.kind = 'campaign' AND c.deleted_at IS NULL AND c.sub_account_id IS NOT NULL AND (c.data ->> 'status' = 'approved' OR c.data ->> 'standing' = 'suspended')) o,
           LATERAL (SELECT o.at AT TIME ZONE 'UTC' AS utc) a,
           LATERAL (SELECT c.n, c.start FROM (
                      SELECT s.n, (date_trunc('month', a.utc) + make_interval(months => s.n)
                                   + make_interval(days => (SELECT least(extract(day FROM a.utc)::int, min(extract(day FROM date_trunc('month', a.utc) + make_interval(months => k + 1) - interval '1 day'))::int)
                                                              FROM generate_series(1, s.n) AS k) - 1)
                                   + (a.utc - date_trunc('day', a.utc))) AT TIME ZONE 'UTC' AS start
                        FROM generate_series(1, (extract(year FROM age(now(), o.at)) * 12 + extract(month FROM age(now(), o.at)))::int + 2) AS s(n)) c
                     WHERE c.start > now() ORDER BY c.n LIMIT 1) m
    UNION ALL
    SELECT sub_account_id, account_id, 'reports.schedule-run:' || id, 'reports.schedule-due', 'report-schedule', id, jsonb_build_object('scheduleId', id, 'lost', true), greatest(next_run_at, now() + interval '1 hour'), CASE WHEN sub_account_id IS NULL THEN 'reports.schedules.rollup.run' ELSE 'reports.schedules.run' END
      FROM report_schedules WHERE status = 'active' AND next_run_at IS NOT NULL AND deleted_at IS NULL AND (sub_account_id IS NOT NULL OR client_ids IS NOT NULL)
    UNION ALL
    SELECT sub_account_id, account_id, 'ai.routine:' || id, 'ai.routine-due', NULL, NULL, jsonb_build_object('routineId', id, 'lost', true), greatest(next_run_at, now() + interval '1 hour'), CASE WHEN sub_account_id IS NULL THEN 'routines.account.due' ELSE 'routines.due' END
      FROM ai_routines WHERE status = 'active' AND next_run_at IS NOT NULL AND deleted_at IS NULL AND NOT trashed
    UNION ALL
    SELECT w.sub_account_id, w.account_id, 'workflows.timed:' || w.id || ':' || (t ->> 'id'), 'workflows.timed.due', NULL, NULL, jsonb_build_object('workflowId', w.id, 'triggerId', t ->> 'id', 'at', to_char((now() + interval '1 year') AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')), NULL, 'workflows.timed.fire'
      FROM workflows w JOIN workflow_versions v ON v.account_id = w.account_id AND v.workflow_id = w.id AND v.number = w.live_version, jsonb_array_elements(CASE jsonb_typeof(v.definition -> 'triggers') WHEN 'array' THEN v.definition -> 'triggers' ELSE '[]' END) t
     WHERE w.status IN ('published', 'paused') AND w.deleted_at IS NULL AND w.sub_account_id IS NOT NULL AND t ->> 'kind' = 'schedule' AND t -> 'options' ->> 'every' <> 'once'
    UNION ALL
    SELECT sub_account_id, account_id, 'task-series:' || id, 'tasks.occurrence-due', 'task-series', id, jsonb_build_object('seriesId', id, 'at', to_char(next_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')), greatest(next_at, now() + interval '1 hour'), 'tasks.recurrences.fire'
      FROM task_series WHERE active AND next_at IS NOT NULL AND deleted_at IS NULL
    UNION ALL
    SELECT sub_account_id, account_id, 'conversation-snooze:' || id, 'conversations.snooze-ended', NULL, NULL, jsonb_build_object('conversationId', id, 'until', to_char(snoozed_until AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')), greatest(snoozed_until, now() + interval '1 hour'), 'conversations.snooze.end'
      FROM conversations WHERE status = 'snoozed' AND snoozed_until IS NOT NULL AND deleted_at IS NULL
    UNION ALL
    SELECT sub_account_id, account_id, 'social.queues.run:' || id, 'social.queues.slot-due', NULL, NULL, jsonb_build_object('queueId', id), next_at, 'social.queues.run'
      FROM social_queues WHERE active AND next_at IS NOT NULL AND deleted_at IS NULL
    UNION ALL
    SELECT sub_account_id, account_id, 'email-campaigns.rss.check:' || id, 'email-campaigns.rss.check-due', NULL, NULL, jsonb_build_object('campaignId', id), next_check_at, 'email-campaigns.rss.check'
      FROM email_rss_campaigns WHERE status = 'active' AND deleted_at IS NULL
    UNION ALL
    SELECT sub_account_id, account_id, 'social.feeds.check:' || id, 'social.feeds.check-due', NULL, NULL, jsonb_build_object('feedId', id), NULL, 'social.feeds.check'
      FROM social_feeds WHERE active AND deleted_at IS NULL
    UNION ALL
    SELECT sub_account_id, account_id, 'social-accounts.sync:' || id, 'social-accounts.sync-due', NULL, NULL, jsonb_build_object('accountId', id), NULL, 'social-accounts.sync'
      FROM social_accounts WHERE status = 'connected'
    UNION ALL
    SELECT sub_account_id, account_id, 'ad-accounts.sync:' || id, 'ad-accounts.sync-due', NULL, NULL, jsonb_build_object('adAccountId', id), NULL, 'ad-accounts.sync'
      FROM ad_accounts WHERE status = 'connected'
    UNION ALL
    SELECT a.sub_account_id, a.account_id, 'ad-audiences.refresh:' || a.id, 'ad-audiences.refresh-due', NULL, NULL, jsonb_build_object('audienceId', a.id), NULL, 'ad-audiences.refresh'
      FROM ad_audiences a JOIN ad_accounts c ON c.sub_account_id = a.sub_account_id AND c.account_id = a.account_id AND c.id = a.ad_account_id AND c.status = 'connected' WHERE a.deleted_at IS NULL
    UNION ALL
    SELECT sub_account_id, account_id, 'ad-rules.check:' || id, 'ad-rules.check-due', NULL, NULL, jsonb_build_object('ruleId', id), NULL, 'ad-rules.check'
      FROM ad_rules WHERE active AND deleted_at IS NULL
    UNION ALL
    SELECT sub_account_id, account_id, 'review-sources.sync:' || id, 'review-sources.sync-due', NULL, NULL, jsonb_build_object('sourceId', id), NULL, 'review-sources.sync'
      FROM review_sources WHERE status = 'connected'
    UNION ALL
    SELECT DISTINCT sub_account_id, account_id, 'reputation-competitors', 'reputation.competitors.refresh-due', NULL, NULL::uuid, '{}'::jsonb, NULL::timestamptz, 'reputation.competitors.refresh'
      FROM reputation_competitors WHERE deleted_at IS NULL
    UNION ALL
    SELECT sub_account_id, account_id, 'kb-refresh:' || id, 'knowledge-bases.refresh', 'knowledge-source', id, jsonb_build_object('sourceId', id), NULL, 'knowledge-bases.crawl.refresh'
      FROM ai_knowledge_sources WHERE site ->> 'refresh' IN ('daily', 'weekly', 'monthly') AND removed_at IS NULL
    UNION ALL
    SELECT sub_account_id, account_id, 'own-provider-health:' || id, 'own-providers.health-due', 'own-provider', id, '{}', NULL, CASE WHEN sub_account_id IS NULL THEN 'own-providers.account-recheck' ELSE 'own-providers.recheck' END
      FROM platform_objects WHERE kind = 'own-provider' AND deleted_at IS NULL AND data ->> 'status' <> 'disconnected' AND coalesce(data ->> 'secretId', '') <> ''
  ), held AS MATERIALIZED (
    SELECT account_id, sub_account_id FROM engine.restored_work
    UNION SELECT account_id, sub_account_id FROM activity_log WHERE action = 'restored-work.drop'
  ), back AS (
    INSERT INTO engine.scheduled_event (sub_account_id, account_id, key, type, record_kind, record_id, data, run_at, tool, missed_at)
    SELECT sub_account_id, account_id, key, type, record_kind, record_id, data,
           coalesce(due + greatest(ceil(extract(epoch FROM now() - due) / 604800), 0) * interval '7 days', now() + interval '1 hour'), tool,
           CASE WHEN data ? 'lost' AND due = now() + interval '1 hour' THEN due END
      FROM want w
     WHERE NOT EXISTS (SELECT 1 FROM held h WHERE h.account_id = w.account_id AND coalesce(h.sub_account_id, w.sub_account_id) = w.sub_account_id)
    ON CONFLICT (sub_account_id, account_id, key) DO NOTHING
    RETURNING scheduled_event.tool
  )
  SELECT string_agg(format('%s %s', tool, n), ', ' ORDER BY tool) INTO v_back FROM (SELECT tool, count(*) AS n FROM back GROUP BY tool) x;
  RAISE WARNING 'timed jobs brought back: %', coalesce(v_back, 'none');
END
$$;
