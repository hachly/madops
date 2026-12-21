// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { appLink, fixPage, fixProblem, isAppPage } from '@mados/tools';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { boot, type Harness } from '../src/index.ts';
import { OWNER, asRole, code, ok, record, rest } from './attack-records.ts';

let h: Harness;
beforeAll(async () => {
  h = await boot({});
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});



async function attention(who: string, subAccount: string | null): Promise<{ id: string; kind: string; subAccountId: string | null; fix: { label: string; tool: string | null; input: unknown; url: string | null } }[]> {
  const listed = await rest(h, who, subAccount).call('needs-attention.list', subAccount === null ? { wholeAccount: true } : {});
  return ok<{ items: { id: string; kind: string; subAccountId: string | null; fix: { label: string; tool: string | null; input: unknown; url: string | null } }[] }>(listed, `${who} listing Needs attention`).items;
}

const toolOf = (name: string) => h.registry.get(name);

describe('Needs attention items raised end to end', () => {
  it("an erasure request's item names a change whose stored input its tool takes, and its button completes the request", async () => {
    const owner = rest(h, OWNER, 'Acme');
    const request = ok<{ id: string }>(await owner.call('erasure-requests.create', { contactId: await record(h), source: 'email' }), 'logging an erasure request');
    const item = (await attention(OWNER, 'Acme')).find((i) => i.kind === 'erasure-request' && i.id === `erasure:${request.id}`);
    expect(item?.fix.tool, JSON.stringify(item)).toBe('erasure-requests.complete');
    expect(fixProblem(item?.fix, toolOf)).toBeNull();
    expect(toolOf(item?.fix.tool ?? '')?.actionClass).not.toBe('read');
    const fixed = await owner.call(item?.fix.tool ?? '', item?.fix.input);
    expect(code(fixed), JSON.stringify(fixed)).toBe('ok');
    expect((await attention(OWNER, 'Acme')).some((i) => i.id === `erasure:${request.id}`)).toBe(false);
  }, 120_000);

  it("regression: an erasure request's item was shown to a Role with settings' manage-settings whose click was refused: Kim, with contacts' view and manage-settings, is not shown it", async () => {
    const request = ok<{ id: string }>(await rest(h, OWNER, 'Acme').call('erasure-requests.create', { contactId: await record(h), source: 'email' }), 'logging an erasure request');
    await asRole(h, 'Kim', { rights: { contacts: ['view'], settings: ['manage-settings'] } }, async () => {
      const item = (await attention('Kim', 'Acme')).find((i) => i.id === `erasure:${request.id}`);
      const clicked = item === undefined ? null : await rest(h, 'Kim', 'Acme').call(item.fix.tool ?? '', item.fix.input);
      expect({ shown: item !== undefined, clicked: clicked === null ? null : code(clicked) }, JSON.stringify(clicked)).toEqual({ shown: false, clicked: null });
    });
  }, 120_000);

  it("an expiring key's item opens the API keys settings of the place the key is in, a page of the app, in a Sub-account and at Account scope", async () => {
    const soon = new Date(h.clock.now() + 2 * 86_400_000).toISOString();
    const inAcme = ok<{ id: string }>(await rest(h, OWNER, 'Acme').call('keys.create', { name: 'expiring in Acme', kind: 'scoped', rights: { contacts: ['view'] }, expiresAt: soon }), 'a key in Acme');
    const atAccount = ok<{ id: string }>(await rest(h, OWNER, null).call('keys.create', { name: 'expiring at Account scope', kind: 'scoped', rights: { contacts: ['view'] }, expiresAt: soon }), 'a key at Account scope');
    const acme = h.world.subAccount('Acme').id;
    const urlOf = async (subAccount: string | null, id: string) => (await attention(OWNER, subAccount)).find((i) => i.id === `key:${id}`)?.fix.url ?? null;
    const urls = { acme: await urlOf('Acme', inAcme.id), account: await urlOf(null, atAccount.id) };
    expect(urls).toEqual({ acme: `/s/${acme}/settings/api-keys`, account: '/agency/settings/api-keys' });
    expect([urls.acme, urls.account].every((url) => url !== null && isAppPage(url))).toBe(true);
  }, 120_000);

  it('every item listed for the Owner, at Account scope over the whole Account and in Acme, has a fix the app can run as stored and opens a page of the app or an outside address', async () => {
    const wrong: string[] = [];
    for (const place of [null, 'Acme'] as const) {
      for (const item of await attention(OWNER, place)) {
        const problem = fixProblem(item.fix, toolOf);
        if (problem !== null) wrong.push(`${item.id}: ${problem}`);
        const url = item.fix.url;
        if (url !== null && !url.startsWith('https://') && !isAppPage(url)) wrong.push(`${item.id}: ${url} is no page`);
      }
    }
    expect(wrong).toEqual([]);
  }, 120_000);
});

