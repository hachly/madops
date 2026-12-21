-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

-- contract: none. Preserve the signup entry point and existing referrals.
CREATE OR REPLACE FUNCTION partners.on_signup(p_ref text, p_click uuid, p_recruit uuid, p_discount text, p_plan text)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  customer uuid := tenancy.created_account();
  install uuid := tenancy.created_from();
  chosen text := nullif(lower(btrim(p_ref)), '');
  coupon text := nullif(upper(btrim(p_discount)), '');
  offer partners.discounts;
  partner partners.partners;
  parent partners.partners;
  sponsor uuid;
  campaign uuid;
  linked uuid;
  valid_since timestamptz;
  warning text;
  buyer_email text;
  business text;
BEGIN
  IF customer IS NULL OR install IS DISTINCT FROM tenancy.install_account_id()
     OR customer IS DISTINCT FROM tenancy.account_id() OR tenancy.sub_account_id() IS NOT NULL
     OR tenancy.principal_kind() IS DISTINCT FROM 'visitor'
     OR NOT permissions.caller_may_tool('accounts.signup.create') THEN
    RAISE EXCEPTION 'Only the current sign-up can claim an introduction' USING ERRCODE = 'insufficient_privilege';
  END IF;
  SELECT c.owner_email, a.name INTO STRICT buyer_email, business
    FROM public.account_creations c JOIN public.accounts a ON a.id = c.id
    WHERE c.account_id = install AND c.id = customer AND c.made_by = 'signup' AND c.answer IS NULL;
  SELECT now() - make_interval(days => least(365,greatest(1,coalesce((s.data->>'windowDays')::int,90))))
    INTO valid_since FROM partners.settings s
    WHERE s.id AND coalesce(s.data->>'mode','local') IN ('local','both');
  IF NOT FOUND THEN
    RETURN CASE WHEN chosen IS NOT NULL THEN 'referralCode' WHEN coupon IS NOT NULL THEN 'discountCode' ELSE 'none' END;
  END IF;

  IF coupon IS NOT NULL THEN
    SELECT d.* INTO offer FROM partners.discounts d WHERE d.code = coupon FOR UPDATE;
    IF NOT FOUND OR (offer.ends_at IS NOT NULL AND offer.ends_at <= now())
      OR (offer.plan_id IS NOT NULL AND offer.plan_id IS DISTINCT FROM p_plan)
      OR (offer.amount > 0 AND NOT EXISTS (
         SELECT 1 FROM billing.plans b WHERE b.id = p_plan AND b.currency = offer.currency
      ))
      OR (offer.max_uses IS NOT NULL AND (SELECT count(*) FROM partners.referrals r WHERE r.discount_code = coupon) >= offer.max_uses)
    THEN RETURN 'discountCode'; END IF;
  END IF;

  IF chosen IS NOT NULL OR coupon IS NOT NULL THEN
    SELECT p.* INTO partner FROM partners.partners p
      WHERE p.status = 'active' AND CASE WHEN chosen IS NOT NULL THEN p.code = chosen
                                        ELSE p.account_id = offer.partner_id END FOR SHARE;
    IF NOT FOUND THEN RETURN CASE WHEN chosen IS NOT NULL THEN 'referralCode' ELSE 'discountCode' END; END IF;
    IF coupon IS NOT NULL AND partner.account_id <> offer.partner_id THEN RETURN 'conflictingCodes'; END IF;
  END IF;
  IF p_click IS NOT NULL AND chosen IS NULL THEN
    SELECT v.campaign_id, v.partner_id INTO campaign, linked FROM partners.visits v
      JOIN partners.campaigns c ON c.id = v.campaign_id AND c.partner_id = v.partner_id
      WHERE v.id = p_click AND v.kind = 'click' AND v.at >= valid_since AND c.kind = 'referral'
        AND (coupon IS NULL OR v.partner_id = offer.partner_id);
    IF linked IS NOT NULL AND coupon IS NULL THEN
      SELECT p.* INTO partner FROM partners.partners p WHERE p.account_id = linked AND p.status = 'active' FOR SHARE;
    END IF;
  END IF;
  IF partner.account_id IS NOT NULL THEN
    SELECT p.* INTO parent FROM partners.partners p
      WHERE p.account_id = partner.recruiter_id AND p.status = 'active' AND p.account_id NOT IN (customer,partner.account_id)
        AND (p.terms->>'secondBps')::int > 0 FOR SHARE;
    IF partner.account_id = customer OR EXISTS (
      SELECT FROM public.account_creations c WHERE c.id IN (partner.account_id,parent.account_id)
        AND lower(c.owner_email) = lower(buyer_email)
    ) OR EXISTS (
      SELECT FROM public.users u JOIN public.account_user_roles ar ON ar.user_id=u.id AND ar.account_id=u.account_id
        WHERE u.account_id IN (partner.account_id,parent.account_id) AND ar.built_in='owner'
          AND u.deactivated_at IS NULL AND lower(u.email) = lower(buyer_email)
    ) THEN RETURN CASE WHEN coupon IS NOT NULL THEN 'discountCode' ELSE 'referralCode' END; END IF;

    -- Never reject a shared address. A matching business or email alias warrants review.
    SELECT CASE WHEN lower(btrim(a.name)) = lower(btrim(business)) THEN 'Matching business name'
                WHEN regexp_replace(lower(c.owner_email), '\+[^@]*@', '@') = regexp_replace(buyer_email, '\+[^@]*@', '@')
                  THEN 'Matching sign-up email alias' END
      INTO warning FROM public.accounts a LEFT JOIN public.account_creations c ON c.id = a.id
      WHERE a.id = partner.account_id;
    IF warning IS NULL AND EXISTS (
      SELECT 1 FROM public.account_signups made JOIN public.account_signups earlier
        ON earlier.opened_from = made.opened_from AND earlier.account_id = made.account_id
       WHERE made.account_id = install AND made.made_account = customer
         AND earlier.made_account = partner.account_id
    ) THEN warning := 'Shared sign-up address'; END IF;
  END IF;

  IF p_recruit IS NOT NULL THEN
    SELECT p.account_id INTO sponsor FROM partners.visits v
      JOIN partners.campaigns c ON c.id = v.campaign_id AND c.partner_id = v.partner_id
      JOIN partners.partners p ON p.account_id = v.partner_id
      WHERE v.id = p_recruit AND v.kind = 'click' AND v.at >= valid_since
        AND c.kind = 'recruit' AND p.status = 'active' AND p.account_id <> customer
        AND p.terms->>'canRecruit' = 'true' FOR SHARE OF p;
  END IF;
  IF partner.account_id IS NULL THEN
    IF sponsor IS NULL THEN RETURN 'none'; END IF;
    campaign := NULL;
  END IF;
  INSERT INTO partners.referrals (customer_id, partner_id, recruiter_id, terms, recruiter_terms,
                                  discount_code, campaign_id, recruited_by, risk, source)
    VALUES (customer, partner.account_id, parent.account_id, coalesce(partner.terms,'{}'), coalesce(parent.terms,'{}'),
            coupon, campaign, sponsor, warning, CASE WHEN chosen IS NOT NULL THEN 'code' WHEN campaign IS NOT NULL THEN 'link'
              WHEN coupon IS NOT NULL THEN 'discount' ELSE 'recruit' END);
  RETURN 'recorded';
END
$$;
