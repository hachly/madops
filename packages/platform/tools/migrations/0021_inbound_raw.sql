-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

DELETE FROM tenancy.move_rules WHERE relation IN ('public.tool_inbound_requests', 'public.tool_inbound_events');
DROP TABLE IF EXISTS tool_inbound_events;
DROP TABLE IF EXISTS tool_inbound_requests;

CREATE TABLE inbound_requests (
  id uuid PRIMARY KEY,
  received_at timestamptz NOT NULL DEFAULT now(),
  method text NOT NULL,
  host text NOT NULL,
  path text NOT NULL,
  headers jsonb NOT NULL,
  body bytea CHECK (octet_length(body) <= 1048576),
  status text NOT NULL DEFAULT 'received' CHECK (status IN ('received', 'processed', 'rejected', 'failed')),
  response_status integer,
  error text
);
CREATE INDEX inbound_requests_received ON inbound_requests (received_at);
CREATE INDEX inbound_requests_rejected ON inbound_requests (received_at) WHERE status = 'rejected';

ALTER TABLE inbound_requests ENABLE ROW LEVEL SECURITY;
ALTER TABLE inbound_requests FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON inbound_requests TO mados_migrator USING (true) WITH CHECK (true);
REVOKE ALL ON inbound_requests FROM PUBLIC;