describe('server links into the app', () => {
  it("are checked against the app's pages at their edges: a parameter is one part, a Sub-account's own page is no agency page, and the reverse", () => {
    const id = '0198a5e0-0000-7000-8000-000000000001';
    const pages = {
      parameter: isAppPage(`/s/${id}/contacts/${id}`),
      twoParameters: isAppPage(`/book/details/${id}/tok3n`),
      query: isAppPage(`/s/${id}/wallet?topUp=1`),
      hash: isAppPage(`/s/${id}/settings/channels#whatsapp`),
      trailingSlash: isAppPage(`/s/${id}/wallet/`),
      parameterSpanningSlashes: isAppPage(`/invoices/${id}/more`),
      extraPart: isAppPage(`/s/${id}/contacts/${id}/edit`),
      emptyParameter: isAppPage('/invoices/'),
      unknownModule: isAppPage(`/s/${id}/nowhere`),
      unknownSection: isAppPage(`/s/${id}/settings/nowhere`),
      subAccountPageAtAccountScope: isAppPage('/agency/settings/channels'),
      subAccountPage: isAppPage(fixPage(id, 'settings/channels')),
      agencyPage: isAppPage(fixPage(null, 'settings/relay')),
      agencyPageInASubAccount: isAppPage(`/s/${id}/settings/relay`),
      outsideAddress: isAppPage('https://example.com/s/x/wallet'),
    };
    expect(pages).toEqual({
      parameter: true,
      twoParameters: true,
      query: true,
      hash: true,
      trailingSlash: true,
      parameterSpanningSlashes: false,
      extraPart: false,
      emptyParameter: false,
      unknownModule: false,
      unknownSection: false,
      subAccountPageAtAccountScope: false,
      subAccountPage: true,
      agencyPage: true,
      agencyPageInASubAccount: false,
      outsideAddress: false,
    });
    expect(fixProblem({ label: 'Reconnect', tool: null, input: null, url: fixPage(null, 'settings/channels') }, toolOf)).toMatch(/no page of the web app/);
    expect(() => appLink('app.example', '/agency/settings/channels')).toThrow(/no page of the web app/);
    expect(appLink('app.example', fixPage(id, 'settings/channels'))).toBe(`https://app.example/s/${id}/settings/channels`);
  });

  it("an invitation email's link opens a page of the app", async () => {
    const email = `ui-contract-${Date.now().toString(36)}@example.com`;
    const mark = h.fakes.email.sent.length;
    ok(await rest(h, OWNER, 'Acme').call('users.invite', { email, role: { builtIn: 'user' } }), 'inviting someone');
    let mail = h.fakes.email.sent.slice(mark).filter((m) => m.to.includes(email));
    for (const end = Date.now() + 15_000; mail.length === 0 && Date.now() < end; mail = h.fakes.email.sent.slice(mark).filter((m) => m.to.includes(email))) await new Promise((resolve) => setTimeout(resolve, 100));
    const linked = mail.flatMap((m) => [...`${m.text ?? ''}\n${m.html ?? ''}`.matchAll(/https:\/\/[^\s"'<>]+/g)].map((x) => new URL(x[0].replace(/&amp;/g, '&'))));
    expect(linked.length, JSON.stringify(mail)).toBeGreaterThan(0);
    expect(linked.map((url) => ({ path: url.pathname, page: isAppPage(`${url.pathname}${url.search}`) }))).toEqual(linked.map((url) => ({ path: url.pathname, page: true })));
  }, 60_000);

  it("regression: a client invited to connect its social accounts is emailed a link to /social-invite/<token>, a page of the web app", async () => {
    const invited = ok<{ url: string }>(await rest(h, OWNER, 'Acme').call('social-accounts.invites.create', { email: `client-${Date.now().toString(36)}@example.com` }), 'inviting a client');
    const url = new URL(invited.url);
    expect({ path: url.pathname.replace(/[^/]+$/, '<token>'), page: isAppPage(url.pathname) }).toEqual({ path: '/social-invite/<token>', page: true });
  }, 60_000);

  it("regression: the help centre's address, as help-centre.get answers it, is /help/<slug> on the app host, a page of the web app", async () => {
    const centre = ok<{ url: string }>(await rest(h, OWNER, 'Acme').call('help-centre.get', {}), 'reading the help centre');
    const url = new URL(centre.url);
    expect({ path: url.pathname.replace(/[^/]+$/, '<slug>'), page: isAppPage(url.pathname) }).toEqual({ path: '/help/<slug>', page: true });
  }, 60_000);
});
