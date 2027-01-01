-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE public.plan_payments ADD COLUMN repeats_paid_receipt uuid;
COMMENT ON COLUMN public.plan_payments.repeats_paid_receipt IS
  'The original ledger row for an identical paid receipt reported again before payment-level deduplication.';

WITH original_signup AS (
  SELECT p.account_id, p.sub_account_id, p.id, (array_agg(DISTINCT q.payment_account_id))[1] AS seller
  FROM public.plan_payments p JOIN public.plan_signups q
    ON q.account_id = p.account_id AND q.sub_account_id = p.sub_account_id AND q.paid_provider = p.provider
   AND q.paid_event_id = p.event_id AND q.paid_payment_id = p.provider_payment_id
   AND q.paid_amount_micros = p.amount_micros AND q.paid_currency = p.currency
  WHERE p.payment_account_id IS NULL AND p.kind = 'paid' AND p.subscription_kind = 'plan'
    AND q.payment_account_id IS NOT NULL AND q.paid_at IS NOT NULL
  GROUP BY p.account_id, p.sub_account_id, p.id HAVING count(DISTINCT q.payment_account_id) = 1
)
UPDATE public.plan_payments p SET payment_account_id = s.seller FROM original_signup s
 WHERE p.account_id = s.account_id AND p.sub_account_id = s.sub_account_id AND p.id = s.id;

WITH paid AS (
  SELECT account_id, sub_account_id, id, first_value(id) OVER (
    PARTITION BY account_id, payment_account_id, provider, subscription_kind, subscription_id,
                 provider_payment_id, amount_micros, currency
    ORDER BY at, id
  ) AS first_id
  FROM public.plan_payments
  WHERE kind = 'paid' AND payment_account_id IS NOT NULL AND nullif(btrim(provider_payment_id), '') IS NOT NULL
)
UPDATE public.plan_payments p SET repeats_paid_receipt = paid.first_id
  FROM paid WHERE p.account_id = paid.account_id AND p.sub_account_id = paid.sub_account_id AND p.id = paid.id AND paid.id <> paid.first_id;

CREATE UNIQUE INDEX plan_payments_one_paid_receipt ON public.plan_payments (
  account_id, payment_account_id, provider, subscription_kind, subscription_id, provider_payment_id, amount_micros, currency
) WHERE kind = 'paid' AND repeats_paid_receipt IS NULL AND payment_account_id IS NOT NULL AND nullif(btrim(provider_payment_id), '') IS NOT NULL;

WITH repeated AS (
  SELECT id, repeats_paid_receipt AS original, account_id, sub_account_id, subscription_id
  FROM public.plan_payments WHERE repeats_paid_receipt IS NOT NULL AND subscription_kind = 'plan'
), receipts AS (
  SELECT id, original, account_id, sub_account_id, subscription_id FROM repeated
  UNION
  SELECT original, original, account_id, sub_account_id, subscription_id FROM repeated
), changed_periods AS (
  SELECT r.account_id, r.sub_account_id, r.subscription_id, r.original
    FROM receipts r JOIN public.activity_log_lines receipt
      ON receipt.account_id = r.account_id AND receipt.sub_account_id = r.sub_account_id
       AND receipt.record_kind = 'plan-payment' AND receipt.record_id = r.id
    JOIN public.activity_log_lines term
      ON term.account_id = r.account_id AND term.sub_account_id = r.sub_account_id AND term.entry_id = receipt.entry_id
       AND term.record_kind = 'plan-subscription' AND term.record_id = r.subscription_id
   WHERE term.after->>'currentPeriodEnd' IS NOT NULL
     AND term.before->>'currentPeriodEnd' IS DISTINCT FROM term.after->>'currentPeriodEnd'
   GROUP BY r.account_id, r.sub_account_id, r.subscription_id, r.original
   HAVING count(DISTINCT r.id) > 1
)
INSERT INTO public.outbox_events (event_id, account_id, sub_account_id, kind, record_kind, record_id, event_type, schema_version, data)
SELECT gen_random_uuid(), p.account_id, NULL, 'business', 'plan-subscription', p.subscription_id, 'client-plans.provider-not-changed', 1,
       jsonb_build_object('subscriptionId', p.subscription_id, 'attention', jsonb_build_object(
         'key', 'client-plans:repeated-renewal:' || p.original, 'kind', 'client-plans',
         'title', 'Review the billing period for ' || b.name,
         'detail', 'Separate notifications for one payment advanced this subscription more than once. Revenue now counts the payment once. Compare the paid-through date and any remaining coupon with the payment provider.',
         'about', jsonb_build_object('kind', 'plan-subscription', 'id', p.subscription_id),
         'fix', jsonb_build_object('label', 'Review the Client plan', 'tool', NULL, 'input', NULL, 'url', '/agency/clients/' || p.sub_account_id || '?tab=plan'),
         'right', jsonb_build_object('module', 'client-plans', 'action', 'edit')))
