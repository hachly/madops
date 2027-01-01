-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

SET LOCAL enable_nestloop = off;
WITH missing AS (
  SELECT s.account_id, s.sub_account_id, s.id, s.address, s.at, coalesce(u.sending_business_id, s.sub_account_id) AS business_id
    FROM email_suppressions s
    LEFT JOIN sending_business_uses u ON u.sub_account_id = s.sub_account_id AND u.account_id = s.account_id
   WHERE s.reason = 'unsubscribe' AND s.cleared_at IS NULL
     AND NOT EXISTS (
       SELECT 1 FROM consent_entries e
        WHERE e.account_id = s.account_id AND e.sending_business_id = coalesce(u.sending_business_id, s.sub_account_id) AND e.destination ->> 'email' = s.address
          AND e.kind = 'withdrawal' AND (e.channel IS NULL OR e.channel = 'email') AND (e.purpose IS NULL OR e.purpose = 'marketing') AND e.at >= s.at)
), made AS (
  INSERT INTO sending_businesses (account_id, id, home_sub_account_id, name)
    SELECT a.account_id, a.id, a.id, a.name FROM sub_accounts a WHERE (a.account_id, a.id) IN (SELECT m.account_id, m.business_id FROM missing m)
    ON CONFLICT DO NOTHING
)
INSERT INTO consent_entries (account_id, id, sending_business_id, recorded_in, kind, destination, destination_hash, rehash, channel, purpose, source, at, time_zone, recorded_by_kind, recorded_by_id)
  SELECT account_id, id, business_id, sub_account_id, 'withdrawal', jsonb_build_object('email', address), 'rehash', true, 'email', 'marketing', 'unsubscribe-link', at, 'UTC', 'system', 'migration'
    FROM missing
  ON CONFLICT (account_id, id) DO NOTHING;
RESET enable_nestloop;

ALTER TABLE email_messages
  DROP CONSTRAINT email_messages_block_reason_check,
  ADD CONSTRAINT email_messages_block_reason_check CHECK (block_reason IN ('consent', 'unsubscribed', 'suppressed', 'wallet-empty', 'client-wallet-empty', 'spending-cap', 'sending-paused', 'invalid-address', 'health-paused', 'warm-up')) NOT VALID;
