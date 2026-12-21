-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE
-- contract: none. Private helpers, two checked entry points and additive triggers.
CREATE FUNCTION partners.is_operator() RETURNS boolean
LANGUAGE sql STABLE SET search_path=pg_catalog,pg_temp AS $$
  SELECT coalesce(t.principal_kind='operator' AND t.on_behalf_of IS NULL AND
    t.account_id=tenancy.install_account_id() AND t.sub_account_id IS NULL,false)
  FROM tenancy.current() t
$$;

CREATE FUNCTION partners.permissions() RETURNS jsonb
LANGUAGE plpgsql STABLE SET search_path=pg_catalog,pg_temp AS $$
BEGIN
  RETURN coalesce((SELECT CASE WHEN tenancy.caller_is_account_owner()
    THEN '["owner","links","analytics","finance","payouts"]'::jsonb ELSE g.permissions END
    FROM tenancy.current() t
    JOIN public.account_user_roles r ON r.account_id=t.account_id AND r.user_id::text=t.principal_id
    JOIN public.users u ON u.account_id=r.account_id AND u.id=r.user_id AND u.deactivated_at IS NULL
    LEFT JOIN partners.team g ON g.partner_id=r.account_id AND g.user_id=r.user_id
    WHERE t.principal_kind='user' AND t.on_behalf_of IS NULL AND t.sub_account_id IS NULL),'[]'::jsonb);
END $$;

CREATE FUNCTION partners.alert(p_id uuid,p_kind text,p_message text) RETURNS void
LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $$
DECLARE
  pref jsonb;
  recipients text[];
  nid uuid:=gen_random_uuid();
BEGIN
  SELECT preferences INTO pref FROM partners.partners WHERE account_id=p_id;
  IF NOT FOUND THEN RETURN; END IF;
  IF p_kind NOT IN ('invite','signed','status','statement') AND pref ? 'events'
      AND NOT (pref->'events' ? p_kind) THEN RETURN; END IF;
  INSERT INTO partners.notifications(id,partner_id,kind,message) VALUES(nid,p_id,p_kind,p_message);
  IF p_kind IN ('invite','signed','status','statement') OR
     (coalesce((pref->>'email')::boolean,false) AND coalesce(pref->>'digest','off')='off') THEN
    SELECT array_agg(u.email) INTO recipients FROM public.users u JOIN public.account_user_roles r
      ON r.account_id=u.account_id AND r.user_id=u.id
      WHERE r.account_id=p_id AND r.built_in='owner' AND u.deactivated_at IS NULL;
    IF cardinality(recipients)>0 THEN
      INSERT INTO billing.mail(account_id,id,recipients,subject,body,created_at)
        VALUES(p_id,nid,recipients,'Partner Program',p_message||E'\n\nSign in to your Account and open Partner Program for details.',now());
    END IF;
  END IF;
END $$;

CREATE FUNCTION partners.alert_change() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $$
DECLARE p uuid;
BEGIN
  IF TG_TABLE_SCHEMA='billing' THEN
    IF NEW.plan_id IS DISTINCT FROM OLD.plan_id OR NEW.status IS DISTINCT FROM OLD.status OR
       NEW.cancel_at IS DISTINCT FROM OLD.cancel_at THEN
      SELECT partner_id INTO p FROM partners.referrals WHERE customer_id=NEW.account_id AND risk IS NULL;
      IF p IS NOT NULL AND (NEW.status='ended' OR NEW.cancel_at IS NOT NULL) THEN
        PERFORM partners.alert(p,'cancel','A referred Account cancelled its Plan.');
      ELSIF p IS NOT NULL AND NEW.status='active' AND OLD.status='active' AND
        billing.plan_price(NEW.account_id,NEW.plan_id)>billing.plan_price(OLD.account_id,OLD.plan_id) THEN
        PERFORM partners.alert(p,'upgrade','A referred Account upgraded its Plan.');
      END IF;
    END IF;
  ELSIF TG_TABLE_NAME='referrals' THEN
    IF NEW.risk IS NULL AND NEW.partner_id IS NOT NULL AND (TG_OP='INSERT' OR OLD.partner_id IS DISTINCT FROM NEW.partner_id) THEN
      PERFORM partners.alert(NEW.partner_id,'signup','A new referral was recorded.');
    END IF;
  ELSIF TG_TABLE_NAME='ledger' THEN
    IF NEW.tier=1 AND NEW.revenue>0 AND NOT EXISTS(
      SELECT FROM partners.ledger WHERE customer_id=NEW.customer_id AND tier=1 AND revenue>0 AND id<>NEW.id) THEN
      PERFORM partners.alert(NEW.partner_id,'paid','A referred Account made its first payment.');
    END IF;
    PERFORM partners.alert(NEW.partner_id,'commission',CASE WHEN NEW.commission<0
      THEN 'A commission adjustment was recorded.' ELSE 'A commission was earned.' END);
  END IF;
  RETURN NEW;
END $$;
CREATE TRIGGER earned_alert AFTER INSERT ON partners.ledger FOR EACH ROW EXECUTE FUNCTION partners.alert_change();
CREATE TRIGGER signup_alert AFTER INSERT OR UPDATE OF partner_id ON partners.referrals FOR EACH ROW EXECUTE FUNCTION partners.alert_change();
CREATE TRIGGER plan_alert AFTER UPDATE OF status,plan_id,cancel_at ON billing.accounts FOR EACH ROW EXECUTE FUNCTION partners.alert_change();

-- A different opaque ID per referring Account keeps second-tier rows joinable to earnings only.
CREATE FUNCTION partners.label(p_partner uuid,p_customer uuid) RETURNS text
LANGUAGE sql IMMUTABLE SET search_path=pg_catalog,pg_temp AS $$
  SELECT substr(encode(sha256(convert_to(p_partner::text||'/'||p_customer::text,'UTF8')),'hex'),1,24)
$$;

