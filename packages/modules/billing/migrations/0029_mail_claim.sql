-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE billing.mail_claims (
  account_id uuid NOT NULL,
  mail_id uuid NOT NULL,
  holder uuid,
  until timestamptz,
  due timestamptz,
  PRIMARY KEY (account_id, mail_id),
  FOREIGN KEY (account_id, mail_id) REFERENCES billing.mail (account_id, id) ON DELETE CASCADE
);
CREATE INDEX mail_claims_until ON billing.mail_claims (until) WHERE until IS NOT NULL;
CREATE INDEX mail_claims_due ON billing.mail_claims (due) WHERE due IS NOT NULL;
ALTER TABLE billing.mail_claims ENABLE ROW LEVEL SECURITY;
ALTER TABLE billing.mail_claims FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON billing.mail_claims TO mados_migrator USING (true) WITH CHECK (true);

INSERT INTO billing.mail_claims (account_id, mail_id, due)
SELECT m.account_id, m.id,
       CASE WHEN m.sent_at > now() - interval '7 days'
             AND EXISTS (SELECT 1 FROM billing.mail_sends s WHERE s.account_id = m.account_id AND s.mail_id = m.id)
             AND EXISTS (
               SELECT 1 FROM unnest(m.recipients) r(recipient)
                WHERE NOT EXISTS (
                  SELECT 1 FROM billing.mail_sends s
                   WHERE s.account_id = m.account_id AND s.mail_id = m.id AND s.recipient = r.recipient AND s.state IN ('sent', 'failed', 'unresolved')))
            THEN now() + interval '1 hour' END
  FROM billing.mail m WHERE m.sent_at IS NOT NULL;
CREATE INDEX mail_sent ON billing.mail (sent_at) WHERE sent_at IS NOT NULL;

ALTER TABLE billing.mail_sends DROP CONSTRAINT mail_sends_state_check;
ALTER TABLE billing.mail_sends ADD CONSTRAINT mail_sends_state_check CHECK (state IN ('sending', 'sent', 'waiting', 'failed', 'unresolved'));
