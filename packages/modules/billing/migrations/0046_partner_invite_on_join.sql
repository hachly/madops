-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

-- contract: none. Same alert signature; the billing job sends an agreement once its Account has an Owner.
CREATE FUNCTION partners.invite_mail(p_id uuid, p_mail uuid) RETURNS void
LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $$
DECLARE
  recipients text[];
  offer jsonb;
BEGIN
  SELECT a.terms INTO offer FROM partners.agreements a
    WHERE a.partner_id=p_id AND a.signed_at IS NULL AND a.superseded_at IS NULL
    ORDER BY a.created_at DESC LIMIT 1;
  IF NOT FOUND THEN RETURN; END IF;
  SELECT array_agg(u.email) INTO recipients FROM public.users u JOIN public.account_user_roles r
    ON r.account_id=u.account_id AND r.user_id=u.id
    WHERE r.account_id=p_id AND r.built_in='owner' AND u.deactivated_at IS NULL;
  IF coalesce(cardinality(recipients),0)=0 THEN RETURN; END IF;
  INSERT INTO billing.mail(account_id,id,recipients,subject,body,page,action,created_at)
    VALUES(p_id,p_mail,recipients,'Your partner agreement is ready to sign',
      'Review the agreement and sign it to get your referral link.'||E'\n\n  Plan: '||(offer->>'planName')
        ||E'\n  Commission: '||trim(to_char((offer->>'directBps')::numeric/100,'FM990.99'),'.')||'%'
        ||CASE WHEN coalesce((offer->>'secondBps')::int,0)>0
          THEN E'\n  Second tier: '||trim(to_char((offer->>'secondBps')::numeric/100,'FM990.99'),'.')||'%' ELSE '' END,
      'partners','Review and sign',now());
END $$;
REVOKE ALL ON FUNCTION partners.invite_mail(uuid,uuid) FROM PUBLIC;

CREATE OR REPLACE FUNCTION partners.alert(p_id uuid,p_kind text,p_message text) RETURNS void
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
  IF p_kind='invite' THEN
    PERFORM partners.invite_mail(p_id,nid);
    RETURN;
  END IF;
  IF p_kind IN ('status','statement') OR
     (p_kind<>'signed' AND coalesce((pref->>'email')::boolean,false) AND coalesce(pref->>'digest','off')='off') THEN
    SELECT array_agg(u.email) INTO recipients FROM public.users u JOIN public.account_user_roles r
      ON r.account_id=u.account_id AND r.user_id=u.id
      WHERE r.account_id=p_id AND r.built_in='owner' AND u.deactivated_at IS NULL;
    IF cardinality(recipients)>0 THEN
      INSERT INTO billing.mail(account_id,id,recipients,subject,body,page,action,created_at)
        VALUES(p_id,nid,recipients,'Partner Program',p_message,'partners','Open Partner Program',now());
    END IF;
  END IF;
END $$;
REVOKE ALL ON FUNCTION partners.alert(uuid,text,text) FROM PUBLIC;

CREATE FUNCTION partners.send_waiting_invites() RETURNS void
LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $$
DECLARE
  waiting uuid;
BEGIN
  FOR waiting IN
    SELECT a.partner_id FROM partners.agreements a JOIN partners.partners p ON p.account_id=a.partner_id
     WHERE a.signed_at IS NULL AND a.superseded_at IS NULL AND p.status IN ('pending','active')
       AND EXISTS (SELECT FROM public.account_user_roles r JOIN public.users u ON u.account_id=r.account_id AND u.id=r.user_id
                    WHERE r.account_id=a.partner_id AND r.built_in='owner' AND u.deactivated_at IS NULL)
       AND NOT EXISTS (SELECT FROM billing.mail m WHERE m.account_id=a.partner_id AND m.page='partners'
                        AND m.action='Review and sign' AND m.created_at>=a.created_at)
  LOOP
    PERFORM partners.invite_mail(waiting,gen_random_uuid());
  END LOOP;
END $$;
REVOKE ALL ON FUNCTION partners.send_waiting_invites() FROM PUBLIC;
