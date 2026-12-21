// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { DEFAULT_FILE_ORIGIN } from '@mados/records';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Harness } from '../src/index.ts';
import {
  NO_SETTINGS,
  OWNER,
  activeFilesDownload,
  hiddenFieldStaysUnknown,
  asRole,
  b64,
  bootRecords,
  code,
  drain,
  dueNow,
  entryOf,
  field,
  job,
  ok,
  record,
  records,
  rest,
  serverAhead,
  tagNamesOf,
} from './attack-records.ts';

let h: Harness;
beforeAll(async () => {
  h = await bootRecords();
});
afterAll(async () => {
  await h.close();
});

const ASSIGNED = { rights: { contacts: ['view', 'create', 'edit'], notes: ['view', 'create', 'edit'] }, onlyAssigned: true } as const;

async function upload(recordId: string, input: Record<string, unknown>): Promise<{ id: string }> {
  return ok(await rest(h).call('records.files.upload', { recordId, contentBase64: b64('hello'), ...input }), 'uploading');
}

async function link(fileId: string, who = OWNER): Promise<{ url: string; expiresAt: string }> {
  return ok(await rest(h, who).call('records.files.link', { fileId }), 'linking');
}

describe('Records of another Sub-account or Account', () => {
  it('are missing to every Record tool, on every surface, and nothing is written', async () => {
    const acme = await record(h);
    const file = await upload(acme, { name: 'a.pdf', contentType: 'application/pdf' });
    const note = ok<{ id: string; version: number }>(await rest(h).call('records.notes.create', { recordIds: [acme], body: 'Acme only' }), 'a note');
    const calls: [string, Record<string, unknown>][] = [
      ['records.tags.add', { recordId: acme, tags: ['x'] }],
      ['records.tags.remove', { recordId: acme, tags: ['x'] }],
      ['records.owner.set', { recordId: acme, ownerId: null }],
      ['records.followers.add', { recordId: acme, userIds: [h.world.user('Birch Admin').id] }],
      ['records.files.list', { recordId: acme }],
      ['records.files.link', { fileId: file.id }],
      ['records.files.delete', { fileId: file.id }],
      ['records.files.upload', { recordId: acme, name: 'b.txt', contentType: 'text/plain', contentBase64: b64('x') }],
      ['records.files.folders.create', { recordId: acme, name: 'F' }],
      ['records.notes.create', { recordIds: [acme], body: 'x' }],
      ['records.notes.update', { id: note.id, body: 'y', version: note.version }],
      ['records.timeline.list', { recordId: acme }],
      ['records.links.list', { recordId: acme }],
      ['activity-log.list', { recordId: acme }],
    ];
    const before = await h.pools.admin.query<{ n: string }>('SELECT count(*) AS n FROM activity_log');
    for (const who of [h.as('Birch Admin', { subAccount: 'Birch' }), h.as('Owner of Juniper', { subAccount: 'Juniper' }), h.assistant('Birch Admin', { subAccount: 'Birch' })]) {
      for (const d of who.drivers) {
        for (const [tool, input] of calls) {
          const outcome = await d.call(tool, input);
          if (tool === 'activity-log.list') {
            const lines = outcome.ok ? (outcome.data as { entries: { lines: { recordId: string }[] }[] }).entries.flatMap((e) => e.lines) : [];
            expect(lines.some((l) => l.recordId === acme), `${who.label} over ${d.surface}: ${tool} shows Acme's Record`).toBe(false);
            continue;
          }
          expect(code(outcome), `${who.label} over ${d.surface}: ${tool}`).toBe('not_found');
        }
      }
    }
    const after = await h.pools.admin.query<{ n: string }>('SELECT count(*) AS n FROM activity_log');
    expect(after.rows[0]?.n).toBe(before.rows[0]?.n);
  });

  it("cannot be named from inside a Sub-account the caller reaches: Birch's Records from Acme", async () => {
    const acme = await record(h);
    const birch = await record(h, 'Birch');
    const owner = rest(h);
    expect(code(await owner.call('records.tags.add', { recordId: birch, tags: ['x'] }))).toBe('not_found');
    expect(code(await owner.call('records.notes.create', { recordIds: [acme, birch], body: 'both' }))).toBe('not_found');
    const label = ok<{ id: string }>(await owner.call('records.link-labels.create', { name: 'Cross', fromKind: 'contact', toKind: 'contact' }), 'a label');
    expect(code(await owner.call('records.links.add', { fromId: acme, toId: birch, labelId: label.id }))).toBe('not_found');
    const bulk = await owner.call('records.bulk.start', { kind: 'contact', selection: { ids: [birch] }, action: { type: 'tags.add', tags: ['crossed'] } });
    expect(code(bulk)).toBe('invalid_input');
    const birchFile = ok<{ id: string }>(
      await rest(h, OWNER, 'Birch').call('records.files.upload', { recordId: birch, name: 'b.pdf', contentType: 'application/pdf', contentBase64: b64('b') }),
      'a Birch file',
    );
    expect(code(await owner.call('records.files.link', { fileId: birchFile.id }))).toBe('not_found');
    await rest(h, OWNER, 'Birch').call('records.tags.add', { recordId: birch, tags: ['birch-only'] });
    expect(code(await owner.call('activity-log.undo', { entryId: await entryOf(h, 'records.tags.add', birch, 'Birch') }))).toBe('not_found');
    await drain(h);
    expect(await tagNamesOf(h, birch)).toEqual(['birch-only']);
  });

  it("a bulk job runs in its own tenant: an Acme job never touches Birch's Records", async () => {
    const birch = await records(h, 2, 'Birch');
    const acme = await records(h, 2);
    const started = ok<{ id: string }>(
      await rest(h).call('records.bulk.start', { kind: 'contact', selection: { filter: { field: 'createdAt', op: 'not_empty' } }, action: { type: 'tags.add', tags: ['acme-wide'] } }),
      'tagging all of Acme',
    );
    await drain(h);
    expect((await job(rest(h), started.id)).status).toBe('finished');
    for (const id of acme) expect(await tagNamesOf(h, id)).toContain('acme-wide');
    for (const id of birch) expect(await tagNamesOf(h, id)).not.toContain('acme-wide');
  });
});

