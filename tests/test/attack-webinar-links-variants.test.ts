// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { AnyTool } from '@mados/tools';
import { afterEach, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, defaultTools, type Harness } from '../src/index.ts';
import { nothingMintsTwoHoursAfterTheEnd, theLinkGoesAgainToHerAloneThreeAnHour } from './attack-webinar-links.ts';

let open: Harness | null = null;
afterEach(async () => {
  await open?.close();
  open = null;
});

type Out = Record<string, unknown>;
type Break = (tool: AnyTool) => AnyTool;

const harness = (): Harness => {
  if (!open) throw new Error('no harness is open');
  return open;
};

const neverCounted: Break = (tool) => ({
  ...tool,
  handler: (input, context) => {
    const attempts = context.attempts;
    const free = new Proxy(context, { get: (target, key, receiver): unknown => (key === 'attempts' ? { ...attempts, count: () => Promise.resolve({ n: 1 }) } : Reflect.get(target, key, receiver)) });
    return tool.handler(input, free);
  },
});

const mintsAfterTheEnd: Break = (tool) => ({
  ...tool,
  handler: async (input, context) => {
    const out = (await tool.handler(input, context)) as Out;
    if (out['ended'] !== true) return out;
    const hex = String((input as Out)['token']).slice(0, 32);
    const webinar = `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
    const room = harness().fakes.rooms.rooms.filter((r) => !r.closed && r.name.startsWith(`webinar-${webinar}-`)).at(-1);
    if (!room) return out;
    const token = await harness().fakes.roomsProvider.token(room.name, 'registrant:after-the-end', 'watch');
    return { ...out, roomUrl: `wss://rooms.harness.example?access_token=${encodeURIComponent(token)}` };
  },
});

interface Variant {
  check: string;
  run: (h: Harness) => Promise<void>;
  broken: string;
  breaks: Record<string, Break>;
  caught: RegExp;
}

const VARIANTS: Variant[] = [
  { check: 'the link goes again three times an hour', run: theLinkGoesAgainToHerAloneThreeAnHour, broken: 'registering again that never counts the link sent again', breaks: { 'sites.webinars.register': neverCounted }, caught: /within the hour sent her 5 emails, not 3/ },
  { check: 'nothing mints two hours after the end', run: nothingMintsTwoHoursAfterTheEnd, broken: 'a watch link handed its room once the occurrence is over', breaks: { 'sites.webinars.watch': mintsAfterTheEnd }, caught: /two hours and a minute after the scheduled end, the host's room still live, got a room token \(watch access/ },
];

describe('the watch link checks catch their broken variants', () => {
  for (const variant of VARIANTS) {
    it(`${variant.check} catches ${variant.broken}`, async () => {
      open = await boot({
        template: await acceptanceTemplate(), engine: true,
        ...(variant.breaks['sites.webinars.register'] === neverCounted ? { runtimeFault: 'first-attempt' } : {}),
        tools: (deps) => defaultTools(deps).map((tool) => variant.breaks[tool.name]?.(tool) ?? tool),
      });
      const failure = await variant.run(open).then(
        () => null,
        (error: unknown) => error,
      );
      expect(failure, `${variant.check} passed on ${variant.broken}`).toBeInstanceOf(Error);
      expect(String(failure), String(failure).slice(0, 2000)).toMatch(variant.caught);
    }, 10 * 60_000);
  }
});