CREATE FUNCTION partners.dashboard(probe boolean,staff boolean) RETURNS jsonb
LANGUAGE plpgsql SECURITY DEFINER STABLE SET search_path=pg_catalog,pg_temp SET timezone='UTC' AS $$
DECLARE
  me uuid:=tenancy.account_id();
  perms jsonb:=partners.permissions();
  cfg jsonb:=(SELECT data FROM partners.settings);
  mine partners.partners;
  known boolean;
  cloud boolean:=perms ? 'owner' AND cfg->>'mode' IN ('cloud','both')
    AND EXISTS(SELECT FROM public.accounts WHERE id=me AND kind='agency' AND closed_at IS NULL AND purged_at IS NULL);
  finance boolean:=staff OR perms ? 'finance';
  analytics boolean:=staff OR perms ? 'analytics';
  owner_access boolean:=staff OR perms ? 'owner';
  res jsonb;
BEGIN
  IF staff IS NULL OR (staff AND partners.is_operator() IS NOT TRUE) THEN
    RAISE EXCEPTION 'Operator access required' USING ERRCODE='42501';
  END IF;
  SELECT * INTO mine FROM partners.partners WHERE account_id=me;
  known:=FOUND AND jsonb_array_length(perms)>0 AND (mine.status<>'pending' OR owner_access);
  IF probe THEN
    RETURN jsonb_build_object('visible',known OR cloud,'cloudAvailable',cloud,'mode',cfg->>'mode','cloudUrl',cfg->>'cloudUrl');
  END IF;
  IF NOT staff AND NOT known AND cloud THEN
    RETURN jsonb_build_object('permissions',perms,'settings',cfg-'rates','preferences','{}'::jsonb);
  END IF;
  IF NOT staff AND NOT known THEN RAISE EXCEPTION 'No partner access' USING ERRCODE='42501'; END IF;
  IF NOT staff AND mine.status='pending' THEN finance:=false; analytics:=false; END IF;
  IF NOT staff AND mine.status='terminated' THEN perms:=perms-'links'-'payouts'; END IF;
  res:=jsonb_build_object(
    'permissions',perms,'settings',CASE WHEN staff THEN cfg ELSE cfg-'rates' END,
    'preferences',coalesce(mine.preferences,'{}'::jsonb),
    'partners',(SELECT jsonb_agg(CASE WHEN staff OR p.account_id=me THEN
        (to_jsonb(p)-'payout_details'-'preferences'-'terms')||jsonb_build_object('name',a.name,
        'terms',CASE WHEN finance OR owner_access THEN p.terms ELSE jsonb_build_object('canRecruit',p.terms->'canRecruit') END,
        'payoutDetails',CASE WHEN staff OR perms ? 'payouts' THEN p.payout_details END)
      ELSE jsonb_build_object('accountId',p.account_id,'name',a.name,'code',p.code,'status',p.status,
        'recruiterId',me,'terms','{}'::jsonb,'createdAt',p.created_at) END ORDER BY (p.account_id=me) DESC,p.created_at DESC)
      FROM partners.partners p JOIN public.accounts a ON a.id=p.account_id
      WHERE staff OR p.account_id=me OR ((analytics OR perms ? 'links') AND p.recruiter_id=me)),
    'agreements',(SELECT jsonb_agg(to_jsonb(g)||jsonb_build_object('status',CASE WHEN g.superseded_at IS NOT NULL THEN 'superseded'
       WHEN g.signed_at IS NOT NULL THEN 'signed' ELSE 'pending' END) ORDER BY g.created_at DESC)
       FROM partners.agreements g WHERE staff OR (g.partner_id=me AND owner_access)),
    'plans',(SELECT jsonb_agg(to_jsonb(q) ORDER BY name) FROM partners.plans q WHERE staff),
    'waivers',(SELECT jsonb_agg(to_jsonb(w)) FROM partners.waivers w WHERE staff),
    'team',(SELECT jsonb_agg(to_jsonb(g)) FROM partners.team g WHERE owner_access AND g.partner_id=me),
    'resources',(SELECT jsonb_agg(to_jsonb(r) ORDER BY created_at DESC) FROM partners.resources r
       WHERE staff OR (mine.status='active' AND (plan_id IS NULL OR plan_id=mine.plan_id))),
    'claims',(SELECT jsonb_agg(CASE WHEN staff THEN to_jsonb(c) ELSE to_jsonb(c)-'customer_id'-'reason' END ORDER BY created_at DESC)
       FROM partners.claims c WHERE staff OR (c.partner_id=me AND analytics)),
    'discounts',(SELECT jsonb_agg(to_jsonb(d)||jsonb_build_object('id',d.code)) FROM partners.discounts d WHERE staff OR (partner_id=me AND mine.status='active')),
    'campaigns',(SELECT jsonb_agg(to_jsonb(c) ORDER BY (c.slug=mine.code) DESC,created_at DESC) FROM partners.campaigns c
       WHERE staff OR (partner_id=me AND (analytics OR perms ? 'links') AND mine.status='active')),
    'notifications',(SELECT jsonb_agg(to_jsonb(n)) FROM (SELECT id,kind,message,created_at FROM partners.notifications
      WHERE partner_id=me AND owner_access AND coalesce((mine.preferences->>'inApp')::boolean,true) ORDER BY created_at DESC LIMIT 100) n),
    'payouts',(SELECT jsonb_agg(to_jsonb(p) ORDER BY created_at DESC) FROM partners.payouts p WHERE staff OR (partner_id=me AND finance)),
    'buyouts',(SELECT jsonb_agg(to_jsonb(p) ORDER BY created_at DESC) FROM partners.buyouts p WHERE staff OR (partner_id=me AND finance))
  );
  IF finance OR analytics THEN
    res:=res||jsonb_build_object('referrals',(
      SELECT jsonb_agg(jsonb_build_object(
        'customerId',CASE WHEN direct THEN r.customer_id::text ELSE partners.label(me,r.customer_id) END,
        'name',CASE WHEN direct AND analytics THEN a.name END,'email',CASE WHEN direct AND analytics THEN contact.email END,
        'partnerId',r.partner_id,'recruiterId',r.recruiter_id,'tier',CASE WHEN direct THEN 1 ELSE 2 END,
        'recruitedBy',CASE WHEN staff THEN r.recruited_by END,
        'campaignId',CASE WHEN direct AND analytics THEN r.campaign_id END,'planId',b.plan_id,
        'status',CASE WHEN b.status='active' AND billing.plan_is_free(b.plan_id) THEN 'free' ELSE coalesce(b.status,'free') END,
        'signedUpAt',r.signed_up_at,'firstPaidAt',r.first_paid_at,'risk',CASE WHEN staff THEN r.risk END,
        'source',CASE WHEN direct THEN r.source END,'cancelAt',b.cancel_at,'renewsAt',b.period_end,
        'rateBps',CASE WHEN finance THEN rate END,'mrr',CASE WHEN finance THEN monthly END,
        'currency',b.currency,'mrrCommission',CASE WHEN finance AND eligible THEN round(monthly*rate::numeric/10000)
          ELSE 0 END) ORDER BY r.signed_up_at DESC)
      FROM partners.referrals r JOIN public.accounts a ON a.id=r.customer_id
      LEFT JOIN billing.accounts b ON b.account_id=r.customer_id
      LEFT JOIN LATERAL (SELECT u.email FROM public.users u JOIN public.account_user_roles ar ON ar.user_id=u.id AND ar.account_id=u.account_id
        WHERE u.account_id=a.id AND ar.built_in='owner' AND u.deactivated_at IS NULL ORDER BY u.created_at LIMIT 1) contact ON true
      CROSS JOIN LATERAL (SELECT staff OR r.partner_id=me AS direct) directness
      CROSS JOIN LATERAL (SELECT CASE WHEN direct THEN r.terms ELSE r.recruiter_terms END t,
        CASE WHEN direct THEN r.bought_out_at ELSE r.recruiter_bought_out_at END bought,
        CASE WHEN b.status='active' AND b.cancel_at IS NULL AND r.first_paid_at IS NOT NULL
          THEN round(coalesce(b.period_billed_micros,billing.period_price(a.id,b.plan_id,b.billing_interval),0)::numeric/
            CASE WHEN b.billing_interval='year' THEN 12 ELSE 1 END) ELSE 0 END monthly) prices
      CROSS JOIN LATERAL (SELECT coalesce((t->>CASE WHEN direct THEN 'directBps' ELSE 'secondBps' END)::int,0) rate,
        bought IS NULL AND r.risk IS NULL AND (t->>'duration'='lifetime' OR
        (t->>'duration'='months' AND now()<r.first_paid_at+make_interval(months=>(t->>'months')::int))) eligible) amounts
      WHERE staff OR ((r.partner_id=me OR r.recruiter_id=me) AND r.risk IS NULL)
    ));
  END IF;
  IF finance THEN
    res:=res||jsonb_build_object('ledger',(SELECT jsonb_agg(
       jsonb_build_object('held',l.payout_id IS NULL AND EXISTS(
         SELECT FROM partners.referrals r WHERE r.customer_id=l.customer_id AND r.risk IS NOT NULL)) ||
       CASE WHEN staff THEN to_jsonb(l) ELSE (to_jsonb(l)-'event_key'-'invoice_id')||
        jsonb_build_object('customer_id',CASE WHEN tier=1 THEN customer_id::text ELSE partners.label(me,customer_id) END,
        'invoice_id',partners.label(me,l.id)) END ORDER BY occurred_at DESC)
      FROM partners.ledger l WHERE staff OR partner_id=me));
  END IF;
  IF analytics THEN
    res:=res||jsonb_build_object('visits',(SELECT jsonb_agg(to_jsonb(v)) FROM (
      SELECT at::date AS day,campaign_id,partner_id,kind,country,device,source,count(*) AS count,
        count(DISTINCT visitor) AS unique_visitors FROM partners.visits
      WHERE staff OR partner_id=me GROUP BY 1,2,3,4,5,6,7 ORDER BY 1 DESC) v));
  END IF;
  RETURN res;
