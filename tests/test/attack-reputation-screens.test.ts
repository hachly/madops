// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { attackCheck } from '../src/acceptance/attacks.ts';
import { boot, type Harness } from '../src/index.ts';
import { acceptanceExpect } from './attack-acceptance.ts';

let h: Harness;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

describe('Reputation screens as a person sees them', () => {
  it('with no review site the tools say none can be connected over REST and the CLI, and a custom link set through them shows on the Custom link card, whose button opens Review link', async () => {
    const out = await attackCheck<{
      tools: Record<string, { sites: string; link: string; connect: string }>;
      custom: string;
      readBack: string | null;
      card: { shown: boolean; words: string };
      landed: string;
    }>('reputation-screens.ts', 'with no review site the tools say none can be connected and a custom link still shows', { h, expect: acceptanceExpect });
    for (const surface of ['rest', 'cli']) {
      const said = out.tools[surface];
      expect(said?.sites, `${surface}: review-sources.sites`).toBe('[]');
      for (const answer of [said?.link, said?.connect]) {
        expect(answer, `${surface}: review-sources.connect says no review site can be connected`).toMatch(/^invalid_input: /);
        expect(answer).toMatch(/no provider for it is set up/);
        expect(answer).toMatch(/Sites: none\./);
      }
    }
    expect(out.readBack, 'the custom link is kept').toBe(out.custom);
    expect(out.card.shown, `the Custom link card shows; the page says: ${out.card.words}`).toBe(true);
    expect(out.card.words, 'the card names the custom link').toContain(out.custom);
    expect(out.landed, "the card's button opens Review link").toBe('review-link');
  }, 300_000);

});
