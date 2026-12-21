// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { ToolError, type AnyTool } from '@mados/tools';
import { afterEach, describe, expect, it } from 'vitest';
import type { Harness, ToolDeps } from '../src/index.ts';
import { bootReporting, copiesStayInReach, figuresStayInReach } from './attack-reporting.ts';

let open: Harness | null = null;
afterEach(async () => {
  await open?.close();
  open = null;
});

type Break = (tool: AnyTool, deps: ToolDeps) => AnyTool;

async function bootBroken(breaks: Record<string, Break>): Promise<Harness> {
  const { h } = await bootReporting({ breaks });
  open = h;
  return h;
}

const isNotFound = (error: unknown) => error instanceof ToolError && error.body.code === 'not_found';

const countsAnySubAccount: Break = (tool, deps) => ({
  ...tool,
  handler: async (input, context) => {
    try {
      return await tool.handler(input, context);
    } catch (error) {
      const given = input as { metric: string; clientIds?: string[]; period: unknown };
      if (!isNotFound(error) || !given.clientIds?.length) throw error;
      const { rows } = await deps.pools.migrator.query<{ n: string }>('SELECT count(*) AS n FROM contacts WHERE sub_account_id = ANY ($1::uuid[])', [given.clientIds]);
      const total = { value: Number(rows[0]?.n ?? 0), currency: null, byCurrency: [] };
      const span = { from: '2000-01-01T00:00:00.000Z', to: '2100-01-01T00:00:00.000Z' };
      return { metric: given.metric, period: span, timeZone: 'UTC', unit: 'count', exact: true, total, previous: null, rows: [], series: [], gaps: [] };
    }
  },
});

const copiesAnywhere: Break = (tool, deps) => ({
  ...tool,
  handler: async (input, context) => {
    try {
      return await tool.handler(input, context);
    } catch (error) {
      if (!isNotFound(error)) throw error;
      const given = input as { id: string; toClientIds: string[] };
      const copies = [];
      for (const clientId of given.toClientIds) {
        const id = randomUUID();
        await deps.pools.migrator.query(
          `INSERT INTO report_dashboards (sub_account_id, account_id, id, name, widgets, theme, embeds)
           SELECT s.id, s.account_id, $3, d.name, d.widgets, d.theme, d.embeds FROM report_dashboards d, sub_accounts s WHERE d.id = $1 AND s.id = $2`,
          [given.id, clientId, id],
        );
        context.activity.change({ recordKind: 'dashboard', recordId: id, before: null, after: { copiedFrom: given.id }, versionBefore: null, versionAfter: 1 });
        copies.push({ clientId, dashboardId: id, missingMetrics: [] });
      }
      return { copies };
    }
  },
});




describe('The Reporting and Integrations attack checks catch broken variants', () => {
  it('reach: a figure naming Acme is counted for Lee', async () => {
    const h = await bootBroken({ 'metrics.query': countsAnySubAccount });
    await expect(figuresStayInReach(h)).rejects.toThrow(/Lee at Account level naming Acme read a figure/);
  });

  it("copies: a dashboard is copied into another Account's Sub-account", async () => {
    const h = await bootBroken({ 'dashboards.copy': copiesAnywhere });
    await expect(copiesStayInReach(h)).rejects.toThrow(/a copy into Juniper, another Account's Sub-account: ok/);
  });
});
