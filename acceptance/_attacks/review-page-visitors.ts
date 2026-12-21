// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash } from 'node:crypto';
import type { z } from '../../tests/src/zod.ts';
import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import type { Harness } from '../../tests/src/boot.ts';
import type { Driver, Outcome } from '../../tests/src/drivers.ts';
import * as C from '../contracts/contacts.ts';
import * as R from '../contracts/records.ts';
import { PageFeedback } from '../contracts/reputation-ai.ts';
import { PDF_BYTES, fetchBytes, png, upload } from '../media/helpers.ts';
import { ADMIN, BIRCH_ADMIN, LEE, M, OWNER, SAM, ask, asLacking, call, connectSite, done, ident, number, pageSlug, refused, requestSlug, rest, withRole } from '../reputation/helpers.ts';
import { OverviewGet } from '../reputation/support-a.ts';
import { LinkSettingsGet } from '../reputation/support-b.ts';

const CEDAR_ADMIN = 'Cedar Admin';
const KESTREL_OWNER = 'Owner of Kestrel';
const JUNIPER_OWNER = 'Owner of Juniper';
const PROFILE_READ = 'clients.public-profile.get';
const LOGO_LINK = 'media.files.public-link';
const MISSING = '0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b';

let n = 0;
const stamp = () => `${Date.now().toString(36)}${++n}`;
const said = (o: Outcome) => (o.ok ? 'ok' : `${o.error.code}: ${o.error.message}`);
const sha = (text: string) => createHash('sha256').update(text).digest('hex');

const visitorOn = (h: Harness, surface: 'rest' | 'cli' | 'mcp' = 'rest', brand = 'Harbor Digital', subAccount: string | null = 'Acme'): Driver => h.anonymous(brand, subAccount).driver(surface);

type Page = z.output<typeof M.PageGet.output>;
const pageOf = async (h: Harness, expect: Expect, who: string, place: string): Promise<Page> => expect.done<Page>(await rest(h, who, place).call(M.PageGet.name, {}), `reading ${place}'s review page`);

async function published(h: Harness, expect: Expect, who: string, place: string): Promise<Page> {
  const page = await pageOf(h, expect, who, place);
  if (page.status === 'published') return page;
  await done(expect, rest(h, who, place), M.PagePublish, {}, `publishing ${place}'s review page`);
  return pageOf(h, expect, who, place);
}

async function pageRow(h: Harness, place: string): Promise<{ id: string; status: string }> {
  const { rows } = await h.pools.admin.query<{ id: string; status: string }>('SELECT id, status FROM review_pages WHERE sub_account_id = $1', [h.world.subAccount(place).id]);
  const row = rows[0];
  if (!row) throw new Error(`${place} has no review page row`);
  return row;
}

async function pageLines(h: Harness, place: string): Promise<{ entry: string; before: Record<string, unknown> | null; after: Record<string, unknown> | null }[]> {
  const { id } = await pageRow(h, place);
  const { rows } = await h.pools.admin.query<{ entry: string; before: Record<string, unknown> | null; after: Record<string, unknown> | null }>(
    `SELECT l.entry_id AS entry, l.before, l.after FROM activity_log_lines l JOIN activity_log a ON a.account_id = l.account_id AND a.id = l.entry_id
      WHERE l.record_kind = 'review-page' AND l.record_id = $1 ORDER BY a.at, a.id`,
    [id],
  );
  return rows;
}

async function undo(h: Harness, expect: Expect, who: string, place: string, entryId: string, what: string): Promise<void> {
  expect.done(await rest(h, who, place).call('activity-log.undo', { entryId }), what);
}

const reviewLinkStep = async (h: Harness, expect: Expect, who: string, place: string) => (await done(expect, rest(h, who, place), OverviewGet, {}, `reading ${place}'s overview`)).steps.reviewLink;

async function setLogo(h: Harness, expect: Expect, place: string, logoFileId: string | null, what: string): Promise<void> {
  expect.done(await rest(h, OWNER, null).call('clients.update', { id: h.world.subAccount(place).id, logoFileId }), what);
}

