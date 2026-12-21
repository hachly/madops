-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE
-- contract: none. Additive, installation-owned data. No application table access.
CREATE SCHEMA partners;
REVOKE ALL ON SCHEMA partners FROM PUBLIC;
GRANT USAGE ON SCHEMA partners TO mados_app;
ALTER DEFAULT PRIVILEGES IN SCHEMA partners REVOKE EXECUTE ON FUNCTIONS FROM PUBLIC;

CREATE TABLE partners.settings (
  id boolean PRIMARY KEY DEFAULT true CHECK(id),
  data jsonb NOT NULL
);
INSERT INTO partners.settings(data) VALUES
('{"mode":"local","siteUrl":"","linkHost":"","signupUrl":"","windowDays":90,"currency":"USD","rates":{},"maxBps":5000,"cloudUrl":"https://app.madops.ai/agency/partners"}');
CREATE TABLE partners.plans (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(), name text NOT NULL UNIQUE,
  terms jsonb NOT NULL, founding boolean NOT NULL DEFAULT false, created_at timestamptz NOT NULL DEFAULT now()
);
INSERT INTO partners.plans(name,terms,founding) VALUES
('Standard Affiliate','{"directBps":2000,"secondBps":0,"duration":"lifetime","months":12,"buyoutMultiple":0,"noticeDays":30,"canRecruit":false,"waiverBps":0}',false),
('Recruiting Affiliate','{"directBps":2000,"secondBps":500,"duration":"lifetime","months":12,"buyoutMultiple":0,"noticeDays":30,"canRecruit":true,"waiverBps":0}',false);

CREATE TABLE partners.partners (
  account_id uuid PRIMARY KEY REFERENCES public.accounts(id),
  code text UNIQUE NOT NULL CHECK(code ~ '^[a-z0-9][a-z0-9_-]{1,62}$'),
  plan_id uuid NOT NULL REFERENCES partners.plans, terms jsonb NOT NULL,
  status text NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','active','suspended','terminated')),
  recruiter_id uuid REFERENCES partners.partners, created_at timestamptz NOT NULL DEFAULT now(),
  terminated_at timestamptz, payout_details text, preferences jsonb NOT NULL DEFAULT '{}',
  CHECK(recruiter_id <> account_id)
);
CREATE TABLE partners.agreements (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(), partner_id uuid NOT NULL REFERENCES partners.partners,
  plan_id uuid NOT NULL REFERENCES partners.plans, terms jsonb NOT NULL,
  body text NOT NULL, pdf text, signature text NOT NULL, operator_id text NOT NULL,
  owner_signature text, owner_id text, signed_at timestamptz, created_at timestamptz NOT NULL DEFAULT now(),
  superseded_at timestamptz, digest text NOT NULL,
  CHECK ((signed_at IS NULL) = (owner_signature IS NULL))
);
CREATE UNIQUE INDEX one_offer ON partners.agreements(partner_id) WHERE signed_at IS NULL AND superseded_at IS NULL;
CREATE TABLE partners.team (
  partner_id uuid REFERENCES partners.partners, user_id uuid NOT NULL, permissions jsonb NOT NULL,
  PRIMARY KEY(partner_id,user_id), FOREIGN KEY (partner_id,user_id) REFERENCES public.users(account_id,id) ON DELETE CASCADE
);
CREATE TABLE partners.campaigns (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),partner_id uuid NOT NULL REFERENCES partners.partners,
  slug text UNIQUE NOT NULL CHECK(slug ~ '^[a-z0-9][a-z0-9_-]{1,62}$'),
  name text NOT NULL, destination text NOT NULL, kind text NOT NULL CHECK(kind IN ('referral','recruit')),
  archived boolean NOT NULL DEFAULT false,created_at timestamptz NOT NULL DEFAULT now(),channel text NOT NULL DEFAULT ''
);
CREATE INDEX partner_campaigns ON partners.campaigns(partner_id);
CREATE TABLE partners.visits (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),campaign_id uuid REFERENCES partners.campaigns,
  partner_id uuid NOT NULL REFERENCES partners.partners,visitor text,kind text NOT NULL CHECK(kind IN ('click','view')),
  country text,device text,source text,at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX partner_traffic ON partners.visits(partner_id,at DESC);
