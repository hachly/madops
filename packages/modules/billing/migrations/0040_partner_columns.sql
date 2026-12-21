-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

-- contract: none. Classify the identifiers and destinations shown to buyers and partners.
INSERT INTO secrets.plain_columns (relation, column_name, why, bearer) VALUES
  ('partners.cloud_requests', 'cloud_url', 'The public address of the Cloud Partner Program. Joining requires separate Owner approval.', false),
  ('partners.partners', 'code', 'Public referral identifier for links and signup.', false),
  ('partners.discounts', 'code', 'A promotion shared with buyers to apply a subscription discount.', false),
  ('partners.referrals', 'discount_code', 'The promotion the buyer used at signup.', false),
  ('partners.resources', 'url', 'Public HTTPS destination supplied for partners to promote.', false);
