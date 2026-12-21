// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { boot } from '../src/index.ts';
import {
  contact, contactCount, deviceHash, deviceOf, eventRows, freshEmail, freshHost, freshToken, identify, outboxCount, outboxOf, outsideSite, said, secretOf, signOf, staff, tag, track, view, viewRows,
  visitorOf, browser, ok, type Harness, type Raw, type Site,
} from './attack-outside-tracking.ts';
import { entryOf } from './attack-records.ts';

let h: Harness;
let acme: Site;
beforeAll(async () => {
  h = await boot({ engine: true });
  acme = await outsideSite(h, 'Acme');
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const SLOW = 3 * 60_000;
const IDENTIFIED = 'sites.tracking.identified';
const TRACKED = 'sites.tracking.event';

const forged = (value: string): string => signOf('trksec_not-the-secret', value);

describe('a signed identify', () => {
  it('a forged, a malformed and an old-generation signature are each refused as forbidden, and the device names no one after', async () => {
    const cedar = await outsideSite(h, 'Cedar');
    const ada = await contact(h, 'Cedar');
    const old = await secretOf(h, 'Cedar');
    const oldSignature = signOf(old, ada.email);
    ok(await staff(h, 'Cedar').call('sites.tracking.secret.rotate', {}), 'rotating the identify secret');
    const now = await secretOf(h, 'Cedar');
    const right = signOf(now, ada.email);
    const signatures: Record<string, string> = {
      forged: forged(ada.email),
      'the right one with a digit changed': `${right.slice(0, -1)}${right.endsWith('0') ? '1' : '0'}`,
      'too short': right.slice(0, 63),
      'not hex': 'z'.repeat(64),
      base64: Buffer.from(right, 'hex').toString('base64'),
      'the old generation': oldSignature,
      'of the email as typed, not lower case': signOf(now, ada.email.toUpperCase()),
    };
    const outcomes: Record<string, string> = {};
    const devices: Record<string, unknown> = {};
    const before = await outboxCount(h, IDENTIFIED);
    for (const [label, signature] of Object.entries(signatures)) {
      const token = freshToken();
      const v = visitorOf(h, cedar);
      const got = await identify(v, cedar, { email: ada.email.toUpperCase(), signature, visitorToken: token });
      outcomes[label] = got.ok ? 'ok' : got.error.code;
      const name = `Pricing viewed ${tag()}`;
      await track(v, cedar, { name, visitorToken: token });
      devices[label] = { device: await deviceOf(h, cedar.subId, token), event: (await eventRows(h, name))[0]?.contactId ?? null };
    }
    expect({ outcomes, devices, identified: (await outboxCount(h, IDENTIFIED)) - before }).toEqual({
      outcomes: Object.fromEntries(Object.keys(signatures).map((k) => [k, 'forbidden'])),
      devices: Object.fromEntries(Object.keys(signatures).map((k) => [k, { device: null, event: null }])),
      identified: 0,
    });
    const token = freshToken();
    ok(await identify(visitorOf(h, cedar), cedar, { email: ada.email.toUpperCase(), signature: right, visitorToken: token }), 'the right signature');
    expect(await deviceOf(h, cedar.subId, token)).toEqual({ contactId: ada.id, verified: true });
  }, SLOW);

  it('the refusal is the same for a known and an unknown email, and comes before any match: a forged one is answered while the Contact is held elsewhere, the right one waits for her', async () => {
    const ada = await contact(h);
    const unknown = freshEmail('nobody');
    const raw: Raw[] = [];
    const known = await identify(visitorOf(h, acme, { raw }), acme, { email: ada.email, signature: forged(ada.email), visitorToken: freshToken() });
    const nobody = await identify(visitorOf(h, acme, { raw }), acme, { email: unknown, signature: forged(unknown), visitorToken: freshToken() });
    expect({ known: said(known), status: raw[0]?.status }).toEqual({ known: said(nobody), status: raw[1]?.status });
    expect(known.ok ? 'ok' : known.error.code).toBe('forbidden');

    const secret = await secretOf(h);
    const holder = await h.pools.admin.connect();
    const pending: Promise<unknown>[] = [];
    try {
      await holder.query('BEGIN');
      await holder.query('SELECT id FROM records WHERE id = $1 FOR UPDATE', [ada.id]);
      const refused = await identify(visitorOf(h, acme), acme, { email: ada.email, signature: forged(ada.email), visitorToken: freshToken() });
      let settled = false;
      pending.push(
        identify(visitorOf(h, acme), acme, { email: ada.email, signature: signOf(secret, ada.email), visitorToken: freshToken() }).finally(() => {
          settled = true;
        }),
      );
      await new Promise((resolve) => setTimeout(resolve, 1_500));
      expect({ refused: refused.ok ? 'ok' : refused.error.code, rightWaitsForHer: !settled }).toEqual({ refused: 'forbidden', rightWaitsForHer: true });
    } finally {
      await holder.query('ROLLBACK');
      holder.release();
    }
    expect(said((await pending[0]) as never), 'the right one goes on once she is let go').toBe('ok');
  }, SLOW);

  it("a signature of one email proves no other: the attacker's own signed email, or a phone, does not name Ada", async () => {
    const ada = await contact(h, 'Acme', 'Ada', { phone: '+12025550177' });
    const secret = await secretOf(h);
    const mine = freshEmail('mallory');
    const tries = {
      "Mallory's signature with Ada's email": await identify(visitorOf(h, acme), acme, { email: ada.email, signature: signOf(secret, mine), visitorToken: freshToken() }),
      "Ada's phone signed, her email sent": await identify(visitorOf(h, acme), acme, { email: ada.email, phone: '+12025550177', signature: signOf(secret, '+12025550177'), visitorToken: freshToken() }),
    };
    expect(Object.fromEntries(Object.entries(tries).map(([k, o]) => [k, o.ok ? 'ok' : o.error.code]))).toEqual({ "Mallory's signature with Ada's email": 'forbidden', "Ada's phone signed, her email sent": 'forbidden' });
  });

  it('a blank signature is no signature: the device names her for events alone, never verified', async () => {
    const ada = await contact(h);
    const token = freshToken();
    const v = visitorOf(h, acme);
    ok(await identify(v, acme, { email: ada.email, signature: '', visitorToken: token }), 'identify with a blank signature');
    const name = `Signed in ${tag()}`;
    ok(await track(v, acme, { name, visitorToken: token }), 'an event');
    const [row] = await eventRows(h, name);
    expect({ device: await deviceOf(h, acme.subId, token), contactId: row?.contactId, unverified: row?.unverified }).toEqual({ device: { contactId: ada.id, verified: false }, contactId: ada.id, unverified: true });
  });
});

describe('an identify with no signature', () => {
  it("names an existing Contact for the website's events alone, verified false: no view names her, earlier views stay no one's, her page views stay empty", async () => {
    const ada = await contact(h);
    const token = freshToken();
    const v = visitorOf(h, acme);
    const earlier = `Opened pricing ${tag()}`;
    ok(await view(v, acme, token, '/before'), 'a view before the identify');
    ok(await track(v, acme, { name: earlier, visitorToken: token }), 'an event before the identify');
    ok(await identify(v, acme, { email: ada.email, visitorToken: token }), 'the identify with no signature');
    const later = `Started trial ${tag()}`;
    ok(await view(v, acme, token, '/after'), 'a view after it');
    ok(await track(v, acme, { name: later, properties: { plan: 'pro' }, visitorToken: token }), 'an event after it');
    const [before] = await eventRows(h, earlier);
    const [after] = await eventRows(h, later);
    const got = ok<{ contactId: string | null; verified: boolean }>(await staff(h).call('sites.tracking.events.get', { id: after?.id ?? '' }), 'reading the event');
    const pages = ok<{ views: unknown[] }>(await staff(h).call('sites.page-views.list', { contactId: ada.id }), "reading Ada's page views");
    const business = await outboxOf(h, TRACKED, after?.id ?? '');
    expect({
      earlierEvent: { contactId: before?.contactId, unverified: before?.unverified },
      laterEvent: { contactId: after?.contactId, unverified: after?.unverified },
      read: { contactId: got.contactId, verified: got.verified },
      views: await viewRows(h, acme.host, token),
      pageViews: pages.views,
      business: business.map((d) => d['verified']),
    }).toEqual({
      earlierEvent: { contactId: ada.id, unverified: true },
      laterEvent: { contactId: ada.id, unverified: true },
      read: { contactId: ada.id, verified: false },
      views: [{ contactId: null }, { contactId: null }],
      pageViews: [],
      business: [false],
    });
  });

  it('beside it, a signed identify proves her: its events are verified and its views, earlier ones too, name her', async () => {
    const ada = await contact(h);
    const token = freshToken();
    const v = visitorOf(h, acme);
    ok(await view(v, acme, token, '/before'), 'a view before the identify');
    ok(await identify(v, acme, { email: ada.email, signature: signOf(await secretOf(h), ada.email), visitorToken: token }), 'the signed identify');
    const name = `Started trial ${tag()}`;
    ok(await track(v, acme, { name, visitorToken: token }), 'an event');
    const [row] = await eventRows(h, name);
    expect({ event: { contactId: row?.contactId, unverified: row?.unverified }, views: await viewRows(h, acme.host, token) }).toEqual({ event: { contactId: ada.id, unverified: false }, views: [{ contactId: ada.id }] });
  });
});

function withoutOperation(body: string): string {
  try {
    const parsed = JSON.parse(body) as Record<string, unknown>;
    delete parsed['operation'];
    return JSON.stringify(parsed);
  } catch {
    return body;
  }
}

describe('identify answers the same whoever the email belongs to', () => {
  async function answers(emails: Record<string, string>, signed: boolean, country: string): Promise<Record<string, { status: number; body: string; headers: Record<string, string> }>> {
    const secret = await secretOf(h);
    const out: Record<string, { status: number; body: string; headers: Record<string, string> }> = {};
    for (const [label, email] of Object.entries(emails)) {
      const raw: Raw[] = [];
      const token = `same-token-for-every-try-${country}-${signed ? 's' : 'u'}`;
      await identify(visitorOf(h, acme, { raw, country }), acme, { email, ...(signed ? { signature: signOf(secret, email.toLowerCase()) } : {}), visitorToken: token });
      const last = raw.at(-1);
      if (!last) throw new Error('no answer');
      out[label] = { status: last.status, body: withoutOperation(last.body), headers: last.headers };
    }
    return out;
  }

  it("for a known, an unknown, a trashed Contact's and another Sub-account's email, signed or not, in the US and the EU: status, body and headers alike, and no Contact added or changed", async () => {
    const ada = await contact(h);
    const gone = await contact(h, 'Acme', 'Gwen');
    ok(await staff(h).call('contacts.delete', { id: gone.id }), 'moving Gwen to the trash');
    const birch = await contact(h, 'Birch', 'Bea');
    const emails = { known: ada.email, unknown: freshEmail('nobody'), trashed: gone.email, "Birch's": birch.email, 'known, in capitals': ada.email.toUpperCase() };
    const contactsBefore = await contactCount(h, acme.subId);
    const adaBefore = ok<Record<string, unknown>>(await staff(h).call('contacts.get', { id: ada.id }), 'reading Ada');
    const differing = new Set(['date', 'x-request-id', 'request-id', 'x-operation-id', 'operation-id', 'traceparent', 'server-timing', 'visitor-session']);
    const shape = (all: Record<string, { status: number; body: string; headers: Record<string, string> }>) =>
      Object.fromEntries(Object.entries(all).map(([k, a]) => [k, { status: a.status, body: a.body, headers: Object.fromEntries(Object.entries(a.headers).filter(([n]) => !differing.has(n)).sort()) }]));
    const results: Record<string, unknown> = {};
    for (const country of ['US', 'DE']) {
      for (const signed of [false, true]) {
        const got = shape(await answers(emails, signed, country));
        const first = got['unknown'];
        results[`${country} ${signed ? 'signed' : 'unsigned'}`] = Object.fromEntries(Object.entries(got).map(([k, a]) => [k, JSON.stringify(a) === JSON.stringify(first) ? 'same' : a]));
        if (country === 'US' && signed) expect(first?.status, `a signed identify is taken: ${first?.body}`).toBe(200);
      }
    }
    const same = Object.fromEntries(Object.keys(emails).map((k) => [k, 'same']));
    expect(results).toEqual({ 'US unsigned': same, 'US signed': same, 'DE unsigned': same, 'DE signed': same });
    const adaAfter = ok<Record<string, unknown>>(await staff(h).call('contacts.get', { id: ada.id }), 'reading Ada again');
    expect({ contacts: await contactCount(h, acme.subId), version: adaAfter['version'], updatedAt: adaAfter['updatedAt'] }).toEqual({ contacts: contactsBefore, version: adaBefore['version'], updatedAt: adaBefore['updatedAt'] });
  }, SLOW);

  it('for a known and an unknown phone, with no signature', async () => {
    const phone = '+12025550188';
    await contact(h, 'Acme', 'Pat', { phone });
    const raw: Raw[] = [];
    const token = freshToken();
    await identify(visitorOf(h, acme, { raw }), acme, { phone, visitorToken: token });
    await identify(visitorOf(h, acme, { raw }), acme, { phone: '+12025550189', visitorToken: token });
    expect({ status: raw[0]?.status, body: withoutOperation(raw[0]?.body ?? '') }).toEqual({ status: raw[1]?.status, body: withoutOperation(raw[1]?.body ?? '') });
    expect(raw[0]?.status).toBe(200);
  });

  it('a visitor calling contacts.match itself is refused', async () => {
    const got = await browser(h, { sub: 'Acme', page: acme.host }).call('contacts.match', { email: 'ada@example.com' });
    expect(got.ok, said(got)).toBe(false);
  });
});

describe('rotating the tracking key', () => {
  it('refuses every visitor tool holding the old key, keeping nothing, /_ps/api answers 404 for it on the Brand host and the sites domain, and the new key works', async () => {
    const site = await outsideSite(h, 'Cedar');
    const formKey = `contact-${tag()}`;
    const token = freshToken();
    const v = visitorOf(h, site);
    const brandHost = h.world.brands.find((b) => b.id === h.world.subAccount('Cedar').brandId)?.host ?? '';
    const api = async (key: string) => ({
      brand: (await h.fetch(`https://${brandHost}/_ps/api?key=${encodeURIComponent(key)}`, { method: 'GET', headers: {} })).status,
      sites: (await h.fetch(`https://web.madops.localhost/_ps/api?key=${encodeURIComponent(key)}`, { method: 'GET', headers: {} })).status,
    });
    expect(await api(site.siteKey), 'the key answers before').toEqual({ brand: 200, sites: 200 });
    const rotated = ok<{ siteKey: string }>(await staff(h, 'Cedar').call('sites.tracking.rotate', {}), 'rotating the key');
    const count = async () =>
      (
        await h.pools.admin.query<{ n: string }>(
          `SELECT ((SELECT count(*) FROM sites_visits WHERE host = $1) + (SELECT count(*) FROM sites_visitor_choices WHERE host = $1) + (SELECT count(*) FROM sites_captured_forms WHERE form_key = $2) + (SELECT count(*) FROM sites_device_contacts WHERE visitor_hash = $3))::text AS n`,
          [site.host, formKey, deviceHash(token)],
        )
      ).rows[0]?.n;
    const kept = await count();
    const ada = await contact(h, 'Cedar');
    const old = site.siteKey;
    const url = `https://${site.host}/pricing`;
    const tries = {
      'sites.visits.record': await v.call('sites.visits.record', { siteKey: old, url, visitorToken: token }),
      'sites.tracking.events.record': await v.call('sites.tracking.events.record', { siteKey: old, url, name: 'Pricing viewed', eventKey: `k${tag()}${tag()}`, visitorToken: token }),
      'sites.tracking.identify': await v.call('sites.tracking.identify', { siteKey: old, url, email: ada.email, signature: signOf(await secretOf(h, 'Cedar'), ada.email), visitorToken: token }),
      'sites.tracking.capture': await v.call('sites.tracking.capture', { siteKey: old, pageUrl: url, formKey, fields: { email: ada.email }, visitorToken: token }),
      'sites.visitor.consent': await v.call('sites.visitor.consent', { siteKey: old, url, choices: { analytics: true }, visitorToken: token }),
    };
    expect({ refused: Object.fromEntries(Object.entries(tries).map(([k, o]) => [k, o.ok ? `ok ${JSON.stringify(o.data)}` : 'refused'])), kept: await count(), api: await api(old) }).toEqual({
      refused: Object.fromEntries(Object.keys(tries).map((k) => [k, 'refused'])),
      kept,
      api: { brand: 404, sites: 404 },
    });
    const now = { ...site, siteKey: rotated.siteKey };
    expect({ api: await api(rotated.siteKey), event: said(await track(v, now, { name: `Pricing viewed ${tag()}`, visitorToken: token })) }).toEqual({ api: { brand: 200, sites: 200 }, event: 'ok' });
  }, SLOW);

  it("cannot be undone, nor can the identify secret's rotation, each refused while it is the newest change; undoing the hosts change made before them never brings the old key back", async () => {
    const site = await outsideSite(h, 'Cedar');
    ok(await staff(h, 'Cedar').call('sites.tracking.update', { hosts: [site.host, freshHost('blog')] }), 'listing another host');
    const updateEntry = await entryOf(h, 'sites.tracking.update', undefined, 'Cedar');
    const oldKey = ok<{ siteKey: string }>(await staff(h, 'Cedar').call('sites.tracking.settings.get', {}), 'reading the settings').siteKey;
    const secretBefore = await secretOf(h, 'Cedar');
    ok(await staff(h, 'Cedar').call('sites.tracking.rotate', {}), 'rotating the key');
    const undoKey = await staff(h, 'Cedar').call('activity-log.undo', { entryId: await entryOf(h, 'sites.tracking.rotate', undefined, 'Cedar') });
    ok(await staff(h, 'Cedar').call('sites.tracking.secret.rotate', {}), 'rotating the secret');
    const undoSecret = await staff(h, 'Cedar').call('activity-log.undo', { entryId: await entryOf(h, 'sites.tracking.secret.rotate', undefined, 'Cedar') });
    const undoUpdate = await staff(h, 'Cedar').call('activity-log.undo', { entryId: updateEntry });
    const after = ok<{ siteKey: string }>(await staff(h, 'Cedar').call('sites.tracking.settings.get', {}), 'reading the settings after');
    const oldStill = await visitorOf(h, { ...site, siteKey: oldKey }).call('sites.tracking.events.record', { siteKey: oldKey, url: `https://${site.host}/`, name: 'After undo', eventKey: `k${tag()}${tag()}` });
    const refusal = (o: typeof undoKey) => (o.ok ? 'undone' : /edited since/i.test(o.error.message) ? `refused only as edited since: ${o.error.message}` : 'refused');
    expect(
      {
        undoKey: refusal(undoKey),
        undoSecret: refusal(undoSecret),
        undoUpdate: undoUpdate.ok || undoUpdate.error.code === 'invalid_input',
        keyBack: after.siteKey === oldKey,
        oldKeyTakes: oldStill.ok,
        secretBack: (await secretOf(h, 'Cedar')) === secretBefore,
      },
      `${said(undoKey)} / ${said(undoSecret)} / ${said(undoUpdate)}`,
    ).toEqual({ undoKey: 'refused', undoSecret: 'refused', undoUpdate: true, keyBack: false, oldKeyTakes: false, secretBack: false });
  }, SLOW);
});

describe('what rotating the key leaves', () => {
  it("a device's token from before the rotation, sent with the new key, still names its Contact as proven: the rotation stops the key, not the devices (rotating the secret unproves them)", async () => {
    const site = await outsideSite(h, 'Cedar');
    const ada = await contact(h, 'Cedar');
    const token = freshToken();
    ok(await identify(visitorOf(h, site), site, { email: ada.email, signature: signOf(await secretOf(h, 'Cedar'), ada.email), visitorToken: token }), 'the signed identify');
    const rotated = ok<{ siteKey: string }>(await staff(h, 'Cedar').call('sites.tracking.rotate', {}), 'rotating the key');
    const name = `Old device ${tag()}`;
    ok(await track(visitorOf(h, site), { ...site, siteKey: rotated.siteKey }, { name, visitorToken: token }), 'the old device with the new key');
    const [row] = await eventRows(h, name);
    expect({ contactId: row?.contactId, verified: row?.unverified === false }).toEqual({ contactId: ada.id, verified: true });
  });
});

describe("rotating the identify secret", () => {
  it('makes every verified device unverified: its next events are unverified, the old signature is refused, and a signature with the new secret proves it again', async () => {
    const site = await outsideSite(h, 'Cedar');
    const ada = await contact(h, 'Cedar');
    const token = freshToken();
    const v = visitorOf(h, site);
    const oldSecret = await secretOf(h, 'Cedar');
    ok(await identify(v, site, { email: ada.email, signature: signOf(oldSecret, ada.email), visitorToken: token }), 'the signed identify');
    const first = `Checkout ${tag()}`;
    ok(await track(v, site, { name: first, visitorToken: token }), 'an event while proven');
    const rotated = ok<{ secret: string }>(await staff(h, 'Cedar').call('sites.tracking.secret.rotate', {}), 'rotating the secret');
    const second = `Checkout ${tag()}`;
    ok(await track(v, site, { name: second, visitorToken: token }), 'an event after the rotation');
    const replay = await identify(v, site, { email: ada.email, signature: signOf(oldSecret, ada.email), visitorToken: token });
    ok(await identify(v, site, { email: ada.email, signature: signOf(rotated.secret, ada.email), visitorToken: token }), 'signed again with the new secret');
    const third = `Checkout ${tag()}`;
    ok(await track(v, site, { name: third, visitorToken: token }), 'an event once signed again');
    const state = async (name: string) => {
      const [row] = await eventRows(h, name);
      return { contactId: row?.contactId, verified: row?.unverified === false };
    };
    expect({ first: await state(first), second: await state(second), replay: replay.ok ? 'ok' : replay.error.code, third: await state(third), secretChanged: rotated.secret !== oldSecret }).toEqual({
      first: { contactId: ada.id, verified: true },
      second: { contactId: ada.id, verified: false },
      replay: 'forbidden',
      third: { contactId: ada.id, verified: true },
      secretChanged: true,
    });
  }, SLOW);
});

describe("an erased Contact's website events", () => {
  it('each row keeps no properties, Contact or device; their business events hold only trackedEventId, contactId, verified and at; events.get names no one; the device names no one after', async () => {
    const ada = await contact(h);
    const marker = `marker-${tag()}`;
    const signed = freshToken();
    const unsigned = freshToken();
    const v = visitorOf(h, acme);
    ok(await identify(v, acme, { email: ada.email, signature: signOf(await secretOf(h), ada.email), visitorToken: signed }), 'the signed identify');
    ok(await identify(v, acme, { email: ada.email, visitorToken: unsigned }), 'an identify with no signature on another device');
    const name = `Booked a demo ${tag()}`;
    ok(await track(v, acme, { name, properties: { note: `${marker} ${ada.email}`, seats: 3 }, visitorToken: signed }), 'an event of the proven device');
    ok(await track(v, acme, { name, properties: { note: marker }, visitorToken: unsigned, path: `/demo/${marker}` }), 'an event of the unproven one');
    const rows = await eventRows(h, name);
    const keysOf = async () => (await Promise.all(rows.map((r) => outboxOf(h, TRACKED, r.id)))).map((list) => list.map((d) => Object.keys(d).sort()));
    const sweep = async () =>
      (
        await h.pools.admin.query<{ n: string }>(
          `SELECT ((SELECT count(*) FROM outbox_events WHERE data::text LIKE $1 OR data::text LIKE $2) + (SELECT count(*) FROM activity_log_lines WHERE before::text LIKE $1 OR after::text LIKE $1))::text AS n`,
          [`%${marker}%`, `%${ada.email}%`],
        )
      ).rows[0]?.n;
    const atRecord = { keys: await keysOf(), sweep: await sweep() };
    ok(await staff(h).call('contacts.erase', { id: ada.id }), 'erasing Ada');
    const after = await eventRows(h, name);
    const reads = await Promise.all(after.map(async (r) => ok<Record<string, unknown>>(await staff(h).call('sites.tracking.events.get', { id: r.id }), 'reading the event')));
    const later = `After erasure ${tag()}`;
    ok(await track(v, acme, { name: later, visitorToken: signed }), 'the proven device again');
    const keys = [['at', 'contactId', 'trackedEventId', 'verified']];
    expect({
      atRecord,
      rows: after.map((r) => ({ properties: r.properties, contactId: r.contactId, device: r.device })),
      outbox: await keysOf(),
      reads: reads.map((r) => ({ contactId: r['contactId'], verified: r['verified'], properties: r['properties'], path: r['path'] })),
      devices: [await deviceOf(h, acme.subId, signed), await deviceOf(h, acme.subId, unsigned)],
      later: (await eventRows(h, later))[0]?.contactId ?? null,
      sweep: await sweep(),
    }).toEqual({
      atRecord: { keys: [keys, keys], sweep: '0' },
      rows: [
        { properties: null, contactId: null, device: null },
        { properties: null, contactId: null, device: null },
      ],
      outbox: [keys, keys],
      reads: [
        { contactId: null, verified: false, properties: null, path: '/pricing' },
        { contactId: null, verified: false, properties: null, path: `/demo/${marker}` },
      ],
      devices: [null, null],
      later: null,
      sweep: '0',
    });
  }, SLOW);
});

describe('a form proves a device', () => {
  it("a captured outside form sent with someone's email on a device makes that device's events hers and verified, with no secret: anyone can type an email into a form (the rule: only a signed identify or a form proves a device)", async () => {
    const ada = await contact(h);
    const formKey = `contact-${tag()}`;
    const v = visitorOf(h, acme);
    await v.call('sites.tracking.capture', { siteKey: acme.siteKey, pageUrl: `https://${acme.host}/contact`, formKey, fields: { 'your-email': freshEmail('first') } });
    ok(await staff(h).call('sites.tracking.forms.map', { formKey, mapping: { 'your-email': 'email' } }), 'mapping the form');
    const token = freshToken();
    const sent = ok<{ captured: boolean }>(await v.call('sites.tracking.capture', { siteKey: acme.siteKey, pageUrl: `https://${acme.host}/contact`, formKey, fields: { 'your-email': ada.email }, visitorToken: token }), "the form sent with Ada's email");
    const name = `After the form ${tag()}`;
    ok(await track(v, acme, { name, visitorToken: token }), 'an event of the device');
    const [row] = await eventRows(h, name);
    expect({ captured: sent.captured, contactId: row?.contactId, verified: row?.unverified === false }).toEqual({ captured: true, contactId: ada.id, verified: true });
  });
});

describe('white label', () => {
  it("the install code and the served /_ps/track.js carry no product name: the script loads from the Brand's own app host, never the sites domain", async () => {
    const brandId = h.world.subAccount('Acme').brandId;
    const { rows: hosts } = await h.pools.admin.query<{ host: string }>(
      "SELECT host FROM identity.hosts WHERE brand_id = $1 AND kind = 'app' AND removed_at IS NULL UNION SELECT neutral_host FROM brand_settings WHERE brand_id = $1 AND neutral_host IS NOT NULL",
      [brandId],
    );
    const brandHosts = hosts.map((r) => r.host);
    const read = ok<{ code: string }>(await staff(h).call('sites.tracking.get', {}), 'reading the install code');
    const src = /<script[^>]*\ssrc="([^"]+)"/.exec(read.code)?.[1] ?? '';
    const script = await h.fetch(src, { method: 'GET', headers: { referer: `https://${acme.host}/`, 'sec-fetch-dest': 'script' } });
    const body = await script.text();
    const key = /data-site-key="([^"]+)"/.exec(read.code)?.[1] ?? '';
    const api = await (await h.fetch(`${new URL(src).origin}/_ps/api?key=${encodeURIComponent(key)}`, { method: 'GET', headers: {} })).text();
    const named = (text: string) => (/mados|madops/i.exec(text) === null ? 'none' : text.slice(Math.max(0, (/mados|madops/i.exec(text)?.index ?? 0) - 60), (/mados|madops/i.exec(text)?.index ?? 0) + 60));
    expect({
      brandHost: brandHosts.includes(new URL(src).host),
      sitesDomain: new URL(src).host.endsWith('web.madops.localhost'),
      status: script.status,
      script: /javascript/.test(script.headers.get('content-type') ?? ''),
      inCode: named(read.code),
      inScript: named(body),
      inApi: named(api),
    }, `the Brand's hosts ${brandHosts.join(', ')}, the sites domain web.madops.localhost, the install code ${read.code}`).toEqual({ brandHost: true, sitesDomain: false, status: 200, script: true, inCode: 'none', inScript: 'none', inApi: 'none' });
  });
});

