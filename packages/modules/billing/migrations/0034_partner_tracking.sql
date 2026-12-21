-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

-- contract: none these functions are called only by the new sign-up and link handlers.

CREATE INDEX partner_discount_uses ON partners.referrals (discount_code) WHERE discount_code IS NOT NULL;

-- The web server resolves the public link before entering the owning Account. A direct
-- landing counts as both a click and a view. Redirects count only the click.
-- This write-only view accepts only visit inputs, returning an opaque event id.
-- It exposes no historical rows and no caller-supplied owner, id or timestamp.
CREATE VIEW partners.landing WITH (security_barrier=true) AS
  SELECT id,campaign_id,visitor,kind,country,device,source FROM partners.visits WHERE false;
REVOKE ALL ON partners.landing FROM PUBLIC,mados_app;
GRANT INSERT(campaign_id,visitor,kind,country,device,source),SELECT(id) ON partners.landing TO mados_app;

CREATE FUNCTION partners.track_landing()
RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  partner uuid := tenancy.account_id();
BEGIN
  IF partner IS NULL OR tenancy.sub_account_id() IS NOT NULL
     OR tenancy.principal_kind() IS DISTINCT FROM 'visitor' OR (tenancy.current()).on_behalf_of IS NOT NULL
     OR coalesce(tenancy.principal_id(),'') !~ '^host:partner-link:[0-9a-f]{32}$'
     OR NEW.kind IS NULL OR NEW.kind NOT IN ('click','landing','view')
     OR NEW.visitor IS NULL OR NEW.visitor !~ '^[0-9a-f-]{36}$' OR length(NEW.source) > 253 OR length(NEW.device) > 16 OR length(NEW.country) > 2 THEN
    RAISE EXCEPTION 'Expected a partner link opening' USING ERRCODE = 'insufficient_privilege';
  END IF;
  PERFORM 1 FROM partners.campaigns c JOIN partners.partners p ON p.account_id = c.partner_id
    JOIN partners.settings s ON s.id
    WHERE c.id = NEW.campaign_id AND c.partner_id = partner AND NOT c.archived AND p.status = 'active'
      AND coalesce(s.data->>'mode','local') IN ('local','both')
      AND (c.kind <> 'recruit' OR p.terms->>'canRecruit' = 'true')
    FOR SHARE OF p, c;
  IF NOT FOUND THEN RETURN NULL; END IF;
  INSERT INTO partners.visits (partner_id, campaign_id, visitor, kind, country, device, source)
    VALUES (partner, NEW.campaign_id, NEW.visitor, CASE WHEN NEW.kind = 'view' THEN 'view' ELSE 'click' END,
            NEW.country, NEW.device, NEW.source)
    RETURNING id INTO NEW.id;
  IF NEW.kind = 'landing' THEN
    INSERT INTO partners.visits (partner_id, campaign_id, visitor, kind, country, device, source)
      VALUES (partner, NEW.campaign_id, NEW.visitor, 'view', NEW.country, NEW.device, NEW.source);
  END IF;
  RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION partners.track_landing() FROM PUBLIC,mados_app;
CREATE TRIGGER partner_landing INSTEAD OF INSERT ON partners.landing
  FOR EACH ROW EXECUTE FUNCTION partners.track_landing();

-- An Account can only acquire a referral in the transaction that creates it.
-- Browser tokens identify an actual server-recorded click, never a price or a rate.
CREATE FUNCTION partners.on_signup(p_ref text, p_click uuid, p_recruit uuid, p_discount text, p_plan text)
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
  valid_since timestamptz;
  warning text;
  email text;
  business text;
