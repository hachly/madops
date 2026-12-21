-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE
-- contract: none. Additive tables for optional public partner link sharing.

-- Each installation holds only its own side of a connection. Neither side
-- stores the other Account's ID, user details, commissions or credentials.
CREATE TABLE partners.cloud_requests (
  account_id uuid PRIMARY KEY REFERENCES public.accounts,
  id uuid NOT NULL UNIQUE DEFAULT gen_random_uuid(),
  origin text NOT NULL,
  cloud_url text NOT NULL
);
CREATE TABLE partners.cloud_approvals (
  id uuid PRIMARY KEY,
  partner_id uuid NOT NULL REFERENCES partners.partners,
  origin text NOT NULL,
  revoked_at timestamptz
);
CREATE INDEX partner_cloud_approvals ON partners.cloud_approvals(partner_id) WHERE revoked_at IS NULL;
DO $$
DECLARE name text;
BEGIN
  FOREACH name IN ARRAY ARRAY['cloud_requests','cloud_approvals'] LOOP
    EXECUTE format('REVOKE ALL ON partners.%I FROM PUBLIC, mados_app',name);
    EXECUTE format('ALTER TABLE partners.%I ENABLE ROW LEVEL SECURITY',name);
    EXECUTE format('ALTER TABLE partners.%I FORCE ROW LEVEL SECURITY',name);
    EXECUTE format('CREATE POLICY migrator_all ON partners.%I TO mados_migrator USING (true) WITH CHECK (true)',name);
  END LOOP;
END $$;

CREATE FUNCTION partners.cloud_pair(a text, site text, token uuid)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $$
DECLARE
  me uuid:=tenancy.account_id();
  cfg jsonb:=(SELECT data FROM partners.settings WHERE id);
  enabled boolean:=coalesce(cfg->>'mode' IN ('cloud','both')
    AND cfg->>'cloudUrl' ~ '^https://[a-zA-Z0-9.-]+(:[0-9]+)?(/[^[:space:]]*)?$',false);
  eligible boolean:=coalesce(cfg->>'mode' IN ('local','both') AND EXISTS(
    SELECT FROM partners.partners WHERE account_id=me AND status='active'),false);
BEGIN
  IF NOT (partners.permissions() ? 'owner') OR NOT EXISTS(
       SELECT FROM public.accounts WHERE id=me AND kind='agency' AND closed_at IS NULL AND purged_at IS NULL)
     OR NOT permissions.caller_may_tool(CASE WHEN a='read' THEN 'accounts.partner-cloud.get'
       ELSE 'accounts.partner-cloud.update' END) THEN
    RAISE EXCEPTION 'Agency Owner required' USING ERRCODE='42501';
  END IF;
  IF a IN ('request','approve') AND NOT coalesce(site ~ '^https://[a-z0-9.-]+(:[0-9]+)?$',false) THEN
    RAISE EXCEPTION 'An HTTPS origin is required';
  END IF;
  IF a='request' AND enabled THEN
    INSERT INTO partners.cloud_requests(account_id,origin,cloud_url)
      VALUES(me,site,cfg->>'cloudUrl') ON CONFLICT(account_id) DO UPDATE
      SET id=gen_random_uuid(),origin=excluded.origin,cloud_url=excluded.cloud_url;
  ELSIF a='disconnect' THEN
    DELETE FROM partners.cloud_requests WHERE account_id=me;
  ELSIF a='approve' AND eligible AND token IS NOT NULL THEN
    INSERT INTO partners.cloud_approvals(id,partner_id,origin) VALUES(token,me,site);
  ELSIF a='revoke' AND token IS NOT NULL THEN
    UPDATE partners.cloud_approvals SET revoked_at=now()
      WHERE partner_id=me AND id=token AND revoked_at IS NULL;
    IF NOT FOUND THEN RAISE EXCEPTION 'Unknown approval'; END IF;
  ELSIF a IS DISTINCT FROM 'read' THEN
    RAISE EXCEPTION 'Connection not available' USING ERRCODE='42501';
  END IF;
  IF a<>'read' THEN
    INSERT INTO partners.history(actor_account,actor,action,data)
      VALUES(me,tenancy.principal_id(),'cloud.'||a,jsonb_build_object('origin',site));
  END IF;
  RETURN jsonb_build_object('enabled',enabled,'eligible',eligible,
    'request',(SELECT jsonb_build_object('id',id,'origin',origin) FROM partners.cloud_requests
             WHERE enabled AND account_id=me AND cloud_url=cfg->>'cloudUrl'),
    'approvals',coalesce((SELECT jsonb_agg(jsonb_build_object('id',id,'origin',origin) ORDER BY origin,id)
             FROM partners.cloud_approvals WHERE partner_id=me AND revoked_at IS NULL),'[]'::jsonb));
END $$;
REVOKE ALL ON FUNCTION partners.cloud_pair(text,text,uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION partners.cloud_pair(text,text,uuid) TO mados_app;