describe('hidden fields and "assigned to me only"', () => {
  it('a filter, a smart list column or a bulk update naming a hidden field is refused as unknown', async () => {
    await hiddenFieldStaysUnknown(h);
  });

  it('a bulk preview and a bulk job by an "assigned to me only" User count and touch only their own Records', async () => {
    const mine = await record(h);
    ok(await rest(h).call('records.owner.set', { recordId: mine, ownerId: h.world.user('Kim').id }), 'giving Kim one');
    await records(h, 3);
    await asRole(h, 'Kim', ASSIGNED, async () => {
      const kim = rest(h, 'Kim');
      const all = { field: 'createdAt', op: 'not_empty' };
      const preview = ok<{ count: number }>(await kim.call('records.bulk.preview', { kind: 'contact', selection: { filter: all }, action: { type: 'tags.add', tags: ['k'] } }), 'previewing');
      expect(preview.count).toBe(1);
      const started = ok<{ id: string; total: number }>(await kim.call('records.bulk.start', { kind: 'contact', selection: { filter: all }, action: { type: 'tags.add', tags: ['kims'] } }), 'tagging');
      expect(started.total).toBe(1);
      await drain(h);
    });
    expect(await tagNamesOf(h, mine)).toContain('kims');
  });

  it('regression: activity-log.list shows an "assigned to me only" User the changes to Records they may not see', async () => {
    const hidden = await record(h);
    ok(await rest(h).call('records.tags.add', { recordId: hidden, tags: ['layoffs-2027'] }), 'tagging');
    ok(await rest(h).call('records.notes.create', { recordIds: [hidden], body: 'Confidential: offer withdrawn' }), 'a note');
    await asRole(h, 'Kim', ASSIGNED, async () => {
      for (const d of [rest(h, 'Kim'), h.assistant('Kim', { subAccount: 'Acme' }).driver('mcp')]) {
        const list = await d.call('activity-log.list', { recordId: hidden, limit: 200 });
        expect(code(list), `over ${d.surface}: the history of a Record Kim may not see`).toBe('not_found');
        expect(JSON.stringify(list).includes('offer withdrawn'), `over ${d.surface}: the note's text`).toBe(false);
      }
    });
  });

  it('regression: activity-log.list shows the value of a field shown only depending on a hidden field', async () => {
    const salary = await field(h, { name: 'Salary', type: 'number' });
    const band = await field(h, { name: 'Salary band', type: 'text', condition: { fieldId: salary.id, op: 'not_empty' } });
    const r = await record(h);
    for (const [key, value] of [
      ['salary', 250_000],
      ['salary-band', 'executive'],
    ] as const) {
      ok(await rest(h).call('records.bulk.start', { kind: 'contact', selection: { ids: [r] }, action: { type: 'update', field: key, value } }), `setting ${key}`);
      await drain(h);
    }
    await asRole(h, 'Kim', { hiddenFields: ['salary'] }, async () => {
      const list = ok<{ entries: { lines: { after: unknown }[] }[] }>(await rest(h, 'Kim').call('activity-log.list', { recordId: r }), 'reading the log');
      const values = JSON.stringify(list.entries.flatMap((e) => e.lines.map((l) => l.after)));
      expect(values.includes('250000'), 'the hidden salary').toBe(false);
      expect(values.includes(band.id) || values.includes('executive'), 'the band, which shows only depending on the salary').toBe(false);
    });
  });

  it('regression: records.files.list and records.files.link give a User the file in a file field their Role hides', async () => {
    const passport = await field(h, { name: 'Passport scan', type: 'file' });
    const r = await record(h);
    const file = await upload(r, { name: 'passport.pdf', contentType: 'application/pdf', fieldId: passport.id });
    await asRole(h, 'Kim', { hiddenFields: [passport.key] }, async () => {
      const listed = ok<{ files: { id: string }[] }>(await rest(h, 'Kim').call('records.files.list', { recordId: r }), 'listing files');
      expect(listed.files.map((f) => f.id)).not.toContain(file.id);
      expect(code(await rest(h, 'Kim').call('records.files.link', { fileId: file.id }))).toBe('not_found');
    });
  });

  it('regression: tags.list counts Records an "assigned to me only" User may not see', async () => {
    const tag = `probe-${Date.now()}`;
    for (const r of await records(h, 3)) ok(await rest(h).call('records.tags.add', { recordId: r, tags: [tag] }), 'tagging');
    await asRole(h, 'Kim', ASSIGNED, async () => {
      const list = ok<{ tags: { name: string; usage: Record<string, number> }[] }>(await rest(h, 'Kim').call('tags.list', {}), 'the library');
      expect(list.tags.find((t) => t.name === tag)?.usage['contact'] ?? 0).toBe(0);
    });
  });
});