END $$;

CREATE FUNCTION partners.terms(v jsonb) RETURNS jsonb
LANGUAGE plpgsql IMMUTABLE SET search_path=pg_catalog,pg_temp AS $$
BEGIN
  IF NOT coalesce(jsonb_typeof(v)='object' AND v->>'duration' IN ('first','months','lifetime')
    AND (v->>'directBps')::int BETWEEN 0 AND 10000 AND (v->>'secondBps')::int BETWEEN 0 AND 10000
    AND (v->>'months')::int BETWEEN 0 AND 1200 AND (v->>'duration'<>'months' OR (v->>'months')::int>0)
    AND (v->>'waiverBps')::int BETWEEN 0 AND 10000 AND (v->>'buyoutMultiple')::int BETWEEN 0 AND 120
    AND (v->>'noticeDays')::int BETWEEN 0 AND 365 AND jsonb_typeof(v->'canRecruit')='boolean',false) THEN
    RAISE EXCEPTION 'Check the commission rates, duration, waiver and notice period.';
  END IF;
  IF EXISTS(SELECT FROM jsonb_each(v) e WHERE e.key IN ('directBps','secondBps','months','waiverBps','noticeDays','buyoutMultiple')
      AND jsonb_typeof(e.value)<>'number') THEN RAISE EXCEPTION 'Use numeric commission settings.'; END IF;
  RETURN v;
END $$;

CREATE FUNCTION partners.assign(p_customer uuid,p_partner uuid,p_claim boolean) RETURNS void
LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $$
DECLARE
  account_at timestamptz;
  direct partners.partners;
  parent partners.partners;