FROM changed_periods p JOIN public.sub_accounts b ON b.account_id = p.account_id AND b.id = p.sub_account_id
JOIN public.plan_subscriptions s ON s.account_id = p.account_id AND s.sub_account_id = p.sub_account_id AND s.id = p.subscription_id
WHERE s.status IN ('active','trialing','past-due','cancelling');

DO $$
BEGIN
  IF to_regclass('billing.invoices') IS NOT NULL AND to_regclass('billing.payments') IS NOT NULL THEN
    WITH repeated AS (
      SELECT DISTINCT account_id, sub_account_id, subscription_id, repeats_paid_receipt AS original
      FROM public.plan_payments WHERE subscription_kind = 'resale' AND repeats_paid_receipt IS NOT NULL
    ), captured AS (
      SELECT r.account_id, r.sub_account_id, r.subscription_id, r.original,
             string_agg(DISTINCT i.number, ', ' ORDER BY i.number) AS invoices
      FROM repeated r JOIN public.plan_payments p
        ON p.account_id = r.account_id AND p.sub_account_id = r.sub_account_id AND p.subscription_id = r.subscription_id
         AND (p.id = r.original OR p.repeats_paid_receipt = r.original)
      JOIN billing.invoices i ON i.account_id = r.account_id AND i.kind = 'resale' AND i.status = 'paid'
         AND i.period_key = 'resale:' || p.provider || ':' || p.event_id
         AND (i.lines->0->>'subAccountId') = r.sub_account_id::text
      JOIN billing.payments c ON c.account_id = i.account_id AND c.invoice_id = i.id AND c.payment_id = i.payment_id
         AND c.amount_micros = i.total_micros AND c.currency = i.currency
      GROUP BY r.account_id, r.sub_account_id, r.subscription_id, r.original
      HAVING count(DISTINCT c.payment_id) > 1
    )
    INSERT INTO public.outbox_events (event_id, account_id, sub_account_id, kind, record_kind, record_id, event_type, schema_version, data)
    SELECT gen_random_uuid(), c.account_id, NULL, 'business', 'resale-subscription', c.subscription_id, 'reselling.wholesale-payment-review', 1,
           jsonb_build_object('attention', jsonb_build_object(
             'key', 'reselling:repeated-wholesale:' || c.original, 'kind', 'billing',
             'title', 'Review wholesale charges for ' || b.name,
             'detail', 'One customer payment led to multiple paid agency invoices: ' || c.invoices || '. Check these charges with billing support.',
             'about', jsonb_build_object('kind', 'resale-subscription', 'id', c.subscription_id),
             'fix', jsonb_build_object('label', 'View billing invoices', 'tool', NULL, 'input', NULL, 'url', '/agency/settings/billing'),
             'right', jsonb_build_object('module', 'billing', 'action', 'view')))
    FROM captured c JOIN public.sub_accounts b ON b.account_id = c.account_id AND b.id = c.sub_account_id;
  END IF;
END $$;

CREATE OR REPLACE FUNCTION public.account_record_signup_payment(p_signup uuid) RETURNS uuid
  LANGUAGE plpgsql VOLATILE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_id uuid;
BEGIN
  IF t.account_id IS NULL THEN
    RAISE EXCEPTION 'a payment is recorded only inside a tenant transaction' USING ERRCODE = 'insufficient_privilege';
  END IF;
  INSERT INTO public.plan_payments (sub_account_id, account_id, id, subscription_id, provider, event_id, kind, provider_payment_id, amount_micros, currency, payment_account_id)
  SELECT s.sub_account_id, s.account_id, gen_random_uuid(), x.id, s.paid_provider, s.paid_event_id, 'paid', s.paid_payment_id, s.paid_amount_micros, s.paid_currency, s.payment_account_id
    FROM public.plan_signups s
    JOIN LATERAL (
      SELECT u.id FROM public.plan_subscriptions u
       WHERE u.account_id = s.account_id AND u.sub_account_id = s.sub_account_id AND u.client_plan_id = s.client_plan_id AND u.status <> 'ended'
       ORDER BY u.created_at DESC LIMIT 1) x ON true
   WHERE s.account_id = t.account_id AND s.id = p_signup AND s.sub_account_id IS NOT NULL AND s.paid_event_id IS NOT NULL
  ON CONFLICT DO NOTHING
  RETURNING id INTO v_id;
  RETURN v_id;
END
$$;