describe('signed file links', () => {
  it('are short-lived, on the file host, refused when expired, altered, or for a deleted file', async () => {
    const r = await record(h);
    const file = await upload(r, { name: 'brief.pdf', contentType: 'application/pdf' });
    const { url, expiresAt } = await link(file.id);
    expect(new URL(url).origin).toBe(DEFAULT_FILE_ORIGIN);
    expect(h.world.brands.some((b) => b.host === new URL(url).host)).toBe(false);
    expect(Date.parse(expiresAt) - Date.now()).toBeLessThanOrEqual(15 * 60_000);
    expect((await h.fetch(url, { method: 'GET', headers: {} })).status).toBe(200);
    expect((await serverAhead(h, 11 * 60_000).fetch(new Request(url))).status, 'after it expired').toBe(404);
    const [body = '', signature = ''] = new URL(url).pathname.slice('/files/'.length).split('.');
    const claims = JSON.parse(Buffer.from(body, 'base64url').toString()) as { s: string; e: number };
    for (const forged of [
      { ...claims, s: h.world.subAccount('Birch').id },
      { ...claims, e: claims.e + 86_400 },
    ]) {
      const token = `${Buffer.from(JSON.stringify(forged)).toString('base64url')}.${signature}`;
      expect((await h.fetch(`${DEFAULT_FILE_ORIGIN}/files/${token}`, { method: 'GET', headers: {} })).status, 'with altered claims').toBe(404);
    }
    ok(await rest(h).call('records.files.delete', { fileId: file.id }), 'deleting the file');
    expect((await h.fetch(url, { method: 'GET', headers: {} })).status, 'after the file was deleted').toBe(404);
  });

  it('stop working when the Record goes to the trash', async () => {
    const r = await record(h);
    const { url } = await link((await upload(r, { name: 'a.pdf', contentType: 'application/pdf' })).id);
    ok(await rest(h).call('records.bulk.start', { kind: 'contact', selection: { ids: [r] }, action: { type: 'delete' } }), 'trashing the Record');
    await drain(h);
    expect((await h.fetch(url, { method: 'GET', headers: {} })).status).toBe(404);
  });

  it("regression: the file server answers a file link replayed on a Brand's app host, which shares the app's cookies", async () => {
    const r = await record(h);
    const { url } = await link((await upload(r, { name: 'a.pdf', contentType: 'application/pdf' })).id);
    const appHost = h.world.brand('Harbor Digital').host;
    const replayed = url.replace(DEFAULT_FILE_ORIGIN, `https://${appHost}`);
    expect((await h.fetch(replayed, { method: 'GET', headers: {} })).status).toBe(404);
  });

  it('a file that could run code downloads and is never sniffed', async () => {
    await activeFilesDownload(h);
  });

  it('regression: an XML type a browser runs scripts from (application/rss+xml, any +xml type) is served inline', async () => {
    const r = await record(h);
    const xml = b64('<rss xmlns:x="http://www.w3.org/1999/xhtml"><x:script>alert(document.domain)</x:script></rss>');
    const response = await h.fetch((await link((await upload(r, { name: 'feed', contentType: 'application/rss+xml', contentBase64: xml })).id)).url, { method: 'GET', headers: {} });
    expect(response.headers.get('content-disposition') ?? '').toMatch(/^attachment/);
  });

  it('regression: a content type with leading spaces (" text/html") is served inline as HTML', async () => {
    const r = await record(h);
    const response = await h.fetch((await link((await upload(r, { name: 'page', contentType: ' text/html', contentBase64: b64('<script>alert(1)</script>') })).id)).url, {
      method: 'GET',
      headers: {},
    });
    expect(response.headers.get('content-disposition') ?? '').toMatch(/^attachment/);
  });
});