BEGIN
  PERFORM pg_advisory_xact_lock(hashtextextended('partners:'||p_customer::text,0));
  SELECT created_at INTO STRICT account_at FROM public.accounts WHERE id=p_customer AND kind<>'install' AND purged_at IS NULL;
  SELECT * INTO STRICT direct FROM partners.partners WHERE account_id=p_partner AND status='active' FOR SHARE;
  SELECT * INTO parent FROM partners.partners WHERE account_id=direct.recruiter_id AND status='active' FOR SHARE;
  IF p_customer=p_partner OR p_customer=parent.account_id OR EXISTS(
    SELECT FROM public.users u JOIN public.account_user_roles a ON a.account_id=u.account_id AND a.user_id=u.id
      JOIN public.users u2 ON u2.email=u.email JOIN public.account_user_roles b ON b.account_id=u2.account_id AND b.user_id=u2.id
    WHERE a.account_id=p_customer AND b.account_id IN(p_partner,parent.account_id) AND a.built_in='owner' AND b.built_in='owner'
  ) THEN RAISE EXCEPTION 'Self-referrals do not qualify.'; END IF;
  IF EXISTS(SELECT FROM partners.ledger WHERE customer_id=p_customer) OR
    (NOT p_claim AND EXISTS(SELECT FROM billing.invoices WHERE account_id=p_customer AND status='paid' AND total_micros>0))
    OR (p_claim AND EXISTS(SELECT FROM partners.referrals WHERE customer_id=p_customer AND partner_id IS NOT NULL)) THEN
    RAISE EXCEPTION 'This Account already has a paid or attributed referral. Review prior earnings before changing attribution.';
  END IF;
  INSERT INTO partners.referrals(customer_id,partner_id,recruiter_id,terms,recruiter_terms,signed_up_at,source)
    VALUES(p_customer,p_partner,parent.account_id,direct.terms,parent.terms,
      CASE WHEN p_claim THEN account_at ELSE now() END,'operator')
    ON CONFLICT(customer_id) DO UPDATE SET partner_id=excluded.partner_id,recruiter_id=excluded.recruiter_id,
      campaign_id=NULL,terms=excluded.terms,recruiter_terms=excluded.recruiter_terms,
      source=excluded.source,risk=NULL,signed_up_at=excluded.signed_up_at;
END $$;

CREATE FUNCTION partners.quote(p uuid) RETURNS jsonb
LANGUAGE plpgsql STABLE SET search_path=pg_catalog,pg_temp SET timezone='UTC' AS $$
DECLARE
  factor int;
  unit text;
  cutoff timestamptz:=date_trunc('month',now());
  oldest timestamptz;
  periods int;
  total numeric;
  ids jsonb;
BEGIN
  SELECT (terms->>'buyoutMultiple')::int INTO factor FROM partners.partners WHERE account_id=p;
  IF coalesce(factor,0)<=0 THEN RAISE EXCEPTION 'No buyout clause for this partner.'; END IF;
  SELECT jsonb_agg(customer_id ORDER BY customer_id) INTO ids FROM partners.referrals WHERE risk IS NULL AND
    ((partner_id=p AND bought_out_at IS NULL) OR (recruiter_id=p AND recruiter_bought_out_at IS NULL));
  SELECT min(occurred_at) FILTER (WHERE commission>0),min(currency) INTO oldest,unit
    FROM partners.ledger WHERE partner_id=p AND ids ? customer_id::text;
  IF EXISTS(SELECT FROM partners.ledger WHERE partner_id=p AND ids ? customer_id::text AND currency<>unit) THEN
    RAISE EXCEPTION 'Reconcile the settlement currencies before calculating this buyout.'; END IF;
  oldest:=greatest(cutoff-interval '6 months',CASE WHEN oldest=date_trunc('month',oldest)
      THEN oldest ELSE coalesce(date_trunc('month',oldest)+interval '1 month',cutoff) END);
  periods:=(extract(year FROM cutoff)-extract(year FROM oldest))*12+extract(month FROM cutoff)-extract(month FROM oldest);
  IF periods>0 THEN
    SELECT sum(l.commission::numeric/l.months) INTO total
    FROM partners.ledger l CROSS JOIN LATERAL generate_series(0,l.months-1) k
    WHERE l.partner_id=p AND ids ? l.customer_id::text
      AND date_trunc('month',l.occurred_at)+make_interval(months=>k)>=oldest
      AND date_trunc('month',l.occurred_at)+make_interval(months=>k)<cutoff;
  ELSE
    SELECT sum(paid.amount) INTO total FROM (
      SELECT DISTINCT ON(l.customer_id) l.customer_id,
        CASE WHEN sum(l.revenue)>0 THEN
          billing.period_price(a.account_id,a.plan_id,a.billing_interval)::numeric
          /billing.interval_months(a.billing_interval)*max(coalesce(l.fx_rate,1))
          *sum(l.commission)/sum(l.revenue) ELSE 0 END AS amount
      FROM partners.ledger l JOIN billing.accounts a ON a.account_id=l.customer_id AND a.status='active'
      WHERE l.partner_id=p AND ids ? l.customer_id::text
      GROUP BY l.customer_id,l.invoice_id,a.account_id
      ORDER BY l.customer_id,min(l.occurred_at) DESC) paid;
  END IF;
  RETURN jsonb_build_object('amount',greatest(round(total*factor/greatest(periods,1)/billing.minor_unit(unit))*billing.minor_unit(unit),0),
    'average',round(coalesce(total,0)/greatest(periods,1)),'currency',coalesce(unit,'USD'),'months',periods,'multiple',factor,'from',oldest,'through',cutoff,
    'referrals',coalesce(jsonb_array_length(ids),0));
END $$;

CREATE FUNCTION partners.manage(a text, d jsonb) RETURNS jsonb
LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp SET timezone='UTC' AS $$
DECLARE
  id_in uuid:=nullif(d->>'id','')::uuid;
  account uuid:=nullif(d->>'accountId','')::uuid;
  partner uuid:=nullif(d->>'partnerId','')::uuid;
  customer uuid:=nullif(d->>'customerId','')::uuid;
  parent uuid:=nullif(d->>'recruiterId','')::uuid;
  cfg jsonb:=(SELECT data FROM partners.settings);
  plan partners.plans;
  org partners.partners;
  sponsor partners.partners;
  claim partners.claims;
  code_in text:=lower(btrim(d->>'code'));
  sig text:=btrim(d->>'signature');
  note text:=nullif(btrim(d->>'reason'),'');
  state text:=d->>'status';
  vals jsonb;
  uid uuid;
  cutoff date;
  ids uuid[];
  payable bigint;
  unit text:=d->>'currency';
  ref text:=nullif(btrim(d->>'reference'),'');