BEGIN
  IF customer IS NULL OR install IS DISTINCT FROM tenancy.install_account_id()
     OR customer IS DISTINCT FROM tenancy.account_id() OR tenancy.sub_account_id() IS NOT NULL
     OR tenancy.principal_kind() IS DISTINCT FROM 'visitor'
     OR NOT permissions.caller_may_tool('accounts.signup.create') THEN
    RAISE EXCEPTION 'Only the current sign-up can claim an introduction' USING ERRCODE = 'insufficient_privilege';
  END IF;
  SELECT c.owner_email, a.name INTO STRICT email, business
    FROM public.account_creations c JOIN public.accounts a ON a.id = c.id
    WHERE c.account_id = install AND c.id = customer AND c.made_by = 'signup' AND c.answer IS NULL;
  SELECT now() - make_interval(days => least(365,greatest(1,coalesce((s.data->>'windowDays')::int,90))))
    INTO valid_since FROM partners.settings s
    WHERE s.id AND coalesce(s.data->>'mode','local') IN ('local','both');
  IF NOT FOUND THEN
    RETURN CASE WHEN chosen IS NOT NULL THEN 'referralCode' WHEN coupon IS NOT NULL THEN 'discountCode' ELSE 'none' END;
  END IF;

  IF chosen IS NOT NULL THEN
    SELECT p.* INTO partner FROM partners.partners p WHERE p.code = chosen AND p.status = 'active' FOR SHARE;
    IF NOT FOUND THEN RETURN 'referralCode'; END IF;
  ELSIF p_click IS NOT NULL THEN
    SELECT p.* INTO partner FROM partners.visits v
      JOIN partners.campaigns c ON c.id = v.campaign_id AND c.partner_id = v.partner_id
      JOIN partners.partners p ON p.account_id = v.partner_id
      WHERE v.id = p_click AND v.kind = 'click' AND v.at >= valid_since
        AND c.kind = 'referral' AND p.status = 'active' FOR SHARE OF p;
    IF FOUND THEN SELECT v.campaign_id INTO campaign FROM partners.visits v WHERE v.id = p_click; END IF;
  END IF;
  IF partner.account_id IS NOT NULL THEN
    IF partner.account_id = customer OR EXISTS (
      SELECT 1 FROM public.account_creations c WHERE c.id = partner.account_id AND lower(c.owner_email) = email
    ) THEN RETURN 'referralCode'; END IF;
    SELECT p.* INTO parent FROM partners.partners p
      WHERE p.account_id = partner.recruiter_id AND p.status = 'active' AND p.account_id NOT IN (customer,partner.account_id)
        AND (p.terms->>'secondBps')::int > 0 FOR SHARE;

    -- Never reject a shared address. A matching business or email alias warrants review.
    SELECT CASE WHEN lower(btrim(a.name)) = lower(btrim(business)) THEN 'Matching business name'
                WHEN regexp_replace(lower(c.owner_email), '\+[^@]*@', '@') = regexp_replace(email, '\+[^@]*@', '@')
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
  IF coupon IS NOT NULL THEN
    SELECT d.* INTO offer FROM partners.discounts d WHERE d.code = coupon FOR UPDATE;
    IF NOT FOUND OR (offer.ends_at IS NOT NULL AND offer.ends_at <= now())
      OR (offer.plan_id IS NOT NULL AND offer.plan_id IS DISTINCT FROM p_plan)
      OR (offer.amount > 0 AND NOT EXISTS (
         SELECT 1 FROM billing.plans b WHERE b.id = p_plan AND b.currency = offer.currency
      ))
      OR (offer.max_uses IS NOT NULL AND (SELECT count(*) FROM partners.referrals r WHERE r.discount_code = coupon) >= offer.max_uses)
      OR (offer.partner_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM partners.partners p WHERE p.account_id = offer.partner_id AND p.status = 'active'
      )) THEN RETURN 'discountCode'; END IF;
  END IF;
  IF partner.account_id IS NULL AND sponsor IS NULL AND coupon IS NULL THEN RETURN 'none'; END IF;
  INSERT INTO partners.referrals (customer_id, partner_id, recruiter_id, terms, recruiter_terms,
                                  discount_code, campaign_id, recruited_by, risk, source)
    VALUES (customer, partner.account_id, parent.account_id, coalesce(partner.terms,'{}'), coalesce(parent.terms,'{}'),
            coupon, campaign, sponsor, warning, CASE WHEN chosen IS NOT NULL THEN 'code' WHEN campaign IS NOT NULL THEN 'link'
              WHEN sponsor IS NOT NULL THEN 'recruit' ELSE 'discount' END);
  RETURN 'recorded';
END
$$;
REVOKE ALL ON FUNCTION partners.on_signup(text,uuid,uuid,text,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION partners.on_signup(text,uuid,uuid,text,text) TO mados_app;

-- A sign-up visitor can ask only whether to display the code fields.
CREATE VIEW partners.signup_enabled WITH (security_barrier=true) AS
  SELECT EXISTS (SELECT FROM partners.settings s WHERE s.id AND coalesce(s.data->>'mode','local') IN ('local','both'))
      AND EXISTS (SELECT FROM partners.partners p WHERE p.status='active') AS available
    FROM tenancy.current() t
   WHERE t.account_id=tenancy.install_account_id() AND t.sub_account_id IS NULL
     AND t.principal_kind='visitor' AND t.principal_id LIKE 'host:%' AND t.on_behalf_of IS NULL;
REVOKE ALL ON partners.signup_enabled FROM PUBLIC,mados_app;
GRANT SELECT ON partners.signup_enabled TO mados_app;
