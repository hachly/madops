-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

-- contract: none. New mail columns are optional; earlier workers keep sending billing emails.
ALTER TABLE billing.mail ADD COLUMN page text, ADD COLUMN action text;

UPDATE partners.settings SET data = jsonb_build_object('legalParty', '', 'legalLaw', '') || data;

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
  IF p_kind IN ('invite','signed','status','statement') OR
     (coalesce((pref->>'email')::boolean,false) AND coalesce(pref->>'digest','off')='off') THEN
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
