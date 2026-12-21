// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, type Harness } from '../src/index.ts';
import type { HarnessBrowser } from '../src/browser.ts';
import { ADMIN, allDay, ok, rest, userId } from './attack-calendars.ts';
import * as Q from './attack-questions-form.ts';

let h: Harness;
let browser: HarnessBrowser;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  for (const who of ['Sam', 'Kim']) ok(await rest(h, ADMIN).call('calendars.schedules.set', { userId: userId(h, who), hours: allDay('UTC') }), `setting ${who}'s hours`);
  browser = await h.browser({ source: true });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

type Check = (ctx: Q.FormContext) => Promise<void>;

interface Variant {
  broken: string;
  check: Check;
  breaks: Q.Break[];
  caught: RegExp;
}

const VARIANTS: Variant[] = [
  {
    broken: 'a form that ticks no consent by default',
    check: Q.bookingAnswers,
    breaks: [{ name: 'no default consent', find: /field\.consent\?\.checkedByDefault === true/, put: 'false' }],
    caught: /the consent ticked as its Calendar says/,
  },
  {
    broken: "a form that runs a content block's HTML",
    check: Q.bookingMarkup,
    breaks: [
      { name: 'content shows with html too', find: /field\.text\?\.trim\(\) \?/, put: '(field.text ?? field.html)?.trim() ?' },
      { name: 'content runs its html', find: /children: field\.text(?=[\s,}])/, put: 'dangerouslySetInnerHTML: { __html: (field.html ?? "") + (field.text ?? "") }' },
    ],
    caught: /no content block's HTML runs/,
  },
];

describe('the questions form checks catch their broken variants', () => {
  for (const variant of VARIANTS) {
    it(`${variant.check.name} catches ${variant.broken}`, async () => {
      const failure = await variant.check({ h, browser, breaks: variant.breaks }).then(
        () => null,
        (error: unknown) => error,
      );
      expect(failure, `${variant.check.name} passed on ${variant.broken}`).toBeInstanceOf(Error);
      expect(String(failure)).toMatch(variant.caught);
    }, 6 * 60_000);
  }
});
