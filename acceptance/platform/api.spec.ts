// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import type { Outcome } from '../../tests/src/drivers.ts';
import * as C from '../contracts/contacts.ts';
import { ADMIN, NO_OLD_VERSION, OWNER, P, account, as, scopedKey, type KeyMade } from '../_support/platform.ts';
import { R, ada, call, done, entries, refused, waitJob } from '../_support/steps.ts';

async function withKey(h: Harness, expect: Expect, fn: (key: KeyMade) => Promise<void>, rights = { contacts: ['view', 'create', 'edit', 'delete'] as ('view' | 'create' | 'edit' | 'delete')[] }, subAccount = 'Acme') {
  const key = await scopedKey(h, expect, rights, { subAccount });
  try {
    await fn(key);
  } finally {
    await done(expect, as(h, subAccount === 'Acme' ? ADMIN : `${subAccount} Admin`, subAccount), P.KeyRevoke, { id: key.key.id }, 'revoking the key');
  }
}

const email = (tag: string) => `${tag}-${Date.now()}@example.com`;

const QUOTA_CALLS = 1_200;

async function everyId(h: Harness, expect: Expect): Promise<string[]> {
  const ids: string[] = [];
  let cursor: string | undefined;
  do {
    const page = await done(expect, as(h, ADMIN), C.ContactList, { limit: 500, ...(cursor ? { cursor } : {}) }, "listing Acme's Contacts");
    ids.push(...page.contacts.map((c) => c.id));
    cursor = page.cursor ?? undefined;
  } while (cursor);
  return ids;
}

export const uses: BindingFile['uses'] = {
  'platform.api.rest.ac1': ['keys.create', 'keys.revoke'],
  'platform.api.rest.ac2': ['keys.create', 'keys.revoke'],
  'platform.api.rest.ac3': ['keys.create', 'keys.revoke'],
  'platform.api.rest.ac4': ['keys.create', 'keys.revoke'],
  'platform.api.rest.ac5': ['keys.create', 'keys.revoke', 'contacts.get'],
  'platform.api.rest.ac6': ['keys.create', 'keys.revoke'],
  'platform.api.rest.ac8': ['keys.create', 'keys.revoke'],
  'platform.api.rest.ac9': ['keys.create', 'keys.revoke', 'contacts.delete', 'records.bulk.start', 'records.bulk.get'],
};

export const pending: BindingFile['pending'] = {
  'platform.api.rest.ac7': NO_OLD_VERSION,
};