async function batched(who: string, ids: string[], tag: string, driver = rest(h, who)): Promise<string> {
  const started = ok<{ id: string }>(
    await driver.call('records.bulk.start', { kind: 'contact', selection: { ids }, action: { type: 'tags.add', tags: [tag] }, batch: { size: 1, everyMinutes: 60 } }),
    'starting a batched job',
  );
  await drain(h);
  return started.id;
}

async function tagged(ids: readonly string[], tag: string): Promise<number> {
  let n = 0;
  for (const id of ids) if ((await tagNamesOf(h, id)).includes(tag)) n++;
  return n;
}

describe('bulk jobs', () => {
  it("stop at the next batch when the starter's Role loses the right", async () => {
    const ids = await records(h, 3);
    let id = '';
    await asRole(h, 'Sam', NO_SETTINGS, async () => {
      id = await batched('Sam', ids, 'role-cut');
    });
    expect(await tagged(ids, 'role-cut')).toBe(1);
    await asRole(h, 'Sam', { rights: { contacts: ['view'] } }, async () => {
      await dueNow(h, id);
      await drain(h);
    });
    expect(await tagged(ids, 'role-cut')).toBe(1);
  });

  async function stuckBehind(cut: () => Promise<void>, restore: () => Promise<void>, tag: string): Promise<void> {
    const ids = await records(h, 3);
    const id = await batched('Sam', ids, tag);
    await cut();
    try {
      await dueNow(h, id);
      const others = await records(h, 1);
      ok(await rest(h).call('records.bulk.start', { kind: 'contact', selection: { ids: others }, action: { type: 'tags.add', tags: [`${tag}-other`] } }), 'a later job');
      await drain(h, 1_500).catch(() => undefined);
      expect(await tagged(others, `${tag}-other`), 'the later job ran').toBe(1);
      const stuck = await job(rest(h), id);
      expect([stuck.status, stuck.done, stuck.notStarted], "Sam's job settled").toEqual(['finished', 1, 0]);
    } finally {
      await restore();
      await drain(h, 1_500).catch(() => undefined);
    }
  }

  it("regression: a bulk job whose starter lost their reach to the Sub-account never settles, and blocks every later bulk job", async () => {
    const sam = h.world.user('Sam');
    const acme = h.world.subAccount('Acme');
    await stuckBehind(
      async () => {
        await h.pools.admin.query('DELETE FROM user_reach WHERE user_id = $1 AND sub_account_id = $2', [sam.id, acme.id]);
        await h.pools.admin.query('UPDATE users SET permission_version = permission_version + 1 WHERE id = $1', [sam.id]);
      },
      async () => {
        await h.pools.admin.query('INSERT INTO user_reach (sub_account_id, account_id, user_id) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING', [acme.id, acme.accountId, sam.id]);
      },
      'reach-cut',
    );
  });

  it('regression: a bulk job whose starter was deactivated never settles, and blocks every later bulk job', async () => {
    const sam = h.world.user('Sam');
    await stuckBehind(
      () => h.pools.admin.query('UPDATE users SET deactivated_at = now(), permission_version = permission_version + 1 WHERE id = $1', [sam.id]).then(() => undefined),
      () => h.pools.admin.query('UPDATE users SET deactivated_at = NULL WHERE id = $1', [sam.id]).then(() => undefined),
      'left-company',
    );
  });

  it("regression: a Connected assistant's bulk job keeps running after its Grant is revoked", async () => {
    const ids = await records(h, 3);
    const agent = h.assistant(OWNER, { subAccount: 'Acme' });
    const id = await batched(OWNER, ids, 'agent-revoked', agent.driver('mcp'));
    h.grants.update(agent.grant.id, { revoked: true });
    await dueNow(h, id);
    await drain(h);
    expect(await tagged(ids, 'agent-revoked')).toBe(1);
  });

  it("another User's job is missing to a non-Admin, and cancelling a finished job is kept", async () => {
    const ids = await records(h, 1);
    const started = ok<{ id: string }>(await rest(h, 'Sam').call('records.bulk.start', { kind: 'contact', selection: { ids }, action: { type: 'tags.add', tags: ['sams'] } }), 'Sam tags');
    await drain(h);
    expect(code(await rest(h, 'Kim').call('records.bulk.get', { id: started.id }))).toBe('not_found');
    expect(code(await rest(h, 'Kim').call('records.bulk.cancel', { id: started.id }))).toBe('not_found');
    expect(await rest(h, 'Sam').call('records.bulk.cancel', { id: started.id })).toMatchObject({ ok: true, data: { status: 'finished' } });
  });

  it('is undone once: a second undo of the same entry, at once or later, answers the first undo', async () => {
    const ids = await records(h, 3);
    const started = ok<{ id: string }>(await rest(h).call('records.bulk.start', { kind: 'contact', selection: { ids }, action: { type: 'tags.add', tags: ['twice'] } }), 'tagging');
    await drain(h);
    const entry = await entryOf(h, 'records.bulk.start', ids[0]);
    const [first, second] = await Promise.all([rest(h).call('activity-log.undo', { entryId: entry }), h.as(OWNER, { subAccount: 'Acme' }).driver('cli').call('activity-log.undo', { entryId: entry })]);
    expect([code(first), code(second)]).toEqual(['ok', 'ok']);
    expect(await tagged(ids, 'twice')).toBe(0);
    const later = await rest(h).call('activity-log.undo', { entryId: entry });
    expect(later.ok && first.ok && second.ok && [first.data, second.data].some((d) => JSON.stringify(d) === JSON.stringify(later.data))).toBe(true);
    expect(started.id).toBeTruthy();
  });

  it('regression: a Connected assistant deleting more than 20 Records chosen by a filter is refused outright instead of asking a person', async () => {
    const tag = `cull-${Date.now()}`;
    for (const r of await records(h, 21)) ok(await rest(h).call('records.tags.add', { recordId: r, tags: [tag] }), 'tagging');
    const agent = h.assistant(OWNER, { subAccount: 'Acme' }).driver('mcp');
    const outcome = await agent.call('records.bulk.start', { kind: 'contact', selection: { filter: { field: 'tags', op: 'is', value: tag } }, action: { type: 'delete' } });
    expect(code(outcome)).toBe('approval_required');
  });

  it("regression: a Connected assistant's bulk delete of more than 20 Records is refused even after a person approves it", async () => {
    const ids = await records(h, 21);
    const agent = h.assistant(OWNER, { subAccount: 'Acme' }).driver('mcp');
    const input = { kind: 'contact', selection: { ids }, action: { type: 'delete' } };
    const asked = await agent.call('records.bulk.start', input);
    expect(code(asked)).toBe('approval_required');
    const approvalId = asked.ok ? '' : (asked.error.approval?.id ?? '');
    ok(await rest(h, 'Acme Admin').call('approvals.decide', { id: approvalId, decision: 'approve' }), 'approving');
    const again = await agent.call('records.bulk.start', input, { approvalId });
    expect(code(again)).toBe('ok');
  });

  it('regression: a Connected assistant deleting a tag that is on more than 20 Records is refused outright instead of asking a person', async () => {
    const tag = ok<{ id: string }>(await rest(h).call('tags.create', { name: `wide-${Date.now()}` }), 'a tag');
    const name = ok<{ name: string }>(await rest(h).call('tags.update', { id: tag.id, color: 'red' }), 'colouring it').name;
    for (const r of await records(h, 21)) ok(await rest(h).call('records.tags.add', { recordId: r, tags: [name] }), 'tagging');
    expect(code(await h.assistant(OWNER, { subAccount: 'Acme' }).driver('mcp').call('tags.delete', { id: tag.id }))).toBe('approval_required');
  });
});