BEGIN
  IF partners.is_operator() IS NOT TRUE THEN RAISE EXCEPTION 'Operator required' USING ERRCODE='42501'; END IF;
  IF a='settings' THEN
    IF NOT coalesce(d->>'mode' IN ('local','both','cloud','disabled')
      AND (d->>'windowDays')::int BETWEEN 1 AND 365 AND (d->>'maxBps')::int BETWEEN 1 AND 10000
      AND unit ~ '^[A-Z]{3}$' AND jsonb_typeof(d->'rates')='object',false)
      OR EXISTS(SELECT FROM jsonb_each_text(d->'rates') r WHERE r.key !~ '^[A-Z]{3}$' OR jsonb_typeof(d->'rates'->r.key)<>'number' OR r.value::numeric<=0 OR r.value::numeric>1000000)
    THEN RAISE EXCEPTION 'Check program mode, currency, rates and attribution window.'; END IF;
    IF d->>'mode' IN ('local','both') AND NOT coalesce(d->>'siteUrl' ~ '^https://[a-zA-Z0-9.-]+(:[0-9]+)?(/[^[:space:]]*)?$'
        AND d->>'linkHost' ~ '^[a-zA-Z0-9.-]+(:[0-9]+)?$',false)
    THEN RAISE EXCEPTION 'Specify the HTTPS website and the hostname for partner links.'; END IF;
    IF (d->>'mode' IN ('both','cloud') AND coalesce(d->>'cloudUrl','') !~ '^https://[a-zA-Z0-9.-]+(:[0-9]+)?(/[^[:space:]]*)?$') OR
       (coalesce(d->>'signupUrl','')<>'' AND d->>'signupUrl' !~ '^https://[a-zA-Z0-9.-]+(:[0-9]+)?(/[^[:space:]]*)?$') THEN
      RAISE EXCEPTION 'Use HTTPS for sign-up and Cloud destinations.'; END IF;
    IF EXISTS(SELECT FROM jsonb_each(d) e WHERE NOT (cfg ? e.key)) THEN RAISE EXCEPTION 'Unrecognised program setting.'; END IF;
    UPDATE partners.settings SET data=cfg||d;
  ELSIF a='plan' THEN
    INSERT INTO partners.plans(id,name,terms,founding)
      VALUES(coalesce(id_in,gen_random_uuid()),nullif(btrim(d->>'name'),''),partners.terms(d->'terms'),coalesce((d->>'founding')::boolean,false))
      ON CONFLICT(id) DO UPDATE SET name=excluded.name,terms=excluded.terms,founding=excluded.founding RETURNING id INTO uid;
  ELSIF a='invite' THEN
    IF cfg->>'mode' NOT IN ('local','both') OR coalesce(cfg->>'siteUrl','')='' THEN RAISE EXCEPTION 'Configure your local program website first.'; END IF;
    IF coalesce(length(sig),0) NOT BETWEEN 2 AND 200 OR coalesce(length(btrim(d->>'body')),0) NOT BETWEEN 1 AND 100000 THEN
      RAISE EXCEPTION 'Review and sign the agreement before inviting this Account.'; END IF;
    IF NOT EXISTS(SELECT FROM public.accounts WHERE id=account AND kind='agency' AND closed_at IS NULL AND purged_at IS NULL)
      OR account=tenancy.install_account_id() THEN RAISE EXCEPTION 'Select an existing open agency Account.'; END IF;
    SELECT * INTO STRICT plan FROM partners.plans WHERE id=(d->>'planId')::uuid;
    vals:=partners.terms(coalesce(d->'terms',plan.terms))||jsonb_build_object('planName',plan.name,'founding',plan.founding);
    SELECT * INTO org FROM partners.partners WHERE account_id=account FOR UPDATE;
    IF FOUND AND (org.code<>code_in OR org.recruiter_id IS DISTINCT FROM parent OR org.status='terminated') THEN
      RAISE EXCEPTION 'An amendment must keep the original code and recruiter on an open partnership.'; END IF;
    IF parent IS NOT NULL THEN
      SELECT * INTO STRICT sponsor FROM partners.partners WHERE account_id=parent AND status='active' FOR UPDATE;
      IF plan.founding OR (vals-ARRAY['planName','founding']) IS DISTINCT FROM (plan.terms-ARRAY['planName','founding']) OR
         NOT coalesce((sponsor.terms->>'canRecruit')::boolean,false) OR parent=account THEN
        RAISE EXCEPTION 'A recruiter can introduce only a standard affiliate on an approved non-founding plan.'; END IF;
    END IF;
    IF NOT coalesce((d->>'override')::boolean,false) AND (
       (vals->>'directBps')::int+coalesce((sponsor.terms->>'secondBps')::int,0)>(cfg->>'maxBps')::int OR
       EXISTS(SELECT FROM partners.partners p WHERE p.recruiter_id=account AND p.status<>'terminated'
              AND (p.terms->>'directBps')::int+(vals->>'secondBps')::int>(cfg->>'maxBps')::int))
      THEN RAISE EXCEPTION 'Combined commissions exceed your limit. Review and explicitly approve the override.'; END IF;
    INSERT INTO partners.partners(account_id,code,terms,recruiter_id,plan_id)
      VALUES(account,code_in,vals,parent,plan.id) ON CONFLICT(account_id) DO NOTHING;
    IF org.account_id IS NULL THEN
      INSERT INTO partners.campaigns(partner_id,slug,name,destination,kind)
        VALUES(account,code_in,'Main link',cfg->>'siteUrl','referral');
    END IF;
    UPDATE partners.agreements SET superseded_at=now() WHERE partner_id=account AND signed_at IS NULL AND superseded_at IS NULL;
    INSERT INTO partners.agreements(partner_id,plan_id,terms,body,pdf,signature,operator_id,digest)
      VALUES(account,plan.id,vals,d->>'body',nullif(d->>'pdf',''),sig,tenancy.principal_id(),
        encode(sha256(convert_to(jsonb_build_array(account,vals,d->'body',d->'pdf',sig,tenancy.principal_id(),now())::text,'UTF8')),'hex'))
      RETURNING id INTO uid;
    PERFORM partners.alert(account,'invite','Your Partner Program agreement is ready for the Account Owner to review and sign.');
  ELSIF a='status' THEN
    IF note IS NULL THEN RAISE EXCEPTION 'Give a reason for the status change.'; END IF;
    UPDATE partners.partners SET status=state,terminated_at=CASE WHEN state='terminated' THEN now() END
      WHERE account_id=account AND status<>'terminated' AND
        ((status='active' AND state='suspended') OR (status='suspended' AND state='active') OR state='terminated');
    IF NOT FOUND THEN RAISE EXCEPTION 'Invalid partner status change.'; END IF;
    IF state='terminated' THEN
      UPDATE partners.agreements SET superseded_at=now() WHERE partner_id=account AND signed_at IS NULL AND superseded_at IS NULL;
      DELETE FROM partners.waivers WHERE account_id=account AND partner_only;
    END IF;
    PERFORM partners.alert(account,'status','Your partnership status changed to '||state||'.');
  ELSIF a='waiver' THEN
    INSERT INTO partners.waivers(account_id,bps,ends_at,partner_only,reason)
    VALUES(account,(d->>'bps')::int,nullif(d->>'endsAt','')::timestamptz,coalesce((d->>'partnerOnly')::boolean,false),note)
    ON CONFLICT(account_id) DO UPDATE SET bps=excluded.bps,ends_at=excluded.ends_at,partner_only=excluded.partner_only,reason=excluded.reason;
  ELSIF a='resource' THEN
    IF coalesce(d->>'url','')<>'' AND d->>'url' !~ '^https://[^[:space:]]+$' THEN RAISE EXCEPTION 'Provide an HTTPS address.'; END IF;
    INSERT INTO partners.resources(plan_id,title,body,category,url)
      VALUES(nullif(d->>'planId','')::uuid,nullif(btrim(d->>'title'),''),coalesce(d->>'body',''),d->>'category',d->>'url') RETURNING id INTO uid;
  ELSIF a='discount' THEN
    INSERT INTO partners.discounts(code,bps,amount,currency,months,plan_id,ends_at,max_uses,partner_id)
      VALUES(upper(code_in),coalesce((d->>'bps')::int,0),coalesce((d->>'amount')::bigint,0),unit,(d->>'months')::int,
        nullif(d->>'planId',''),nullif(d->>'endsAt','')::timestamptz,nullif((d->>'maxUses')::int,0),partner);
  ELSIF a='resolve' THEN
    SELECT * INTO STRICT claim FROM partners.claims WHERE id=id_in AND status='pending' FOR UPDATE;
    IF (d->>'approve')::boolean THEN
      IF claim.created_at>(SELECT created_at+interval '30 days' FROM public.accounts WHERE id=customer)
         AND NOT coalesce((d->>'override')::boolean,false) THEN RAISE EXCEPTION 'This claim needs the late-claim override.'; END IF;
      PERFORM partners.assign(customer,claim.partner_id,true);
    END IF;
    UPDATE partners.claims SET status=CASE WHEN (d->>'approve')::boolean THEN 'approved' ELSE 'rejected' END,
      reason=note,customer_id=customer WHERE id=id_in;
  ELSIF a='attribute' THEN
    IF note IS NULL THEN RAISE EXCEPTION 'Record why the referral was corrected.'; END IF;
    PERFORM partners.assign(customer,partner,false);
  ELSIF a='risk' THEN
    IF note IS NULL THEN RAISE EXCEPTION 'Give a review reason.'; END IF;
    UPDATE partners.referrals SET risk=CASE WHEN (d->>'approve')::boolean THEN NULL ELSE 'rejected' END
      WHERE customer_id=customer AND risk IS NOT NULL;
    IF NOT FOUND THEN RAISE EXCEPTION 'No open review.'; END IF;
  ELSIF a IN ('pay','quote','buyout') THEN
    SELECT * INTO STRICT org FROM partners.partners WHERE account_id=partner AND status<>'pending' FOR UPDATE;
    IF a='pay' THEN
      cutoff:=(d->>'through')::date;
      IF cutoff>=current_date THEN RAISE EXCEPTION 'Close the statement period first.'; END IF;
      SELECT array_agg(id),sum(commission) INTO ids,payable FROM (
        SELECT id,commission FROM partners.ledger WHERE partner_id=partner AND currency=unit AND payout_id IS NULL
          AND occurred_at<cutoff+1 FOR UPDATE) l;
      IF EXISTS(SELECT FROM partners.referrals r JOIN partners.ledger l USING(customer_id)
          WHERE l.id=ANY(ids) AND r.risk IS NOT NULL FOR SHARE OF r) THEN
        RAISE EXCEPTION 'Resolve the held referral before recording this payment.'; END IF;
      IF payable IS NULL OR payable<=0 OR payable IS DISTINCT FROM (d->>'amount')::bigint THEN
        RAISE EXCEPTION 'The payable balance changed or is not positive. Refresh the statement.'; END IF;
      INSERT INTO partners.payouts(partner_id,currency,amount,reference,through)
        VALUES(partner,unit,payable,ref,cutoff) RETURNING id INTO uid;
      UPDATE partners.ledger SET payout_id=uid WHERE id=ANY(ids);
      PERFORM partners.alert(partner,'payout','Payment recorded for the statement through '||cutoff||'.');
    ELSE
      PERFORM 1 FROM partners.referrals WHERE partner_id=partner OR recruiter_id=partner FOR UPDATE;
      vals:=partners.quote(partner);
      IF a='quote' THEN RETURN vals; END IF;
      payable:=(vals->>'amount')::bigint;
      IF payable<=0 OR payable IS DISTINCT FROM (d->>'amount')::bigint THEN RAISE EXCEPTION 'Refresh the buyout calculation before recording payment.'; END IF;
      INSERT INTO partners.buyouts(partner_id,currency,amount,reference,calculation)
        VALUES(partner,vals->>'currency',payable,ref,vals) RETURNING id INTO uid;
      UPDATE partners.referrals SET bought_out_at=now() WHERE partner_id=partner AND bought_out_at IS NULL AND risk IS NULL;
      UPDATE partners.referrals SET recruiter_bought_out_at=now() WHERE recruiter_id=partner AND recruiter_bought_out_at IS NULL AND risk IS NULL;
      PERFORM partners.alert(partner,'statement','A buyout payment was recorded. Calculation: '||vals::text);
    END IF;
  ELSE RAISE EXCEPTION 'Unknown operator action.'; END IF;
  RETURN jsonb_build_object('id',uid,'ok',true);