CREATE TABLE partners.waivers (
  account_id uuid PRIMARY KEY REFERENCES public.accounts, bps int NOT NULL CHECK(bps BETWEEN 0 AND 10000),
  ends_at timestamptz, partner_only boolean NOT NULL DEFAULT false, reason text NOT NULL
);
CREATE TABLE partners.discounts (
  code text PRIMARY KEY CHECK(code ~ '^[A-Z0-9_-]{2,64}$'), bps int NOT NULL DEFAULT 0 CHECK(bps BETWEEN 0 AND 10000),
  amount bigint NOT NULL DEFAULT 0 CHECK(amount>=0), currency text NOT NULL CHECK(currency ~ '^[A-Z]{3}$'),
  months int NOT NULL CHECK(months BETWEEN 0 AND 1200), plan_id text, ends_at timestamptz, max_uses int CHECK(max_uses>=0),
  partner_id uuid NOT NULL REFERENCES partners.partners,
  CHECK((bps>0)<>(amount>0))
);
CREATE TABLE partners.referrals (
  customer_id uuid PRIMARY KEY REFERENCES public.accounts, partner_id uuid REFERENCES partners.partners,
  recruiter_id uuid REFERENCES partners.partners, terms jsonb, recruiter_terms jsonb,
  signed_up_at timestamptz NOT NULL DEFAULT now(), first_paid_at timestamptz,
  bought_out_at timestamptz,recruiter_bought_out_at timestamptz, discount_code text REFERENCES partners.discounts,
  campaign_id uuid REFERENCES partners.campaigns, recruited_by uuid REFERENCES partners.partners,
  risk text, source text,
  CHECK(customer_id<>partner_id AND customer_id<>recruiter_id AND recruiter_id<>partner_id)
);
CREATE INDEX direct_referrals ON partners.referrals(partner_id,signed_up_at);
CREATE INDEX indirect_referrals ON partners.referrals(recruiter_id,signed_up_at);
CREATE TABLE partners.payouts (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(), partner_id uuid NOT NULL REFERENCES partners.partners,
  amount bigint NOT NULL CHECK(amount>0), currency text NOT NULL, reference text UNIQUE NOT NULL,
  through date NOT NULL, created_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE partners.ledger (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(), partner_id uuid NOT NULL REFERENCES partners.partners,
  customer_id uuid NOT NULL REFERENCES public.accounts, invoice_id text NOT NULL, event_key text NOT NULL,
  tier int NOT NULL CHECK(tier IN(1,2)),currency text NOT NULL CHECK(currency ~ '^[A-Z]{3}$'),
  revenue bigint NOT NULL,commission bigint NOT NULL,occurred_at timestamptz NOT NULL DEFAULT now(),
  months int NOT NULL DEFAULT 1 CHECK(months>0),payout_id uuid REFERENCES partners.payouts,
  UNIQUE(partner_id,event_key,tier),CHECK(customer_id<>partner_id)
);
CREATE INDEX due_commission ON partners.ledger(partner_id,currency,occurred_at) WHERE payout_id IS NULL;
CREATE INDEX credited_customer ON partners.ledger(customer_id);
CREATE TABLE partners.buyouts (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(), partner_id uuid NOT NULL REFERENCES partners.partners,
  amount bigint NOT NULL CHECK(amount>0), currency text NOT NULL, reference text UNIQUE NOT NULL,
  calculation jsonb NOT NULL,created_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE partners.resources (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),plan_id uuid REFERENCES partners.plans,
  title text NOT NULL, category text NOT NULL, body text NOT NULL, url text,
  created_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE partners.claims (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),partner_id uuid NOT NULL REFERENCES partners.partners,
  name text NOT NULL, details text NOT NULL, introduced_at date NOT NULL, customer_id uuid REFERENCES public.accounts,
  status text NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','approved','rejected')),
  reason text,created_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE partners.notifications (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),partner_id uuid NOT NULL REFERENCES partners.partners,
  kind text NOT NULL,message text NOT NULL, created_at timestamptz NOT NULL DEFAULT now(), digested_at timestamptz
);
CREATE INDEX partner_notifications ON partners.notifications(partner_id,created_at DESC);
CREATE TABLE partners.statements (
  partner_id uuid NOT NULL REFERENCES partners.partners, period date NOT NULL,
  currency text NOT NULL, PRIMARY KEY(partner_id,period,currency)
);
CREATE TABLE partners.history (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),actor_account uuid NOT NULL,actor text NOT NULL,
  action text NOT NULL, data jsonb NOT NULL,created_at timestamptz NOT NULL DEFAULT now()
);

-- These tables span Accounts. The only application entry points are scoped functions.
DO $$
DECLARE r record;
BEGIN
  FOR r IN SELECT tablename FROM pg_tables WHERE schemaname='partners' LOOP
    EXECUTE format('REVOKE ALL ON partners.%I FROM PUBLIC, mados_app',r.tablename);
    EXECUTE format('ALTER TABLE partners.%I ENABLE ROW LEVEL SECURITY',r.tablename);
    EXECUTE format('ALTER TABLE partners.%I FORCE ROW LEVEL SECURITY',r.tablename);
    EXECUTE format('CREATE POLICY migrator_all ON partners.%I TO mados_migrator USING (true) WITH CHECK (true)',r.tablename);
  END LOOP;
END $$;

INSERT INTO tenancy.purge_keeps(relation,rows,why) VALUES
  ('partners.partners',NULL,'Preserve signed terms and payables on former partner Accounts, even after billing ends.');
