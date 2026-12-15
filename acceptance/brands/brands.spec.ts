// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { BindingFile, Bindings } from '../../tests/src/acceptance/types.ts';
import { B, BAY_COLOURS, LOGO, bay, brandNamed, brands, owner, withBirchInBay, withoutBay } from '../_support/brands.ts';
import { ACME_ADMIN, HARBOR_DIGITAL, KESTREL_OWNER, OWNER, accountScope, withoutRight } from '../_support/money.ts';
import { R, call, done, entries, forbidden, lastEntry, loggedBy, mentions, refused, userId } from '../_support/steps.ts';
import { accentAfterReload, expectNotFoundShows, expectSignInShows } from './web.ts';

export const uses: BindingFile['uses'] = {
  'brands.create.ac5': ['clients.update'],
  'brands.create.ac7': ['brands.menu.get'],
  'brands.create.ac8': ['activity-log.undo'],
  'brands.create.ac1': ['clients.update'],
  'brands.create.ac2': ['clients.update'],
  'brands.create.ac6': ['clients.update'],
};

export default {
  'brands.create.ac1': async ({ h, expect }) => {
    await withoutBay(h, expect);
    const made = await done(expect, owner(h), B.BrandCreate, { name: 'Bay', logo: LOGO, favicon: LOGO, colours: BAY_COLOURS }, 'creating Bay');
    try {
      expect.equal((await brands(h, expect)).map((b) => b.name).sort(), ['Bay', HARBOR_DIGITAL], 'Bay is listed beside Harbor Digital');
      expect.equal(made.colours.primary.toLowerCase(), BAY_COLOURS.primary, 'with its colours');
      expect.ok(made.logoUrl !== null && made.faviconUrl !== null, 'with its logo and favicon');
      for (const shown of [made.appHost, made.logoUrl ?? '', made.faviconUrl ?? '']) {
        expect.ok(!/mados|madops/i.test(shown), `nothing of ours shows on its app host: ${shown}`);
      }
      await loggedBy(h, expect, made.id, OWNER, 'creating Bay');
      const look = { name: 'Bay', logoUrl: made.logoUrl, faviconUrl: made.faviconUrl, primary: BAY_COLOURS.primary };
      await expectSignInShows(h, expect, made.appHost, look, "Bay's app host");
      await expectNotFoundShows(h, expect, made.appHost, look, "Bay's app host");
    } finally {
      await withoutBay(h, expect);
    }
  },
  'brands.create.ac2': async ({ h, expect }) => {
    await withoutBay(h, expect);
    await withoutRight(h, 'brands', 'manage-settings', async () => {
      for (const d of h.as('Sam', { subAccount: null }).drivers) forbidden(expect, await call(d, B.BrandCreate, { name: 'Bay' }), `creating a Brand over ${d.surface}`);
    });
    expect.equal(await brandNamed(h, expect, 'Bay'), null, 'nothing is created');
  },
  'brands.create.ac3': async ({ h, expect }) => {
    const before = (await brands(h, expect)).find((b) => b.name === HARBOR_DIGITAL);
    for (const d of h.as(ACME_ADMIN, { subAccount: 'Acme' }).drivers) {
      forbidden(expect, await call(d, B.BrandUpdate, { id: h.world.brand(HARBOR_DIGITAL).id, logo: LOGO }), `the Admin of Acme changes the logo over ${d.surface}`);
    }
    const after = (await brands(h, expect)).find((b) => b.name === HARBOR_DIGITAL);
    expect.equal(after?.logoUrl === null, before?.logoUrl === null, 'the logo is unchanged');
  },
  'brands.create.ac4': async ({ h, expect }) => {
    const count = (await brands(h, expect)).length;
    const taken = refused(expect, await call(owner(h), B.BrandCreate, { name: HARBOR_DIGITAL }), 'invalid_input', 'another Brand named Harbor Digital', 'name');
    mentions(expect, taken, [HARBOR_DIGITAL], 'the error names the taken name');
    refused(expect, await call(owner(h), B.BrandCreate, { name: '' }), 'invalid_input', 'a Brand with no name', 'name');
    expect.equal((await brands(h, expect)).length, count, 'nothing is created');
  },
  'brands.create.ac5': async ({ h, expect }) => {
    await withBirchInBay(h, expect, async (b) => {
      const message = refused(expect, await call(owner(h), B.BrandDelete, { id: b.id }), 'invalid_input', 'deleting Bay', 'id');
      mentions(expect, message, ['Birch'], 'the error names Birch as a Sub-account to move first');
      const still = await brandNamed(h, expect, 'Bay');
      expect.ok(still?.subAccountIds.includes(h.world.subAccount('Birch').id), 'Bay still holds Birch');
    });
  },
  'brands.create.ac6': async ({ h, expect }) => {
    await withoutBay(h, expect);
    const assistant = h.assistant(OWNER, { subAccount: null });
    const made = await done(expect, assistant.driver('mcp'), B.BrandCreate, { name: 'Bay' }, 'the assistant creates Bay');
    try {
      expect.ok((await brandNamed(h, expect, 'Bay'))?.id === made.id, 'Bay exists');
      const last = await lastEntry(h, made.id);
      expect.equal(
        { kind: last.principalKind, id: last.principalId, onBehalfOf: last.onBehalfOf },
        { kind: 'connected-assistant', id: assistant.grant.id, onBehalfOf: userId(h, OWNER) },
        'the Activity log names the assistant and the Owner',
      );
    } finally {
      await withoutBay(h, expect);
    }
  },
  'brands.create.ac7': async ({ h, expect }) => {
    const b = await bay(h, expect);
    const kestrel = accountScope(h, KESTREL_OWNER);
    expect.refused(await call(kestrel, B.MenuGet, { brandId: b.id }), 'not_found', 'the Owner of Kestrel fetches Bay by id');
    expect.refused(await call(kestrel, B.BrandUpdate, { id: b.id, name: 'Mine' }), 'not_found', 'and changing it answers not found too');
    expect.ok(!(await brands(h, expect, kestrel)).some((x) => x.id === b.id), "Bay is not in Kestrel's Brands");
    expect.equal((await brandNamed(h, expect, 'Bay'))?.name, 'Bay', 'Bay is unchanged');
  },
  'brands.create.ac8': async ({ h, expect }) => {
    const b = await bay(h, expect);
    const old = b.colours.primary.toLowerCase();
    const changed = await done(expect, owner(h), B.BrandUpdate, { id: b.id, colours: { ...b.colours, primary: '#aa0000' } }, "changing Bay's main colour");
    expect.equal(changed.colours.primary.toLowerCase(), '#aa0000', 'the colour changed');
    const page = await expectSignInShows(h, expect, b.appHost, { name: 'Bay', logoUrl: b.logoUrl, faviconUrl: b.faviconUrl, primary: '#aa0000' }, "Bay's sign-in page after the change");
    const entry = await lastEntry(h, b.id);
    const undone = await done(expect, owner(h), R.ActivityUndo, { entryId: entry.id }, 'undoing the change');
    expect.equal(undone.undoOf, entry.id, 'the undo names the change');
    expect.equal((await brandNamed(h, expect, 'Bay'))?.colours.primary.toLowerCase(), old, "Bay's old colour is back");
    expect.equal(await accentAfterReload(page, 'Bay'), old, "Bay's sign-in page shows the old colour from its next load");
    const all = await entries(h, b.id);
    expect.ok(all.some((e) => e.id === entry.id) && all.at(-1)?.undoOf === entry.id, 'the undo is logged as its own entry');
  },
} satisfies Bindings;
