-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE email_ab_tests DROP CONSTRAINT email_ab_tests_judge_by_check;
ALTER TABLE email_ab_tests ADD CONSTRAINT email_ab_tests_judge_by_check CHECK (judge_by IN ('opens', 'clicks', 'replies'));

ALTER TABLE ad_conversions ADD COLUMN covered_micros bigint NOT NULL DEFAULT 0;