END $$;

CREATE FUNCTION partners.member_action(a text,d jsonb) RETURNS jsonb
LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $$
DECLARE
  me uuid:=tenancy.account_id();
  perms jsonb:=partners.permissions();
  org partners.partners;
  cfg jsonb:=(SELECT data FROM partners.settings);
  agreement partners.agreements;
  uid uuid:=nullif(d->>'id','')::uuid;
  sig text:=btrim(d->>'signature');
  dest text:=d->>'destination';
  new_perms jsonb:=d->'permissions';
BEGIN
  IF jsonb_array_length(perms)=0 THEN RAISE EXCEPTION 'No partner permissions' USING ERRCODE='42501'; END IF;
  SELECT * INTO STRICT org FROM partners.partners WHERE account_id=me FOR UPDATE;
  IF a='sign' AND perms ? 'owner' AND org.status IN ('pending','active') AND cfg->>'mode' IN ('local','both') THEN
    IF coalesce(length(sig),0) NOT BETWEEN 2 AND 200 THEN RAISE EXCEPTION 'Sign with your full name.'; END IF;
    SELECT * INTO STRICT agreement FROM partners.agreements WHERE partner_id=me AND id=uid
      AND signed_at IS NULL AND superseded_at IS NULL FOR UPDATE;
    UPDATE partners.agreements SET owner_id=tenancy.principal_id(),owner_signature=sig,signed_at=now(),
      digest=encode(sha256(convert_to(jsonb_build_array(digest,sig,tenancy.principal_id(),now())::text,'UTF8')),'hex')
      WHERE id=uid;
    UPDATE partners.partners SET status='active',terms=agreement.terms,plan_id=agreement.plan_id WHERE account_id=me;
    IF agreement.terms->>'canRecruit'='true' AND NOT EXISTS(
        SELECT FROM partners.campaigns WHERE partner_id=me AND kind='recruit' AND NOT archived) THEN
      INSERT INTO partners.campaigns(partner_id,slug,name,destination,kind)
        VALUES(me,'join-'||left(org.code,58),'Affiliate invitation',cfg->>'siteUrl','recruit')
        ON CONFLICT(slug) DO NOTHING;
      IF NOT FOUND THEN
        INSERT INTO partners.campaigns(partner_id,slug,name,destination,kind)
          VALUES(me,'join-'||uid::text,'Affiliate invitation',cfg->>'siteUrl','recruit');
      END IF;
    END IF;
    IF (agreement.terms->>'waiverBps')::int>0 THEN
      INSERT INTO partners.waivers(account_id,bps,partner_only,reason)
        VALUES(me,(agreement.terms->>'waiverBps')::int,true,'Signed partner agreement '||uid)
        ON CONFLICT(account_id) DO UPDATE SET bps=excluded.bps,ends_at=NULL,partner_only=true,reason=excluded.reason;
    ELSE
      DELETE FROM partners.waivers WHERE account_id=me AND partner_only;
    END IF;
    PERFORM partners.alert(me,'signed','Your signed agreement is available in Partner Program.');
    IF org.status='pending' AND org.recruiter_id IS NOT NULL THEN
      PERFORM partners.alert(org.recruiter_id,'recruit','An affiliate you introduced has joined the program.');
    END IF;
  ELSIF org.status='pending' THEN RAISE EXCEPTION 'The Account Owner must sign the agreement first.';
  ELSIF a='grant' AND perms ? 'owner' AND org.status='active' THEN
    IF jsonb_typeof(new_perms)<>'array' OR NOT new_perms <@ '["analytics","links","finance","payouts"]'::jsonb THEN
      RAISE EXCEPTION 'Unknown partner permission.'; END IF;
    IF NOT EXISTS(SELECT FROM public.account_user_roles WHERE account_id=me AND user_id=(d->>'userId')::uuid) THEN
      RAISE EXCEPTION 'Choose a team member on this Account.'; END IF;
    INSERT INTO partners.team(partner_id,user_id,permissions) VALUES(me,(d->>'userId')::uuid,new_perms)
      ON CONFLICT(partner_id,user_id) DO UPDATE SET permissions=excluded.permissions;
  ELSIF a='preferences' AND perms ? 'owner' AND org.status='active' THEN
    IF NOT coalesce(d->>'digest' IN ('off','weekly','monthly') AND jsonb_typeof(d->'email')='boolean'
       AND jsonb_typeof(d->'inApp')='boolean' AND jsonb_typeof(d->'events')='array',false)
      THEN RAISE EXCEPTION 'Check notification preferences.'; END IF;
    UPDATE partners.partners SET preferences=d WHERE account_id=me;
  ELSIF org.status<>'active' OR cfg->>'mode' NOT IN ('local','both') THEN RAISE EXCEPTION 'Promotion is inactive.';
  ELSIF a='payoutDetails' AND perms ? 'payouts' THEN
    IF length(d->>'details')>500 THEN RAISE EXCEPTION 'Enter a short payout contact.'; END IF;
    UPDATE partners.partners SET payout_details=btrim(d->>'details') WHERE account_id=me;
  ELSIF a='campaign' AND perms ? 'links' THEN
    IF (d->>'kind'='recruit' AND NOT coalesce((org.terms->>'canRecruit')::boolean,false)) THEN
      RAISE EXCEPTION 'Recruitment is disabled for this partnership.'; END IF;
    IF dest IS NULL OR dest !~ '^https://[a-zA-Z0-9.-]+(:[0-9]+)?(/[^[:space:]]*)?$' OR
       split_part(dest,'/',3) NOT IN (split_part(cfg->>'siteUrl','/',3),split_part(coalesce(cfg->>'signupUrl',''), '/',3)) OR
       length(dest)>2048 OR length(d->>'name')>160 OR length(d->>'channel')>128 THEN
      RAISE EXCEPTION 'Use an approved destination on the program website.'; END IF;
    INSERT INTO partners.campaigns(partner_id,slug,name,destination,kind,channel)
      VALUES(me,lower(btrim(d->>'slug')),nullif(btrim(d->>'name'),''),dest,d->>'kind',coalesce(d->>'channel','')) RETURNING id INTO uid;
  ELSIF a='archive' AND perms ? 'links' THEN
    UPDATE partners.campaigns SET archived=true WHERE id=uid AND partner_id=me AND slug<>org.code AND NOT archived;
    IF NOT FOUND THEN RAISE EXCEPTION 'Choose an active campaign other than the main link.'; END IF;
  ELSIF a='claim' AND perms ? 'analytics' THEN
    IF (d->>'introducedAt')::date>current_date OR length(d->>'details')>4096 OR length(d->>'name')>160 THEN
      RAISE EXCEPTION 'Check the introduction date, name and supporting details.'; END IF;
    INSERT INTO partners.claims(partner_id,name,details,introduced_at)
      VALUES(me,nullif(btrim(d->>'name'),''),nullif(btrim(d->>'details'),''),(d->>'introducedAt')::date) RETURNING id INTO uid;
  ELSE RAISE EXCEPTION 'Missing partner permission' USING ERRCODE='42501'; END IF;
  RETURN jsonb_build_object('ok',true,'id',uid);