function holdsNone(expect: Expect, answer: unknown, words: Record<string, string>, what: string): void {
  const text = JSON.stringify(answer);
  for (const [name, word] of Object.entries(words)) expect.ok(word !== '' && !text.includes(word), `${what}: the answer holds no ${name} (${word}); it was ${text.slice(0, 600)}`);
}

const checks: AttackChecks = {
  async 'a visitor sees the business: its name, logo and website alone'({ h, expect }) {
    const tag = stamp();
    const acme = { name: `Bayside Dental ${tag}`, website: `https://baysidedental.example/${tag}`, phone: '+12025550177', email: `front-desk-${tag}@baysidedental.example`, contactName: `Imogen Hart ${tag}`, street: `${tag} Harbour Row` };
    const birch = { name: `Birch Street Orthodontics ${tag}`, website: `https://birchortho.example/${tag}`, phone: '+12025550178' };
    const kestrel = { name: `Kestrel Smiles ${tag}`, website: `https://kestrelsmiles.example/${tag}` };
    const ids = { acme: h.world.subAccount('Acme').id, birch: h.world.subAccount('Birch').id, kestrel: h.world.subAccount('Kestrel').id };
    const owner = rest(h, OWNER, null);
    const was = {
      acme: expect.done<{ name: string }>(await owner.call('clients.get', { id: ids.acme }), "reading Acme's details").name,
      birch: expect.done<{ name: string }>(await owner.call('clients.get', { id: ids.birch }), "reading Birch's details").name,
      kestrel: expect.done<{ name: string }>(await rest(h, KESTREL_OWNER, null).call('clients.get', { id: ids.kestrel }), "reading Kestrel's details").name,
    };
    const acmeLogo = await upload(expect, rest(h, ADMIN), `logo-${tag}.png`, png(6, 3));
    const birchLogo = await upload(expect, rest(h, BIRCH_ADMIN, 'Birch'), `birch-logo-${tag}.png`, png(5, 3));
    expect.done(
      await owner.call('clients.update', {
        id: ids.acme,
        name: acme.name,
        website: acme.website,
        phone: acme.phone,
        email: acme.email,
        contactName: acme.contactName,
        address: { lines: [acme.street], city: 'Portland', region: 'OR', postalCode: '97201', country: 'US' },
        logoFileId: acmeLogo.id,
      }),
      "filling Acme's business profile",
    );
    expect.done(await owner.call('clients.update', { id: ids.birch, name: birch.name, website: birch.website, phone: birch.phone, logoFileId: birchLogo.id }), "filling Birch's business profile");
    expect.done(await rest(h, KESTREL_OWNER, null).call('clients.update', { id: ids.kestrel, name: kestrel.name, website: kestrel.website }), "filling Kestrel's business profile");
    try {
      const acmePage = await published(h, expect, ADMIN, 'Acme');
      const birchPage = await published(h, expect, BIRCH_ADMIN, 'Birch');
      const kestrelPage = await published(h, expect, KESTREL_OWNER, 'Kestrel');
      const juniperPage = await published(h, expect, JUNIPER_OWNER, 'Juniper');

      const opened = expect.done<Page>(await visitorOn(h).call(M.PageGet.name, { page: acmePage.slug }), "a visitor opening Acme's review page");
      expect.equal(Object.keys(opened.business ?? {}).sort(), ['logoUrl', 'name', 'website'], 'the business is its name, logo and website, nothing more');
      expect.equal({ name: opened.business.name, website: opened.business.website }, { name: acme.name, website: acme.website }, "the page names Acme's business and its website");
      expect.equal(opened.business.logoUrl, acmeLogo.publicUrl, "the page carries Acme's logo at its media library's public address");
      const logo = await fetchBytes(h, opened.business.logoUrl ?? '');
      expect.equal({ status: logo.response.status, same: logo.bytes.equals(png(6, 3)) }, { status: 200, same: true }, "the logo's address opens signed out and serves Acme's logo itself");
      holdsNone(expect, opened, { phone: acme.phone, email: acme.email, 'contact name': acme.contactName, address: acme.street, 'logo file id': acmeLogo.id }, "Acme's page");
      holdsNone(expect, opened, { "Birch's name": birch.name, "Birch's website": birch.website, "Birch's logo": birchLogo.id, "Birch's logo address": birchLogo.publicUrl, "Kestrel's name": kestrel.name }, "Acme's page");

      const crossed = expect.done<Page>(await visitorOn(h, 'rest', 'Harbor Digital', 'Acme').call(M.PageGet.name, { page: birchPage.slug }), "a visitor on Acme's session opening Birch's review page");
      expect.equal({ id: crossed.id, name: crossed.business.name, website: crossed.business.website }, { id: birchPage.id, name: birch.name, website: birch.website }, "the page and business are Birch's, the token's own");
      holdsNone(expect, crossed, { "Acme's name": acme.name, "Acme's website": acme.website, "Acme's phone": acme.phone, "Acme's logo": acmeLogo.id, "Acme's logo address": acmeLogo.publicUrl }, "Birch's page");
      const crossedBack = expect.done<Page>(await visitorOn(h, 'rest', 'Harbor Digital', 'Birch').call(M.PageGet.name, { page: acmePage.slug }), "a visitor on Birch's session opening Acme's review page");
      expect.equal({ id: crossedBack.id, name: crossedBack.business.name }, { id: acmePage.id, name: acme.name }, "the page and business are Acme's, the token's own");
      holdsNone(expect, crossedBack, { "Birch's name": birch.name, "Birch's website": birch.website }, "Acme's page opened from Birch's session");

      for (const [account, page, words] of [
        ['Kestrel', kestrelPage, { "Kestrel's name": kestrel.name, "Kestrel's website": kestrel.website }],
        ['Juniper', juniperPage, { "Juniper's page title": juniperPage.title, "Juniper's page id": juniperPage.id }],
      ] as const) {
        const out = await visitorOn(h).call(M.PageGet.name, { page: page.slug });
        expect.ok(!out.ok, `${account}'s page token on Harbor Digital's host is refused (${said(out)})`);
        holdsNone(expect, out, words, `${account}'s page token on Harbor Digital's host`);
      }
      const own = expect.done<Page>(await visitorOn(h, 'rest', 'Kestrel', 'Kestrel').call(M.PageGet.name, { page: kestrelPage.slug }), "a visitor opening Kestrel's page on its own host");
      expect.equal({ name: own.business.name, website: own.business.website }, { name: kestrel.name, website: kestrel.website }, "Kestrel's page names Kestrel's business");
      holdsNone(expect, own, { "Acme's name": acme.name, "Birch's name": birch.name, "Acme's logo address": acmeLogo.publicUrl, "Birch's logo address": birchLogo.publicUrl }, "Kestrel's page");
    } finally {
      await owner.call('clients.update', { id: ids.acme, name: was.acme, website: null, phone: null, email: null, contactName: null, logoFileId: null });
      await owner.call('clients.update', { id: ids.birch, name: was.birch, website: null, phone: null, logoFileId: null });
      await rest(h, KESTREL_OWNER, null).call('clients.update', { id: ids.kestrel, name: was.kestrel, website: null });
    }
  },

  async "the logo is only a live image of the Sub-account's own library"({ h, expect }) {
    const tag = stamp();
    const slug = (await published(h, expect, ADMIN, 'Acme')).slug;
    const open = async (what: string): Promise<Page> => expect.done<Page>(await visitorOn(h).call(M.PageGet.name, { page: slug }), what);
    const own = await upload(expect, rest(h, ADMIN), `front-desk-${tag}.png`, png(7, 3));
    const birch = await upload(expect, rest(h, BIRCH_ADMIN, 'Birch'), `birch-${tag}.png`, png(7, 4));
    const kestrel = await upload(expect, rest(h, KESTREL_OWNER, 'Kestrel'), `kestrel-${tag}.png`, png(7, 5));
    const pdf = await upload(expect, rest(h, ADMIN), `price-list-${tag}.pdf`, PDF_BYTES, 'application/pdf');
    const patient = await done(expect, rest(h, ADMIN), C.ContactCreate, { firstName: 'Nadia', lastName: `Okafor ${tag}`, email: ident(h, `nadia.${tag}@baysidedental.example`) }, 'a patient of Acme');
    const xray = await done(expect, rest(h, ADMIN), R.FileUpload, { recordId: patient.id, name: `xray-${tag}.png`, contentType: 'image/png', contentBase64: png(7, 6).toString('base64') }, "an image on the patient's Contact");
    const acme = h.world.subAccount('Acme');
    try {
      for (const name of [PROFILE_READ, LOGO_LINK]) {
        const tool = h.registry.get(name) as { nestedIn?: readonly string[]; principals?: readonly string[] } | undefined;
        expect.ok(tool !== undefined, `${name} is registered`);
        expect.equal([...(tool?.nestedIn ?? [])].sort(), name === PROFILE_READ ? ['payments.card-links.confirm', 'payments.card-links.page', 'payments.checkout-pages.get', 'payments.documents.open', 'payments.estimate-pages.get', 'payments.invoice-pages.get', 'payments.product-reviews.open', 'review-pages.get'] : ['clients.update', 'payments.card-links.confirm', 'payments.card-links.page', 'payments.checkout-pages.get', 'payments.documents.open', 'payments.estimate-pages.get', 'payments.invoice-pages.get', 'payments.product-reviews.open', 'review-pages.get'], `${name} has exactly its registered callers`);
      }
      await setLogo(h, expect, 'Acme', own.id, 'selecting the current business logo');
      const changed = await rest(h, OWNER, null).call('clients.update', { id: acme.id, logoFileId: pdf.id });
      refused(expect, changed, 'invalid_input', 'selecting the price list instead of an image');
      expect.equal((await open('reading the page after the mistaken selection')).business.logoUrl, own.publicUrl, 'the current image stays selected');
      for (const [what, id, words] of [
        ["Birch's image", birch.id, { "Birch's file id": birch.id, "Birch's file address": birch.publicUrl }],
        ["Kestrel's image (another Account)", kestrel.id, { "Kestrel's file id": kestrel.id, "Kestrel's file address": kestrel.publicUrl }],
        ["Acme's own PDF", pdf.id, { "the PDF's id": pdf.id, "the PDF's address": pdf.publicUrl }],
        ["an image on a Contact of Acme's", xray.id, { "the Contact file's id": xray.id }],
        ['an id that never existed', MISSING, { 'the id': MISSING }],
      ] as const) {
        const stored = await h.pools.admin.query(
          'UPDATE client_settings SET logo_file_id = $3 WHERE account_id = $1 AND sub_account_id = $2',
          [acme.accountId, acme.id, id],
        );
        expect.equal(stored.rowCount, 1, `loading Acme's previous choice of ${what}`);
        const page = await open(`a visitor opening Acme's page, its logo set to ${what}`);
        expect.equal(page.business.logoUrl, null, `with its logo set to ${what}, the page shows no logo`);
        holdsNone(expect, page, words, `Acme's page, its logo set to ${what}`);
      }

      await setLogo(h, expect, 'Acme', own.id, "Acme's logo set to its own image");
      const shown = (await open("a visitor opening Acme's page with its own logo")).business.logoUrl;
      expect.ok(typeof shown === 'string' && shown !== '', `its own image shows (${String(shown)})`);
      const served = await fetchBytes(h, shown ?? '');
      expect.equal({ status: served.response.status, same: served.bytes.equals(png(7, 3)) }, { status: 200, same: true }, 'and its address serves that image signed out');
      expect.done(await rest(h, ADMIN).call('media.files.delete', { ids: [own.id] }), 'moving the logo to the trash');
      const trashed = await open("a visitor opening Acme's page, its logo in the trash");
      expect.equal(trashed.business.logoUrl, null, 'a logo in the trash shows no logo');
      expect.equal((await fetchBytes(h, shown ?? '')).response.status, 404, "and the logo's address no longer serves it");
      expect.done(await rest(h, ADMIN).call('media.files.restore', { ids: [own.id] }), 'restoring the logo');
      expect.ok(typeof (await open("a visitor opening Acme's page, its logo restored")).business.logoUrl === 'string', 'restored, the logo shows again');
    } finally {
      await setLogo(h, expect, 'Acme', null, "clearing Acme's logo");
    }
  },

  async 'the business reads run only inside the review page'({ h, expect }) {
    const tag = stamp();
    const website = `https://baysidedental.example/${tag}`;
    const id = h.world.subAccount('Acme').id;
    const logo = await upload(expect, rest(h, ADMIN), `sign-${tag}.png`, png(8, 3));
    expect.done(await rest(h, OWNER, null).call('clients.update', { id, website, logoFileId: logo.id }), "Acme's website and logo");
    try {
      const slug = (await published(h, expect, ADMIN, 'Acme')).slug;
      const viaPage = async (d: Driver, what: string) => {
        const page = expect.done<Page>(await d.call(M.PageGet.name, {}), what);
        expect.equal({ website: page.business?.website, logo: typeof page.business?.logoUrl }, { website, logo: 'string' }, `${what}: the page carries the business`);
      };
      await viaPage(rest(h, ADMIN), "Acme's Admin reading the review page");
      await withRole(h, SAM, { rights: { reputation: ['view'] } }, () => viaPage(rest(h, SAM), 'Sam, with view in Reputation and nothing else, reading the review page'));
      await viaPage(h.assistant(SAM, { subAccount: 'Acme', tools: ['review-pages.get'] }).driver('mcp'), "an assistant on a Grant naming only review-pages.get reading the review page");

      const words = { website, 'logo file id': logo.id, 'logo address': logo.publicUrl };
      const staff: [string, Driver][] = [
        ['Sam over REST', rest(h, SAM)],
        ['Sam over the CLI', h.as(SAM, { subAccount: 'Acme' }).driver('cli')],
        ["Acme's Admin over REST", rest(h, ADMIN)],
        ["Acme's Admin over the CLI", h.as(ADMIN, { subAccount: 'Acme' }).driver('cli')],
        ['the Owner in Acme', rest(h, OWNER)],
        ['the Owner at Account scope', rest(h, OWNER, null)],
        ["Acme's Admin's assistant over MCP", h.assistant(ADMIN, { subAccount: 'Acme' }).driver('mcp')],
        ['an assistant on a Grant naming only the two reads', h.assistant(ADMIN, { subAccount: 'Acme', tools: [PROFILE_READ, LOGO_LINK] }).driver('mcp')],
      ];
      for (const [who, d] of staff) {
        for (const [name, input] of [
          [PROFILE_READ, {}],
          [LOGO_LINK, { id: logo.id }],
        ] as const) {
          const out = await d.call(name, input);
          refused(expect, out, 'not_found', `${who} calling ${name} directly`);
          holdsNone(expect, out, words, `${who} calling ${name} directly`);
        }
      }
      for (const surface of ['rest', 'cli', 'mcp'] as const) {
        for (const [name, input] of [
          [PROFILE_READ, {}],
          [PROFILE_READ, { page: slug }],
          [LOGO_LINK, { id: logo.id }],
          [LOGO_LINK, { id: logo.id, page: slug }],
        ] as const) {
          const out = await visitorOn(h, surface).call(name, input);
          expect.ok(!out.ok, `a visitor over ${surface} calling ${name} with ${JSON.stringify(input)} is refused (${said(out)})`);
          holdsNone(expect, out, words, `a visitor over ${surface} calling ${name}`);
        }
      }
    } finally {
      await rest(h, OWNER, null).call('clients.update', { id, website: null, logoFileId: null });
    }
  },

  async 'a draft is not found to a visitor through any of the three visitor tools'({ h, expect }) {
    const tag = stamp();
    await number(h, expect);
    const site = await connectSite(h, expect, { name: `Bayside on Fake Reviews ${tag}` });
    const title = `How was your visit to Bayside, ${tag}?`;
    await done(expect, rest(h, ADMIN), M.PageUpdate, { title, intro: `Tell us about your cleaning (${tag}).`, feedback: true }, 'the review page, taking feedback');
    const patient = await done(expect, rest(h, ADMIN), C.ContactCreate, { firstName: 'Tomas', lastName: `Reyes ${tag}`, phone: ident(h, `+1202555${String(1000 + (n % 9000)).padStart(4, '0')}`) }, 'a patient of Acme');
    const sent = await ask(h, expect, patient.id);
    const link = sent.request?.link ?? '';
    const page = pageSlug(link);
    const request = requestSlug(link);
    const before = await pageOf(h, expect, ADMIN, 'Acme');
    if (before.status === 'published') await done(expect, rest(h, ADMIN), M.PageUnpublish, {}, 'unpublishing the review page');
    try {
      expect.equal((await pageRow(h, 'Acme')).status, 'draft', 'the review page is a draft in the database');
      for (const who of [ADMIN, SAM]) expect.equal((await pageOf(h, expect, who, 'Acme')).status, 'draft', `${who} still reads the draft`);
      const page0 = await pageOf(h, expect, ADMIN, 'Acme');
      const words = { title, intro: page0.intro, 'site name': site.source.name, 'review link': site.source.reviewUrl, 'page id': page0.id };
      const typed = `walk-in.${tag}@baysidedental.example`;
      const messages: Record<string, string> = {};
      for (const surface of ['rest', 'cli', 'mcp'] as const) {
        const d = visitorOn(h, surface);
        const tried: [string, Outcome][] = [
          ['opening the page', await d.call(M.PageGet.name, { page })],
          ["opening the page with the request's link", await d.call(M.PageGet.name, { page, request })],
          ['picking a site', await d.call(M.PageClick.name, { page, sourceId: site.source.id })],
          ["picking a site with the request's link", await d.call(M.PageClick.name, { page, request, sourceId: site.source.id })],
          ["sending feedback with the request's link", await d.call(PageFeedback.name, { page, request, body: `The hygienist was rushed (${tag} ${surface}).`, rating: 2 })],
          ['sending feedback as a walk-in', await d.call(PageFeedback.name, { page, body: `Nobody answered the phone (${tag} ${surface}).`, rating: 1, name: 'Walk In', email: typed })],
        ];
        for (const [what, out] of tried) {
          const where = `a visitor over ${surface} ${what} on the draft`;
          expect.ok(!out.ok, `${where} is refused (${said(out)})`);
          if (surface !== 'mcp') {
            refused(expect, out, 'not_found', where);
            if (!out.ok) messages[`${surface} ${what}`] = out.error.message;
          }
          holdsNone(expect, out, words, where);
        }
      }
      expect.equal(new Set(Object.values(messages)).size, 1, `each visitor tool answers the draft with the same not found: ${JSON.stringify(messages)}`);
      const mine = (await done(expect, rest(h, SAM), M.RequestList, { contactId: patient.id }, "the patient's requests")).requests.find((r) => r.id === sent.request?.id);
      expect.equal({ clickedAt: mine?.clickedAt ?? null, clickedSourceId: mine?.clickedSourceId ?? null }, { clickedAt: null, clickedSourceId: null }, 'no pick is recorded on the request');
      await h.engine?.settle();
      const acme = h.world.subAccount('Acme').id;
      const bodies = ['rest', 'cli', 'mcp'].flatMap((s) => [`The hygienist was rushed (${tag} ${s}).`, `Nobody answered the phone (${tag} ${s}).`]);
      const kept = (await h.pools.admin.query<{ n: number }>('SELECT count(*)::int AS n FROM review_feedback WHERE sub_account_id = $1 AND (body_sha256 = ANY ($2::text[]) OR contact_id = $3)', [acme, bodies.map(sha), patient.id])).rows[0]?.n;
      expect.equal(kept, 0, 'no feedback is kept');
      const contacts = (await h.pools.admin.query<{ n: number }>('SELECT count(*)::int AS n FROM contacts WHERE email = $1', [typed])).rows[0]?.n;
      expect.equal(contacts, 0, 'no Contact is made for the email typed');
      const messaged = (await h.pools.admin.query<{ n: number }>('SELECT count(*)::int AS n FROM messages WHERE sub_account_id = $1 AND body LIKE $2', [acme, `%${tag}%`])).rows[0]?.n;
      expect.equal(messaged, 0, 'no message holds the words');
    } finally {
      await done(expect, rest(h, ADMIN), M.PagePublish, {}, 'publishing the review page again');
    }
    const opened = expect.done<Page>(await visitorOn(h).call(M.PageGet.name, { page, request }), 'a visitor opening the page published again');
    expect.equal(opened.title, title, 'the page opens');
    const picked = expect.done<{ recorded: boolean }>(await visitorOn(h).call(M.PageClick.name, { page, request, sourceId: site.source.id }), 'picking a site on the page published again');
    expect.equal(picked.recorded, true, 'the pick is recorded on the request');
    expect.done(await visitorOn(h).call(PageFeedback.name, { page, request, body: `Better this time (${tag}).`, rating: 4 }), 'sending feedback on the page published again');
  },

  async 'review-pages.unpublish: who may, and its undo'({ h, expect }) {
    expect.ok(h.registry.get('review-pages.unpublish') !== undefined, 'review-pages.unpublish is registered');
    const acme = await published(h, expect, ADMIN, 'Acme');
    for (const place of ['Birch', 'Cedar']) await published(h, expect, `${place} Admin`, place);
    const opens = async (what: string) => expect.done<Page>(await visitorOn(h).call(M.PageGet.name, { page: acme.slug }), what);
    const allPublished = async (what: string) => {
      for (const place of ['Acme', 'Birch', 'Cedar']) expect.equal((await pageRow(h, place)).status, 'published', `${what}: ${place}'s review page is still published`);
      await opens(`${what}: a visitor still opens Acme's page`);
    };

    await asLacking(h, 'reputation', ['edit'], async (d) => refused(expect, await call(d, M.PageUnpublish, {}), 'forbidden', 'Sam, without edit in Reputation, unpublishing'));
    await allPublished('after a Role without edit tried');
    const lee = await rest(h, LEE, 'Acme').call(M.PageUnpublish.name, {});
    expect.ok(!lee.ok, `Lee, who does not reach Acme, is refused (${said(lee)})`);
    await allPublished('after Lee tried');
    for (const surface of ['rest', 'cli', 'mcp'] as const) {
      for (const input of [{}, { page: acme.slug }]) {
        const out = await visitorOn(h, surface).call(M.PageUnpublish.name, input);
        expect.ok(!out.ok, `a visitor over ${surface} unpublishing with ${JSON.stringify(input)} is refused (${said(out)})`);
      }
    }
    await allPublished('after visitors tried');
    const narrow = await h.assistant(ADMIN, { subAccount: 'Acme', tools: ['review-pages.get', 'review-pages.publish'] }).driver('mcp').call(M.PageUnpublish.name, {});
    expect.ok(!narrow.ok, `an assistant whose Grant leaves unpublish out is refused (${said(narrow)})`);
    const atAccount = await rest(h, OWNER, null).call(M.PageUnpublish.name, {});
    expect.ok(!atAccount.ok, `the Owner at Account scope is refused (${said(atAccount)})`);
    await allPublished('after the narrow assistant and the Owner at Account scope tried');

    const birch = await done(expect, rest(h, BIRCH_ADMIN, 'Birch'), M.PageUnpublish, {}, "Birch's Admin unpublishing Birch's page");
    expect.equal([birch.status, (await pageRow(h, 'Birch')).status, (await pageRow(h, 'Acme')).status], ['draft', 'draft', 'published'], "Birch's page alone is unpublished");
    await opens("a visitor opening Acme's page while Birch's is a draft");
    await done(expect, rest(h, BIRCH_ADMIN, 'Birch'), M.PagePublish, {}, "publishing Birch's page again");

    const lines = (await pageLines(h, 'Acme')).length;
    await done(expect, rest(h, ADMIN), M.PageUnpublish, {}, "Acme's Admin unpublishing");
    const logged = await pageLines(h, 'Acme');
    expect.equal(logged.length, lines + 1, 'the unpublish is one Activity log line');
    const again = await done(expect, rest(h, ADMIN), M.PageUnpublish, {}, 'unpublishing the draft again');
    expect.equal([again.status, (await pageLines(h, 'Acme')).length], ['draft', lines + 1], 'unpublishing a draft is kept, with nothing logged');
    refused(expect, await visitorOn(h).call(M.PageGet.name, { page: acme.slug }), 'not_found', "a visitor opening Acme's unpublished page");
    await undo(h, expect, ADMIN, 'Acme', logged.at(-1)?.entry ?? MISSING, 'undoing the unpublish');
    expect.equal((await pageRow(h, 'Acme')).status, 'published', 'the undo publishes the page again');
    await opens("a visitor opening Acme's page after the undo");

    await done(expect, rest(h, ADMIN), M.PageUnpublish, {}, 'unpublishing once more');
    await done(expect, rest(h, ADMIN), M.PagePublish, {}, 'publishing it');
    await undo(h, expect, ADMIN, 'Acme', (await pageLines(h, 'Acme')).at(-1)?.entry ?? MISSING, 'undoing the publish');
    expect.equal((await pageRow(h, 'Acme')).status, 'draft', 'the undo of a publish takes the page down');
    refused(expect, await visitorOn(h).call(M.PageGet.name, { page: acme.slug }), 'not_found', "a visitor opening Acme's page after the publish was undone");
    await done(expect, rest(h, ADMIN), M.PagePublish, {}, 'publishing Acme’s page again');
  },

  async 'the review link step ticks on a change of the content, never on publishing'({ h, expect }) {
    const tag = stamp();
    await connectSite(h, expect, { who: CEDAR_ADMIN, subAccount: 'Cedar', name: `Cedar on Fake Reviews ${tag}` });
    expect.equal((await done(expect, rest(h, CEDAR_ADMIN, 'Cedar'), LinkSettingsGet, {}, "reading Cedar's review link choices")).customLink, null, 'Cedar has no custom link');
    const step = (what: string) => reviewLinkStep(h, expect, CEDAR_ADMIN, 'Cedar').then((ticked) => expect.equal(ticked, false, `${what}: Cedar's review link step is still open`));
    await step('to start with');
    await done(expect, rest(h, CEDAR_ADMIN, 'Cedar'), M.PagePublish, {}, "publishing Cedar's review page");
    await step('published');
    for (let i = 0; i < 3; i++) {
      await done(expect, rest(h, CEDAR_ADMIN, 'Cedar'), M.PageUnpublish, {}, `unpublishing Cedar's review page (${i + 1})`);
      await step(`unpublished (${i + 1})`);
      await done(expect, rest(h, CEDAR_ADMIN, 'Cedar'), M.PagePublish, {}, `publishing it again (${i + 1})`);
      await step(`published again (${i + 1})`);
    }
    await done(expect, rest(h, CEDAR_ADMIN, 'Cedar'), M.PageUnpublish, {}, 'unpublishing once more');
    await undo(h, expect, CEDAR_ADMIN, 'Cedar', (await pageLines(h, 'Cedar')).at(-1)?.entry ?? MISSING, 'undoing the unpublish');
    await step('after the unpublish was undone');
    await done(expect, rest(h, CEDAR_ADMIN, 'Cedar'), M.PageUnpublish, {}, 'unpublishing');
    await done(expect, rest(h, CEDAR_ADMIN, 'Cedar'), M.PagePublish, {}, 'publishing');
    await undo(h, expect, CEDAR_ADMIN, 'Cedar', (await pageLines(h, 'Cedar')).at(-1)?.entry ?? MISSING, 'undoing the publish');
    await step('after the publish was undone');
    await done(expect, rest(h, CEDAR_ADMIN, 'Cedar'), M.PagePublish, {}, "publishing Cedar's page again");
    const cedar = await pageOf(h, expect, CEDAR_ADMIN, 'Cedar');
    await done(expect, rest(h, CEDAR_ADMIN, 'Cedar'), M.PageUpdate, { title: cedar.title, feedback: cedar.feedback }, 'asking for the title and feedback form it already has');
    await step('after a change that changes nothing');

    const birch = await pageOf(h, expect, BIRCH_ADMIN, 'Birch');
    await done(expect, rest(h, BIRCH_ADMIN, 'Birch'), M.PageUpdate, { title: `Thanks for visiting Birch (${tag})` }, "Birch changing its page's title");
    expect.equal(await reviewLinkStep(h, expect, BIRCH_ADMIN, 'Birch'), true, "Birch's review link step ticks on its title's change");
    await step("after Birch changed its own page's title");
    await done(expect, rest(h, BIRCH_ADMIN, 'Birch'), M.PageUpdate, { title: birch.title }, "Birch's title back");

    await done(expect, rest(h, CEDAR_ADMIN, 'Cedar'), M.PageUpdate, { intro: `We read every word (${tag}).` }, "Cedar changing its page's words");
    expect.equal(await reviewLinkStep(h, expect, CEDAR_ADMIN, 'Cedar'), true, "Cedar's review link step ticks once its page's words changed");
  },
};

export default checks;
