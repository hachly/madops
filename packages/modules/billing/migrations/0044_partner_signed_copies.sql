-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

-- contract: none. Earlier workers send these emails without their attachment.
ALTER TABLE billing.mail ADD COLUMN attachments jsonb;

CREATE OR REPLACE FUNCTION partners.alert(p_id uuid,p_kind text,p_message text) RETURNS void
LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $$
DECLARE
  pref jsonb;
  recipients text[];
  nid uuid:=gen_random_uuid();
  invite boolean:=p_kind='invite';
  offer jsonb;
BEGIN
  SELECT preferences INTO pref FROM partners.partners WHERE account_id=p_id;
  IF NOT FOUND THEN RETURN; END IF;
  IF p_kind NOT IN ('invite','signed','status','statement') AND pref ? 'events'
      AND NOT (pref->'events' ? p_kind) THEN RETURN; END IF;
  INSERT INTO partners.notifications(id,partner_id,kind,message) VALUES(nid,p_id,p_kind,p_message);
  IF p_kind IN ('invite','status','statement') OR
     (p_kind<>'signed' AND coalesce((pref->>'email')::boolean,false) AND coalesce(pref->>'digest','off')='off') THEN
    SELECT array_agg(u.email) INTO recipients FROM public.users u JOIN public.account_user_roles r
      ON r.account_id=u.account_id AND r.user_id=u.id
      WHERE r.account_id=p_id AND r.built_in='owner' AND u.deactivated_at IS NULL;
    IF invite THEN
      SELECT a.terms INTO offer FROM partners.agreements a
        WHERE a.partner_id=p_id AND a.signed_at IS NULL AND a.superseded_at IS NULL
        ORDER BY a.created_at DESC LIMIT 1;
    END IF;
    IF cardinality(recipients)>0 THEN
      INSERT INTO billing.mail(account_id,id,recipients,subject,body,page,action,created_at)
        VALUES(p_id,nid,recipients,
          CASE WHEN invite THEN 'Your partner agreement is ready to sign' ELSE 'Partner Program' END,
          CASE WHEN NOT invite THEN p_message
            WHEN offer IS NULL THEN 'Review the agreement and sign it to get your referral link.'
            ELSE 'Review the agreement and sign it to get your referral link.'||E'\n\n  Plan: '||(offer->>'planName')
              ||E'\n  Commission: '||trim(to_char((offer->>'directBps')::numeric/100,'FM990.99'),'.')||'%'
              ||CASE WHEN coalesce((offer->>'secondBps')::int,0)>0
                THEN E'\n  Second tier: '||trim(to_char((offer->>'secondBps')::numeric/100,'FM990.99'),'.')||'%' ELSE '' END
            END,
          'partners',
          CASE WHEN invite THEN 'Review and sign' ELSE 'Open Partner Program' END,
          now());
    END IF;
  END IF;
END $$;
REVOKE ALL ON FUNCTION partners.alert(uuid,text,text) FROM PUBLIC;

CREATE FUNCTION partners.mail_signed(p_agreement uuid, p_pdf text) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp SET timezone='UTC' AS $$
DECLARE
  g partners.agreements;
  business text;
  owners text[];
  operators text[];
  files jsonb;
  facts text;
BEGIN
  SELECT * INTO g FROM partners.agreements
    WHERE id=p_agreement AND partner_id=tenancy.account_id() AND owner_id=tenancy.principal_id()
      AND signed_at=now() AND tenancy.sub_account_id() IS NULL;
  IF NOT FOUND THEN RAISE EXCEPTION 'Only the signature made in this request can be sent' USING ERRCODE='insufficient_privilege'; END IF;
  IF p_pdf IS NOT NULL AND (left(p_pdf,7)<>'JVBERi0' OR length(p_pdf)>11184812) THEN
    RAISE EXCEPTION 'Expected a PDF up to 8 MB'; END IF;
  SELECT name INTO business FROM public.accounts WHERE id=g.partner_id;
  SELECT array_agg(u.email) INTO owners FROM public.users u JOIN public.account_user_roles r
    ON r.account_id=u.account_id AND r.user_id=u.id
    WHERE r.account_id=g.partner_id AND r.built_in='owner' AND u.deactivated_at IS NULL;
  SELECT array_agg(u.email) INTO operators FROM public.users u
    WHERE u.account_id=tenancy.install_account_id() AND u.deactivated_at IS NULL;
  files:=CASE WHEN p_pdf IS NULL THEN NULL ELSE jsonb_build_array(jsonb_build_object(
    'fileName',(g.terms->>'planName')||' Agreement.pdf','contentType','application/pdf','contentBase64',p_pdf)) END;
  facts:=E'\n\n  Plan: '||(g.terms->>'planName')||E'\n  Signed by: '||g.owner_signature||E'\n  Signed on: '||to_char(g.signed_at,'DD Mon YYYY');
  IF cardinality(owners)>0 THEN
    INSERT INTO billing.mail(account_id,id,recipients,subject,body,page,action,attachments,created_at)
      VALUES(g.partner_id,gen_random_uuid(),owners,'Signed: '||(g.terms->>'planName')||' Agreement',
        'Your signed agreement is attached.'||facts,'partners','Open Partner Program',files,now());
  END IF;
  IF cardinality(operators)>0 THEN
    INSERT INTO billing.mail(account_id,id,recipients,subject,body,page,action,attachments,created_at)
      VALUES(tenancy.install_account_id(),gen_random_uuid(),operators,business||' signed the '||(g.terms->>'planName')||' Agreement',
        'The signed agreement is attached.'||E'\n\n  Partner: '||business||substr(facts,2),'/operator/partners','Open Partner Program',files,now());
  END IF;
END $$;
REVOKE ALL ON FUNCTION partners.mail_signed(uuid,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION partners.mail_signed(uuid,text) TO mados_app;
