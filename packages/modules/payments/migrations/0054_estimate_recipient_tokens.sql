-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.estimates
  ADD COLUMN recipient_tokens jsonb NOT NULL DEFAULT '[]'::jsonb CHECK (jsonb_typeof(recipient_tokens) = 'array');

UPDATE payments.estimates
   SET recipient_tokens = (
         SELECT jsonb_agg(jsonb_build_object('contactId', r -> 'contactId', 'token', r -> 'token') ORDER BY n)
           FROM jsonb_array_elements(recipients) WITH ORDINALITY AS e(r, n)
          WHERE jsonb_typeof(r -> 'token') = 'string')
 WHERE jsonb_typeof(recipients) = 'array'
   AND jsonb_path_exists(recipients, '$[*].token ? (@.type() == "string")');

INSERT INTO secrets.plain_columns (relation, column_name, why, bearer) VALUES
  ('payments.estimates', 'recipient_tokens', 'Public page tokens, one per recipient: each recipient''s estimate link carries theirs, and it is sent to that Contact; whoever holds one answers the estimate as them.', true);

UPDATE activity_log_lines l
   SET before = CASE
         WHEN jsonb_typeof(l.before -> 'recipients') = 'array' AND jsonb_path_exists(l.before, '$.recipients[*].token ? (@.type() == "string")')
           THEN jsonb_set(l.before, '{recipients}', (
             SELECT jsonb_agg(CASE WHEN jsonb_typeof(r -> 'token') = 'string' THEN jsonb_set(r, '{token}', '{"$secret": true}'::jsonb) ELSE r END ORDER BY n)
               FROM jsonb_array_elements(l.before -> 'recipients') WITH ORDINALITY AS e(r, n)))
         ELSE l.before END,
       after = CASE
         WHEN jsonb_typeof(l.after -> 'recipients') = 'array' AND jsonb_path_exists(l.after, '$.recipients[*].token ? (@.type() == "string")')
           THEN jsonb_set(l.after, '{recipients}', (
             SELECT jsonb_agg(CASE WHEN jsonb_typeof(r -> 'token') = 'string' THEN jsonb_set(r, '{token}', '{"$secret": true}'::jsonb) ELSE r END ORDER BY n)
               FROM jsonb_array_elements(l.after -> 'recipients') WITH ORDINALITY AS e(r, n)))
         ELSE l.after END
 WHERE l.record_kind = 'estimate'
   AND (jsonb_path_exists(l.before, '$.recipients[*].token ? (@.type() == "string")')
     OR jsonb_path_exists(l.after, '$.recipients[*].token ? (@.type() == "string")'));