describe('another Sub-account or Account', () => {
  it("Birch's key on a host only Acme lists, and Acme's key on a host only Birch lists, are refused, keeping nothing in either", async () => {
    const birch = await outsideSite(h, 'Birch');
    const name = `Crossed ${tag()}`;
    const birchKeyOnAcme = await track(browser(h, { sub: 'Birch', page: acme.host }), { ...acme, siteKey: birch.siteKey, sub: 'Birch' }, { name });
    const acmeKeyOnBirch = await track(browser(h, { sub: 'Acme', page: birch.host }), { ...birch, siteKey: acme.siteKey, sub: 'Acme' }, { name });
    expect({ birchKeyOnAcme: birchKeyOnAcme.ok, acmeKeyOnBirch: acmeKeyOnBirch.ok, rows: (await eventRows(h, name)).length }).toEqual({ birchKeyOnAcme: false, acmeKeyOnBirch: false, rows: 0 });
  });

  it("the Sub-account comes from the key alone: a call naming Birch in its header with Acme's key keeps the event in Acme, and Birch's staff cannot read it", async () => {
    const name = `Header ${tag()}`;
    ok(await track(browser(h, { sub: 'Acme', page: acme.host, header: 'Birch' }), acme, { name }), "the event with Birch's header");
    const rows = await eventRows(h, name);
    const id = rows[0]?.id ?? '';
    const birchRead = await staff(h, 'Birch').call('sites.tracking.events.get', { id });
    const birchList = ok<{ events: { id: string }[] }>(await staff(h, 'Birch').call('sites.tracking.events.list', { name }), "Birch's events");
    expect({ subs: rows.map((r) => r.subId), birchRead: birchRead.ok ? 'read' : birchRead.error.code, birchList: birchList.events.map((e) => e.id) }).toEqual({ subs: [acme.subId], birchRead: 'not_found', birchList: [] });
  });

  it("Juniper's key reaches nothing on Harbor Digital's host, and works on its own Brand's", async () => {
    const juniper = await outsideSite(h, 'Juniper');
    const name = `Juniper ${tag()}`;
    const onHarbor = await track(browser(h, { sub: 'Juniper', page: juniper.host, brand: 'Harbor Digital', header: 'Acme' }), juniper, { name });
    const harborRows = (await eventRows(h, name)).length;
    const onOwn = await track(visitorOf(h, juniper), juniper, { name });
    expect({ onHarbor: onHarbor.ok, harborRows, onOwn: said(onOwn), subs: (await eventRows(h, name)).map((r) => r.subId) }).toEqual({ onHarbor: false, harborRows: 0, onOwn: 'ok', subs: [juniper.subId] });
  });

  it("an identify on Acme's key with an email only Birch holds names no one in Acme and nothing in Birch; a signature made with Birch's secret is refused", async () => {
    const birch = await outsideSite(h, 'Birch');
    const bea = await contact(h, 'Birch', 'Bea');
    const token = freshToken();
    const v = visitorOf(h, acme);
    ok(await identify(v, acme, { email: bea.email, visitorToken: token }), "the identify with Birch's email");
    const withBirchSecret = await identify(v, acme, { email: bea.email, signature: signOf(await secretOf(h, 'Birch'), bea.email), visitorToken: freshToken() });
    const name = `Cross ${tag()}`;
    ok(await track(v, acme, { name, visitorToken: token }), 'an event');
    expect({ acme: await deviceOf(h, acme.subId, token), birch: await deviceOf(h, birch.subId, token), event: (await eventRows(h, name))[0]?.contactId ?? null, birchSecret: withBirchSecret.ok ? 'ok' : withBirchSecret.error.code }).toEqual({
      acme: null,
      birch: null,
      event: null,
      birchSecret: 'forbidden',
    });
  });

  it("a visitor token proven in Acme names no one when it is reused on Birch's or Juniper's website", async () => {
    const birch = await outsideSite(h, 'Birch');
    const juniper = await outsideSite(h, 'Juniper');
    const ada = await contact(h);
    const token = freshToken();
    ok(await identify(visitorOf(h, acme), acme, { email: ada.email, signature: signOf(await secretOf(h), ada.email), visitorToken: token }), 'proven in Acme');
    const name = `Reused ${tag()}`;
    ok(await track(visitorOf(h, acme), acme, { name, visitorToken: token }), 'in Acme');
    ok(await track(visitorOf(h, birch), birch, { name, visitorToken: token }), 'on Birch');
    ok(await track(visitorOf(h, juniper), juniper, { name, visitorToken: token }), 'on Juniper');
    const rows = await eventRows(h, name);
    expect(rows.map((r) => [r.subId === acme.subId ? 'Acme' : r.subId === birch.subId ? 'Birch' : 'Juniper', r.contactId])).toEqual([
      ['Acme', ada.id],
      ['Birch', null],
      ['Juniper', null],
    ]);
  });

  it('a call from a page on a host the Sub-account does not list is refused', async () => {
    const name = `Elsewhere ${tag()}`;
    const got = await track(browser(h, { sub: 'Acme', page: 'evil.example' }), acme, { name });
    expect({ ok: got.ok, rows: (await eventRows(h, name)).length }).toEqual({ ok: false, rows: 0 });
  });
});