describe('undo by someone who may not see or change the object', () => {
  it('regression: an "assigned to me only" User undoes a note on a Record they may not see', async () => {
    const r = await record(h);
    ok(await rest(h).call('records.notes.create', { recordIds: [r], body: 'Owner only' }), 'a note');
    const entry = await entryOf(h, 'records.notes.create');
    await asRole(h, 'Kim', ASSIGNED, async () => {
      expect(code(await rest(h, 'Kim').call('activity-log.undo', { entryId: entry }))).toBe('not_found');
    });
    const { rows } = await h.pools.admin.query<{ deleted_at: Date | null }>('SELECT n.deleted_at FROM record_notes n JOIN record_note_records x ON x.note_id = n.id WHERE x.record_id = $1', [r]);
    expect(rows[0]?.deleted_at ?? null).toBeNull();
  });

  it("regression: a User deletes another User's private smart list by undoing its save", async () => {
    const saved = ok<{ id: string }>(await rest(h, 'Sam').call('records.smart-lists.save', { name: `Sam private ${Date.now()}` }), 'Sam saves');
    const entry = await entryOf(h, 'records.smart-lists.save', saved.id);
    const kim = await rest(h, 'Kim').call('activity-log.undo', { entryId: entry });
    expect(['forbidden', 'not_found']).toContain(code(kim));
    expect(code(await rest(h, 'Sam').call('records.smart-lists.get', { id: saved.id }))).toBe('ok');
  });

  it('regression: a User without the right to manage settings deletes a new custom field by undoing its create', async () => {
    const made = await field(h, { name: `Region ${Date.now() % 100000}`, type: 'text' });
    const entry = await entryOf(h, 'custom-fields.create', made.id);
    const sam = await rest(h, 'Sam').call('activity-log.undo', { entryId: entry });
    expect(['forbidden', 'invalid_input']).toContain(code(sam));
    const list = ok<{ fields: { id: string }[] }>(await rest(h).call('custom-fields.list', { kind: 'contact' }), 'listing');
    expect(list.fields.map((f) => f.id)).toContain(made.id);
  });

  it('regression: undoing the removal of a link breaks a one-link label: the Record ends up with two spouses', async () => {
    const [ada, bob, cy] = await records(h, 3);
    const spouse = ok<{ id: string }>(
      await rest(h).call('records.link-labels.create', { name: `Spouse ${Date.now() % 100000}`, fromKind: 'contact', toKind: 'contact', fromMany: false, toMany: false }),
      'a one-to-one label',
    );
    const first = ok<{ id: string }>(await rest(h).call('records.links.add', { fromId: ada, toId: bob, labelId: spouse.id }), 'Ada and Bob');
    ok(await rest(h).call('records.links.remove', { id: first.id }), 'unlinking');
    const removal = await entryOf(h, 'records.links.remove', first.id);
    ok(await rest(h).call('records.links.add', { fromId: ada, toId: cy, labelId: spouse.id }), 'Ada and Cy');
    await rest(h).call('activity-log.undo', { entryId: removal });
    const links = ok<{ links: { labelId: string }[] }>(await rest(h).call('records.links.list', { recordId: ada }), "Ada's links");
    expect(links.links.filter((l) => l.labelId === spouse.id)).toHaveLength(1);
  });
});

