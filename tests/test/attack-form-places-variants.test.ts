// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { AnyTool, ToolContext } from '@mados/tools';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { attackCheck } from '../src/acceptance/attacks.ts';
import { boot, defaultTools, type Harness } from '../src/index.ts';
import { acceptanceExpect } from './attack-acceptance.ts';

let broken = false;

function pastInviteOnly(tool: AnyTool): AnyTool {
  if (tool.name !== 'memberships.communities.join') return tool;
  const inner = tool.handler.bind(tool);
  const handler: AnyTool['handler'] = async (input, context: ToolContext) => {
    if (!broken) return inner(input, context);
    try {
      return await inner(input, context);
    } catch (error) {
      if ((error as { body?: { code?: unknown } } | null)?.body?.code === 'forbidden') return { communityId: input['id'], status: 'requested' };
      throw error;
    }
  };
  (tool as { handler: AnyTool['handler'] }).handler = handler;
  return tool;
}

let h: Harness;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true, tools: (deps) => defaultTools(deps).map(pastInviteOnly) });
  h.currentStep = 'attack-form-places-variants';
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

describe('the checks catch their broken variants', () => {
  it('reach catches a join that admits a Member to an invitation-only group', async () => {
    broken = true;
    let failure: unknown = null;
    try {
      await attackCheck('form-places.ts', "another Sub-account's group is not found, and a group a Member cannot join takes no answers", { h, expect: acceptanceExpect });
    } catch (error) {
      failure = error;
    } finally {
      broken = false;
    }
    expect(failure, 'the reach check passed on a join that admits a Member to an invitation-only group').toBeInstanceOf(Error);
    expect(String(failure)).toMatch(/invitation only/);
  }, 8 * 60_000);
});