export default {
  'platform.api.rest.ac1': async ({ h, expect }) => {
    await withKey(h, expect, async (key) => {
      const viaApi = await done(expect, key.driver, C.ContactCreate, { firstName: 'Ada', email: email('ada-api') }, 'the App adding Ada through REST');
      expect.ok(viaApi.id, 'the reply has the new id');
      const viaApp = await done(expect, as(h, ADMIN), C.ContactCreate, { firstName: 'Ada', email: email('ada-app') }, 'the same add in the app');
      const [api] = await entries(h, viaApi.id);
      const [app] = await entries(h, viaApp.id);
      expect.equal({ action: api?.action, lines: api?.lines.length }, { action: app?.action, lines: app?.lines.length }, 'the Activity log entry matches one made in the app');
    });
  },

  'platform.api.rest.ac2': async ({ h, expect }) => {
    await withKey(h, expect, async (key) => {
      const outcome = await call(key.driver, C.ContactCreate, { firstName: 'Ada', email: 'not an email' });
      refused(expect, outcome, 'invalid_input', 'an email that is not valid', 'email');
      expect.ok(!outcome.ok && typeof outcome.error.message === 'string' && Array.isArray(outcome.error.fields), 'the error has the shared shape');
    });
  },

  'platform.api.rest.ac3': async ({ h, expect }) => {
    await withKey(h, expect, async (key) => {
      const address = email('lost');
      const operationId = `api-${Date.now()}`;
      await key.driver.call(C.ContactCreate.name, { firstName: 'Lost', email: address }, { operationId, loseFirstReply: true });
      const repeat = expect.done<{ id: string }>(await key.driver.call(C.ContactCreate.name, { firstName: 'Lost', email: address }, { operationId }), 'the repeat');
      const found = await done(expect, as(h, ADMIN), C.ContactList, { filter: { field: 'email', op: 'is', value: address } }, 'finding it');
      expect.equal(found.count, 1, 'one Contact exists');
      expect.equal(found.contacts[0]?.id, repeat.id, 'the repeat returns the saved result');
    });
  },

  'platform.api.rest.ac4': async ({ h, expect }) => {
    await withKey(h, expect, async (key) => {
      const operationId = `api-${Date.now()}`;
      expect.done(await key.driver.call(C.ContactCreate.name, { firstName: 'Once', email: email('once') }, { operationId }), 'the first add');
      const other = email('other');
      expect.refused(await key.driver.call(C.ContactCreate.name, { firstName: 'Once', email: other }, { operationId }), 'operation_conflict', 'reusing the id with a different email');
      const found = await done(expect, as(h, ADMIN), C.ContactList, { filter: { field: 'email', op: 'is', value: other } }, 'looking for the other email');
      expect.equal(found.count, 0, 'nothing changes');
    });
  },

  'platform.api.rest.ac5': async ({ h, expect }) => {
    const a = await ada(h, expect);
    await withKey(h, expect, async (key) => {
      expect.refused(await call(key.driver, C.ContactGet, { id: a.id }), 'not_found', "a Birch key reading Acme's Ada");
    }, { contacts: ['view'] }, 'Birch');
  },

  'platform.api.rest.ac6': async ({ h, expect }) => {
    await withKey(h, expect, async (key) => {
      let made = 0;
      let refusal: Extract<Outcome, { ok: false }> | null = null;
      while (refusal === null && made < QUOTA_CALLS) {
        const batch = await Promise.all(Array.from({ length: 20 }, () => call(key.driver, C.ContactList, { limit: 1 })));
        made += batch.length;
        for (const outcome of batch) {
          if (outcome.ok) continue;
          expect.equal(outcome.error.code, 'quota_exceeded', `a call refused before the quota: ${JSON.stringify(outcome.error)}`);
          refusal ??= outcome;
        }
      }
      if (refusal === null) throw new Error(`the key's quota for this minute is used: expected quota_exceeded within ${QUOTA_CALLS} calls, but all ${made} were answered (no quota per key, principal or Sub-account)`);
      expect.equal(refusal.status, 429, 'the reply is 429');
      expect.ok(/quota/i.test(refusal.error.message), `the reply says the quota is used: ${refusal.error.message}`);
      const retry = refusal.error.retryAfterSeconds;
      expect.ok(retry !== undefined && retry > 0 && retry <= 60, `and when to retry within the minute, got ${String(retry)}`);
      expect.ok(!('data' in refusal), 'nothing is returned');
    }, { contacts: ['view'] });
  },

  'platform.api.rest.ac8': async ({ h, expect }) => {
    const start = await everyId(h, expect);
    await withKey(h, expect, async (key) => {
      const seen: string[] = [];
      let cursor: string | undefined;
      let page = 0;
      do {
        const got = await done(expect, key.driver, C.ContactList, { limit: 50, ...(cursor ? { cursor } : {}) }, `page ${page + 1}`);
        seen.push(...got.contacts.map((c) => c.id));
        if (page++ === 0) for (let i = 0; i < 3; i++) await done(expect, as(h, ADMIN), C.ContactCreate, { firstName: `Midway ${i}`, email: email(`mid${i}`) }, 'adding a Contact meanwhile');
        cursor = got.cursor ?? undefined;
      } while (cursor);
      for (const id of start) expect.equal(seen.filter((s) => s === id).length, 1, `Contact ${id} appears exactly once`);
    });
  },

  'platform.api.rest.ac9': async ({ h, expect }) => {
    const ids: string[] = [];
    for (let i = 0; i < 3; i++) ids.push((await done(expect, as(h, ADMIN), C.ContactCreate, { firstName: `Three ${i}`, email: email(`three${i}`) }, `Contact ${i + 1}`)).id);
    await done(expect, as(h, ADMIN), C.ContactDelete, { id: ids[2]! }, 'one is deleted a moment ago');
    await withKey(h, expect, async (key) => {
      const job = await done(expect, key.driver, R.BulkStart, { selection: { ids }, action: { type: 'tags.add', tags: ['three'] } }, 'tagging the three in one call');
      const finished = await waitJob(expect, key.driver, job.id);
      const outcome = (id: string) => finished.results?.find((r) => r.recordId === id)?.outcome;
      expect.equal([outcome(ids[0]!), outcome(ids[1]!)], ['done', 'done'], 'two are tagged');
      const third = finished.results?.find((r) => r.recordId === ids[2]);
      expect.ok(third && third.outcome !== 'done' && /not found/i.test(third.reason ?? ''), `one is not found: ${JSON.stringify(third)}`);
    });
  },

  'platform.api.rest.ac10': async ({ h, expect }) => {
    const docs = await done(expect, account(h, OWNER), P.ApiDocsGet, {}, "opening the API docs on Harbor's host");
    expect.equal(docs.brandName, 'Harbor Digital', "the docs use Harbor's Brand");
    expect.equal(docs.host, h.world.brand('Harbor Digital').host, "on Harbor's app host");
    expect.ok(!/mados|madops/i.test(JSON.stringify(docs)), 'and never ours');
  },
} satisfies Bindings;
