-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE public.plan_signups ADD COLUMN checkout_plan_version bigint;
GRANT INSERT (checkout_plan_version) ON public.plan_signups TO mados_app;

CREATE OR REPLACE FUNCTION account_signup_capture_terms() RETURNS trigger
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  v_revision bigint;
BEGIN
  SELECT jsonb_build_object('name', p.name, 'price', p.price, 'interval', p.interval,
           'perSeat', p.per_seat, 'seats', p.seats, 'trialDays', p.trial_days, 'setupFee', p.setup_fee,
           'coupons', coalesce((SELECT jsonb_agg(c) FROM jsonb_array_elements(p.coupons) c WHERE c->>'code' = NEW.coupon_code), '[]'::jsonb)), p.version
    INTO STRICT NEW.checkout_terms, v_revision FROM public.client_plans p
   WHERE p.account_id = NEW.account_id AND p.id = NEW.client_plan_id;
  IF (NEW.checkout_plan_version IS NULL AND v_revision <> 1) OR
     (NEW.checkout_plan_version IS NOT NULL AND NEW.checkout_plan_version <> v_revision) THEN
    RAISE EXCEPTION 'The plan changed or this checkout needs a current worker. Retry before opening the payment page.'
      USING ERRCODE = '40001';
  END IF;
  NEW.checkout_plan_version := v_revision;
  RETURN NEW;
END
$$;

ALTER FUNCTION public.account_create_signup_sub_account(uuid, uuid) RENAME TO account_fulfill_signup_workspace;
ALTER FUNCTION public.account_fulfill_signup_workspace(uuid, uuid) SECURITY INVOKER;
REVOKE ALL ON FUNCTION public.account_fulfill_signup_workspace(uuid, uuid) FROM PUBLIC, mados_app;

CREATE FUNCTION public.account_create_signup_sub_account(p_signup uuid, p_business uuid, p_checkout_terms jsonb DEFAULT NULL) RETURNS void
  LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  v_terms jsonb;
  v_checkout_revision bigint;
  v_current_revision bigint;
BEGIN
  PERFORM public.account_fulfill_signup_workspace(p_signup, p_business);
  SELECT s.checkout_terms, s.checkout_plan_version, p.version
    INTO STRICT v_terms, v_checkout_revision, v_current_revision
    FROM public.plan_signups s JOIN public.client_plans p ON p.account_id = s.account_id AND p.id = s.client_plan_id
    WHERE s.account_id = tenancy.account_id() AND s.id = p_signup AND s.sub_account_id = p_business;
  IF v_terms IS DISTINCT FROM p_checkout_terms
     AND (p_checkout_terms IS NOT NULL OR v_checkout_revision IS DISTINCT FROM v_current_revision) THEN
    RAISE EXCEPTION 'The paid checkout needs a worker that can apply its original offer.'
      USING ERRCODE = '40001';
  END IF;
END $$;
REVOKE ALL ON FUNCTION public.account_create_signup_sub_account(uuid, uuid, jsonb) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.account_create_signup_sub_account(uuid, uuid, jsonb) TO mados_app;