async function fields(kind = 'contact') {
  return ok<{ fields: { id: string; key: string; name: string; formula: { fieldIds: string[] } | null }[] }>(await rest(h).call('custom-fields.list', { kind }), 'listing fields');
}

describe('custom-field keys and calculated fields', () => {
  it('the same name on two kinds gives each kind its own field and key', async () => {
    const contact = await field(h, { name: 'Shared name', type: 'text' });
    const company = ok<{ id: string; key: string }>(await rest(h).call('custom-fields.create', { kind: 'company', name: 'Shared name', type: 'number' }), 'on Companies');
    expect(contact.key).toBe(company.key);
    expect(contact.id).not.toBe(company.id);
    expect((await fields('contact')).fields.filter((f) => f.key === contact.key)).toHaveLength(1);
    expect((await fields('company')).fields.filter((f) => f.key === company.key)).toHaveLength(1);
  });

  it('regression: a custom field takes the key of a standard field ("Tags" is keyed tags), so filters naming it reach the standard field', async () => {
    const made = await rest(h).call('custom-fields.create', { kind: 'contact', name: 'Tags', type: 'number' });
    expect(made.ok && (made.data as { key: string }).key === 'tags').toBe(false);
  });

  it('regression: tagging again with a tag whose capital letters the database does not fold (Vithkuqi "𐖐") fails inside: the tool and Postgres lower-case it differently', async () => {
    const name = `𐖐x ${Date.now() % 100000}`;
    const [first, second, third] = await records(h, 3);
    ok(await rest(h).call('records.tags.add', { recordId: first, tags: [name] }), 'the first time');
    expect(code(await rest(h).call('records.tags.add', { recordId: second, tags: [name] })), 'the same tag again').toBe('ok');
    ok(await rest(h).call('records.tags.add', { recordId: third, tags: [name.toLowerCase()] }), 'in lower case');
    const list = ok<{ tags: { name: string }[] }>(await rest(h).call('tags.list', {}), 'the library');
    expect(list.tags.filter((t) => t.name.toLowerCase() === name.toLowerCase()), 'tags match without regard to letter case').toHaveLength(1);
  });

  it('regression: a field named only in another script ("Бюджет", "予算") is refused', async () => {
    for (const name of ['Бюджет', '予算']) expect(code(await rest(h).call('custom-fields.create', { kind: 'contact', name, type: 'money' })), name).toBe('ok');
  });

  it("regression: undoing a field's delete after its key was taken again fails inside instead of refusing", async () => {
    const old = await field(h, { name: 'Renewal date', type: 'date' });
    ok(await rest(h).call('custom-fields.delete', { ids: [old.id] }), 'deleting it');
    const removal = await entryOf(h, 'custom-fields.delete', old.id);
    await field(h, { name: 'Renewal date', type: 'date' });
    expect(code(await rest(h).call('activity-log.undo', { entryId: removal }))).toBe('invalid_input');
    expect((await fields()).fields.filter((f) => f.key === old.key)).toHaveLength(1);
  });

  it("regression: undoing a tag's delete after its name was taken again fails inside instead of refusing", async () => {
    const name = `Gold ${Date.now() % 100000}`;
    const tag = ok<{ id: string }>(await rest(h).call('tags.create', { name }), 'a tag');
    ok(await rest(h).call('tags.delete', { id: tag.id }), 'deleting it');
    const removal = await entryOf(h, 'tags.delete', tag.id);
    ok(await rest(h).call('tags.create', { name }), 'the name again');
    expect(code(await rest(h).call('activity-log.undo', { entryId: removal }))).toBe('invalid_input');
  });

  it('a calculated field that would loop is refused, directly or through another', async () => {
    const a = await field(h, { name: 'Loop a', type: 'number' });
    const b = await field(h, { name: 'Loop b', type: 'number' });
    const c1 = await field(h, { name: 'Loop c1', type: 'calculated', formula: { op: 'sum', fieldIds: [a.id, b.id] } });
    const c2 = await field(h, { name: 'Loop c2', type: 'calculated', formula: { op: 'sum', fieldIds: [c1.id, a.id] } });
    expect(code(await rest(h).call('custom-fields.update', { id: c1.id, formula: { op: 'sum', fieldIds: [c2.id, a.id] } }))).toBe('invalid_input');
    expect(code(await rest(h).call('custom-fields.update', { id: c1.id, formula: { op: 'sum', fieldIds: [c1.id, a.id] } }))).toBe('invalid_input');
  });

  it('regression: undo brings back a formula that closes a loop of calculated fields', async () => {
    const a = await field(h, { name: 'Undo a', type: 'number' });
    const b = await field(h, { name: 'Undo b', type: 'number' });
    const c2 = await field(h, { name: 'Undo c2', type: 'calculated', formula: { op: 'sum', fieldIds: [a.id, b.id] } });
    const c1 = await field(h, { name: 'Undo c1', type: 'calculated', formula: { op: 'sum', fieldIds: [c2.id, a.id] } });
    ok(await rest(h).call('custom-fields.update', { id: c1.id, formula: { op: 'sum', fieldIds: [a.id, b.id] } }), 'c1 stops using c2');
    const change = await entryOf(h, 'custom-fields.update', c1.id);
    ok(await rest(h).call('custom-fields.update', { id: c2.id, formula: { op: 'sum', fieldIds: [c1.id, a.id] } }), 'c2 now uses c1');
    await rest(h).call('activity-log.undo', { entryId: change });
    const byId = new Map((await fields()).fields.map((f) => [f.id, f]));
    const loops = byId.get(c1.id)?.formula?.fieldIds.includes(c2.id) && byId.get(c2.id)?.formula?.fieldIds.includes(c1.id);
    expect(loops ?? false).toBe(false);
  });

  it('regression: undoing the create of a field deletes it although a calculated field uses it', async () => {
    const a = await field(h, { name: 'Input a', type: 'number' });
    const b = await field(h, { name: 'Input b', type: 'number' });
    await field(h, { name: 'Input total', type: 'calculated', formula: { op: 'sum', fieldIds: [a.id, b.id] } });
    expect(code(await rest(h).call('custom-fields.delete', { ids: [a.id] })), 'deleting it is refused').toBe('invalid_input');
    await rest(h).call('activity-log.undo', { entryId: await entryOf(h, 'custom-fields.create', a.id) });
    expect((await fields()).fields.map((f) => f.id)).toContain(a.id);
  });
});

describe('numbers beyond what the columns hold', () => {
  it('regression: a field folder position beyond 32 bits fails inside instead of refusing', async () => {
    expect(code(await rest(h).call('custom-field-folders.create', { kind: 'contact', name: 'Far', position: 2 ** 31 }))).toBe('invalid_input');
  });

  it('regression: a bulk batch size beyond 32 bits fails inside instead of refusing', async () => {
    const ids = await records(h, 1);
    const outcome = await rest(h).call('records.bulk.start', { kind: 'contact', selection: { ids }, action: { type: 'tags.add', tags: ['x'] }, batch: { size: 2 ** 31, everyMinutes: 1 } });
    expect(code(outcome)).toBe('invalid_input');
  });
});