END $$;

CREATE FUNCTION partners.change(staff boolean,a text,d jsonb) RETURNS jsonb
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp SET timezone='UTC' AS $$
DECLARE answer jsonb; change_id uuid;
BEGIN
  IF staff IS NULL OR a IS NULL OR d IS NULL OR jsonb_typeof(d)<>'object' THEN RAISE EXCEPTION 'Invalid partner action.'; END IF;
  IF staff THEN answer:=partners.manage(a,d);
  ELSE answer:=partners.member_action(a,d); END IF;
  INSERT INTO partners.history(actor_account,actor,action,data)
    VALUES(tenancy.account_id(),tenancy.principal_id(),a,d-ARRAY['pdf','body','signature','details'])
    RETURNING id INTO change_id;
  RETURN answer||jsonb_build_object('changeId',change_id);
END $$;

CREATE FUNCTION partners.digests() RETURNS void LANGUAGE plpgsql
SET search_path=pg_catalog,pg_temp SET timezone='UTC' AS $$
DECLARE
  rec record;
  nid uuid;
  recipients text[];
BEGIN
  -- Enqueue once per currency and month, even if workers overlap.
  FOR rec IN
    WITH periods AS (
      SELECT partner_id, date_trunc('month',occurred_at)::date AS period, currency,
        coalesce(sum(commission) FILTER (WHERE tier=1 AND commission>0),0) AS direct,
        coalesce(sum(commission) FILTER (WHERE tier=2 AND commission>0),0) AS indirect,
        coalesce(sum(commission) FILTER (WHERE commission<0),0) AS adjustments,
        sum(commission) AS net
      FROM partners.ledger
      WHERE occurred_at>=date_trunc('month',now())-interval '1 month'
        AND occurred_at<date_trunc('month',now())
      GROUP BY 1,2,3
    ), queued AS (
      INSERT INTO partners.statements(partner_id,period,currency)
        SELECT partner_id,period,currency FROM periods
        ON CONFLICT DO NOTHING RETURNING *
    )
    SELECT * FROM periods JOIN queued USING(partner_id,period,currency)
  LOOP
    PERFORM partners.alert(rec.partner_id,'statement',format(
      'Partner statement for %s (%s). Direct commissions %s, second-tier commissions %s, adjustments %s, net %s. Open your statement to review holds and payments.',
      to_char(rec.period,'YYYY-MM'),rec.currency,trim_scale(rec.direct/1000000::numeric),
      trim_scale(rec.indirect/1000000::numeric),trim_scale(rec.adjustments/1000000::numeric),trim_scale(rec.net/1000000::numeric)));
  END LOOP;
  FOR rec IN SELECT p.account_id, p.preferences->>'digest' AS period FROM partners.partners p
    WHERE p.preferences->>'digest' IN ('weekly','monthly') AND p.preferences->>'email'='true'
      AND EXISTS(SELECT FROM partners.notifications n WHERE n.partner_id=p.account_id AND n.digested_at IS NULL
      AND n.created_at<date_trunc(CASE WHEN p.preferences->>'digest'='weekly' THEN 'week' ELSE 'month' END,now()))
    LIMIT 100 FOR UPDATE SKIP LOCKED LOOP
    SELECT array_agg(u.email) INTO recipients FROM public.users u JOIN public.account_user_roles r
      ON r.account_id=u.account_id AND r.user_id=u.id
      WHERE r.account_id=rec.account_id AND r.built_in='owner' AND u.deactivated_at IS NULL;
    IF cardinality(recipients)>0 THEN
      nid:=gen_random_uuid();
      WITH changed AS (
        UPDATE partners.notifications SET digested_at=now() WHERE partner_id=rec.account_id AND digested_at IS NULL
          AND created_at<date_trunc(CASE WHEN rec.period='weekly' THEN 'week' ELSE 'month' END,now()) RETURNING kind
      ), totals AS (SELECT kind,count(*) AS n FROM changed GROUP BY kind)
      INSERT INTO billing.mail(account_id,id,recipients,subject,body,created_at)
      SELECT rec.account_id,nid,recipients,'Partner Program digest',
        string_agg(kind||': '||n,E'\n')||E'\nOpen Partner Program to view your statement.',now() FROM totals HAVING count(*)>0;
    END IF;
  END LOOP;
END $$;
REVOKE EXECUTE ON ALL FUNCTIONS IN SCHEMA partners FROM PUBLIC;
GRANT EXECUTE ON FUNCTION partners.dashboard(boolean,boolean),partners.change(boolean,text,jsonb) TO mados_app;
