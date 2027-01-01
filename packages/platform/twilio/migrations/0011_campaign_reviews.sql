-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE twilio.reviews DROP CONSTRAINT reviews_status_check;
ALTER TABLE twilio.reviews ADD CONSTRAINT reviews_status_check CHECK (status IN ('pending', 'approved', 'rejected', 'suspended', 'expired', 'withdrawn'));
ALTER TABLE twilio.reviews ADD COLUMN detail jsonb NOT NULL DEFAULT '{}';
ALTER TABLE twilio.reviews ADD COLUMN decisions integer NOT NULL DEFAULT 0;
CREATE INDEX reviews_watched ON twilio.reviews (checked_at) WHERE kind = 'a2p-campaign' AND status IN ('approved', 'suspended', 'rejected');

CREATE TABLE twilio.registrations (
  number_sid text PRIMARY KEY CHECK (number_sid ~ '^PN[0-9a-f]{32}$'),
  account_sid text NOT NULL CHECK (account_sid ~ '^AC[0-9a-f]{32}$'),
  service text NOT NULL CHECK (service ~ '^MG[0-9a-f]{32}$'),
  leaving text CHECK (leaving ~ '^MG[0-9a-f]{32}$'),
  event_at bigint,
  asked_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX registrations_moving ON twilio.registrations (asked_at) WHERE leaving IS NOT NULL;

ALTER TABLE twilio.registrations ENABLE ROW LEVEL SECURITY;
ALTER TABLE twilio.registrations FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON twilio.registrations TO mados_migrator USING (true) WITH CHECK (true);
REVOKE ALL ON twilio.registrations FROM PUBLIC;
