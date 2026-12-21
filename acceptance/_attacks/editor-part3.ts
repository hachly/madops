// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { crc32, deflateSync } from 'node:zlib';
import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { Harness } from '../../tests/src/boot.ts';
import type { Driver, Outcome } from '../../tests/src/drivers.ts';
import { ACTIONS, lacking } from '../_support/platform.ts';
import { withRole } from '../_support/steps.ts';
import { appPage, openInEditor, shows, until, words } from '../sites/editor-browser.spec.ts';
import {
  ADMIN, KIM, S, VIEW_ONLY, acmeHome, addPage, addressOf, c, done, editorDriver, firstPage, getProject, heading, open, openEditor, project, publish, rest, savePage, section, text, web, type Component, type Project,
} from '../sites/helpers.ts';

export type Frame = ReturnType<BrowserPage['frameLocator']>;

export function png(w: number, h: number, [r, g, b]: [number, number, number]): Buffer {
  const row = Buffer.alloc(1 + w * 3);
  for (let x = 0; x < w; x++) row.set([r, g, b], 1 + x * 3);
  const raw = Buffer.concat(Array.from({ length: h }, () => row));
  const chunk = (type: string, data: Buffer) => {
    const len = Buffer.alloc(4);
    len.writeUInt32BE(data.length);
    const typed = Buffer.concat([Buffer.from(type, 'latin1'), data]);
    const crc = Buffer.alloc(4);
    crc.writeUInt32BE(crc32(typed) >>> 0);
    return Buffer.concat([len, typed, crc]);
  };
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0);
  ihdr.writeUInt32BE(h, 4);
  ihdr.set([8, 2, 0, 0, 0], 8);
  return Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), chunk('IHDR', ihdr), chunk('IDAT', deflateSync(raw)), chunk('IEND', Buffer.alloc(0))]);
}

const brief = (o: Outcome) => JSON.stringify(o).slice(0, 400);

async function ok<T>(expect: Expect, outcome: Outcome, what: string): Promise<T> {
  expect.ok(outcome.ok, `${what} (${brief(outcome)})`);
  if (!outcome.ok) throw new Error(`${what} failed: ${brief(outcome)}`);
  return outcome.data as T;
}

interface Picture {
  id: string;
  name: string;
  url: string;
}

export async function libraryPicture(h: Harness, expect: Expect, name: string, colour: [number, number, number], size: [number, number] = [480, 320]): Promise<Picture> {
  const made = await ok<{ id: string; name: string; publicUrl: string }>(
    expect,
    await rest(h, ADMIN).call('media.files.upload', { name, contentType: 'image/png', contentBase64: png(size[0], size[1], colour).toString('base64') }),
    `the Admin uploads ${name} to the media library`,
  );
  return { id: made.id, name: made.name, url: made.publicUrl };
}

async function editorPictures(expect: Expect, token: Driver, projectId: string, what: string): Promise<Picture[]> {
  return (await ok<{ pictures: Picture[] }>(expect, await token.call('sites.editor.media', { projectId }), what)).pictures;
}

async function libraryNames(h: Harness, expect: Expect, query: string): Promise<{ name: string; publicUrl: string }[]> {
  return (await ok<{ files: { name: string; publicUrl: string }[] }>(expect, await rest(h, ADMIN).call('media.files.search', { query }), `the Admin searching the media library for ${query}`)).files;
}

export async function documentOf(h: Harness, expect: Expect, site: Project, pageId = firstPage(site).id): Promise<{ body: Component[] }> {
  const p = await getProject(h, expect, site.id, ADMIN);
  return (p.pages.find((x) => x.id === pageId)?.document ?? { body: [] }) as { body: Component[] };
}

async function pageJson(h: Harness, expect: Expect, site: Project, pageId: string): Promise<{ version: number; path: string; json: { body: Component[] } & Record<string, unknown> }> {
  const read = await done(expect, rest(h, ADMIN), S.FilesRead, { projectId: site.id }, `reading the files of '${site.name}'`);
  const file = read.files.find((f) => f.path === `pages/${pageId}.json`);
  if (!file) throw new Error(`no pages/${pageId}.json in ${read.files.map((f) => f.path).join(', ')}`);
  return { version: read.version, path: file.path, json: JSON.parse(file.content) as { body: Component[] } & Record<string, unknown> };
}

export const propsOf = (node: Component | undefined): Record<string, unknown> => (node?.props ?? {}) as Record<string, unknown>;

async function livePage(h: Harness, p: Project & { live: NonNullable<Project['live']> }, path = '/'): Promise<string> {
  const shown = await open(h, addressOf(p, path));
  if (shown.status !== 200) throw new Error(`${addressOf(p, path)} answered ${shown.status}: ${shown.body.slice(0, 200)}`);
  return shown.body;
}

function ruleOf(html: string, words: string): { cls: string; rule: string } | null {
  const at = html.indexOf(words);
  if (at < 0) return null;
  const before = html.slice(0, at);
  const classes = [...before.matchAll(/class="([^"]*)"/g)].map((m) => m[1] ?? '').reverse();
  for (const list of classes.slice(0, 4)) {
    const cls = list.split(/\s+/).find((x) => /^ps-n\d+$/.test(x));
    if (!cls) continue;
    const rule = new RegExp(`\\.${cls}\\{([^}]*)\\}`).exec(html)?.[1];
    if (rule) return { cls, rule };
  }
  return null;
}

export const HEADLINE = 'Gentle dentistry in Bayside';
export const SUB = 'Check-ups, cleaning and whitening for the whole family.';
export const BOOK = 'Book a check-up';
export const ALT = 'The Bayside Dental waiting room';
export const TEAM = 'Meet the team';
export const TEAM_LINE = 'Dr Maya Patel and her team have looked after Bayside smiles since 2009.';

export const hero = (image: string, extra: Record<string, unknown> = {}) =>
  c('hero', { headline: HEADLINE, subheadline: SUB, buttonText: BOOK, buttonHref: '/book', image, imageAlt: ALT, layout: 'split', ...extra });

export async function baysideSite(h: Harness, expect: Expect, picture: string, kind: 'website' | 'funnel' = 'website'): Promise<Project> {
  const site = await project(h, expect, kind, kind === 'funnel' ? 'Bayside Dental new patients' : 'Bayside Dental', { who: ADMIN });
  await savePage(h, expect, site, firstPage(site).id, { ...(kind === 'funnel' ? { name: 'Welcome', path: '/welcome' } : {}), document: web([hero(picture), section(heading(TEAM), text(TEAM_LINE))]) }, ADMIN);
  await addPage(h, expect, site, 'Book a visit', '/book', [section(heading('Book a visit'))], undefined, ADMIN);
  return getProject(h, expect, site.id, ADMIN);
}

export async function inEditor(h: Harness, expect: Expect, site: Project) {
  const { page, at, calls } = await appPage(h, ADMIN);
  const { editor, status } = await openInEditor(expect, page, at, site, h);
  expect.equal(status, 'Saved', `the editor has read the page (it shows: ${await words(editor)})`);
  const canvas = editor.frameLocator('#preview-frame');
  expect.ok(await shows(canvas.getByRole('heading', { name: HEADLINE }).or(canvas.getByRole('heading', { name: TEAM })).first(), 30_000), `the canvas shows the page (the canvas shows: ${await words(canvas)})`);
  return { page, at, calls, editor, canvas };
}

export const panel = (editor: Frame) => editor.locator('.ed-right');
export const panelHead = async (editor: Frame) => ((await panel(editor).locator('.ed-panel-head').innerText({ timeout: 3_000 }).catch(() => '')) ?? '').replace(/\s+/g, ' ').trim();
export const fieldNamed = (editor: Frame, name: string) => panel(editor).locator(`input[name="${name}"], textarea[name="${name}"]`);
const visibleCount = async (l: ReturnType<Frame['locator']>) => {
  let n = 0;
  for (let i = 0; i < (await l.count()); i++) if (await l.nth(i).isVisible()) n++;
  return n;
};

export async function selectPart(canvas: Frame, selector: string, index = 0): Promise<void> {
  await canvas.locator(selector).nth(index).click({ position: { x: 4, y: 4 }, force: true });
}

export const statusOf = (page: BrowserPage) => page.locator('[data-testid="editor-status"]');
export async function settledSaved(page: BrowserPage, ms = 15_000): Promise<string> {
  let said = '';
  await until(async () => {
    said = ((await statusOf(page).innerText().catch(() => '')) ?? '').trim();
    return said === 'Saved';
  }, ms);
  return said;
}

async function savedHref(h: Harness, expect: Expect, site: Project): Promise<unknown> {
  const file = await pageJson(h, expect, site, firstPage(site).id);
  return propsOf(file.json.body[0])['buttonHref'];
}


export async function shapeOf(h: Harness, expect: Expect, site: Project): Promise<string[]> {
  return (await documentOf(h, expect, site)).body.map((n) => `${n.type}[${(n.children ?? []).map((k) => k.type).join(',')}]`);
}

export async function openAdd(expect: Expect, editor: Frame) {
  await editor.getByRole('button', { name: 'Add elements' }).click();
  const search = editor.locator('.ed-search');
  expect.ok(await shows(search, 10_000), `the Add panel opens (the editor shows: ${await words(editor)})`);
  return search;
}

async function drawerIn(h: Harness, expect: Expect, site: Project) {
  const { page, editor } = await inEditor(h, expect, await getProject(h, expect, site.id, ADMIN));
  const HOME = firstPage(site).name;
  const names = async () => (await getProject(h, expect, site.id, ADMIN)).pages.map((p) => p.name);
  const drawer = page.locator('[data-testid="editor-pages"]');
  const rows = drawer.locator('[data-testid="editor-page-row"]');
  const openDrawer = async () => {
    if (!(await drawer.isVisible().catch(() => false))) await page.locator('[data-testid="editor-pages-open"]').click();
    expect.ok(await shows(drawer, 10_000), `the Pages drawer opens (the page shows: ${(await words(page)).slice(0, 300)})`);
  };
  const row = (name: string) => rows.filter({ hasText: name }).first();
  const settle = async (want: string[], what: string) => {
    const got = await until(async () => JSON.stringify(await names()) === JSON.stringify(want), 15_000);
    expect.ok(got, `${what}: the pages read ${JSON.stringify(want)} (they read ${JSON.stringify(await names())})`);
    await until(async () => (await rows.count()) === want.length || !(await drawer.isVisible()), 10_000);
    await page.waitForTimeout(800);
  };
  return { page, editor, HOME, names, drawer, rows, openDrawer, row, settle };
}

const checks: AttackChecks = {
  async "a part's look saves through sites.pages.update and sites.files.write and the published page draws it as a class rule"({ h, expect }) {
    const site = await acmeHome(h, expect, { who: ADMIN });
    const pageId = firstPage(site).id;
    const look = { padding: [4, 8, 12, 16], margin: [0, 0, 24, 0], border: { width: 2, style: 'dashed', colour: '#0e7c66' }, radius: 12, lineHeight: 1.6 };
    const updated = await rest(h, ADMIN).call('sites.pages.update', { projectId: site.id, pageId, expectedVersion: site.version, document: web([section(heading(HEADLINE, { look }), text(SUB))]) });
    await ok(expect, updated, 'sites.pages.update saves a heading with its look');
    const file = await pageJson(h, expect, site, pageId);
    expect.equal(propsOf(file.json.body[0]?.children?.[0])['look'], look, 'the page file keeps the look as sent');
    const tokenLook = { padding: [40, 24, 40, 24], border: { width: 1, style: 'solid', colour: { token: 'colour.primary' } }, radius: 0 };
    const body = file.json.body.map((n, i) => (i === 0 ? { ...n, props: { ...propsOf(n), look: tokenLook } } : n));
    const written = await rest(h, ADMIN).call('sites.files.write', { projectId: site.id, expectedVersion: file.version, files: [{ path: file.path, content: JSON.stringify({ ...file.json, body }) }] });
    await ok(expect, written, 'sites.files.write saves the section with a token border');
    const live = await publish(h, expect, await getProject(h, expect, site.id, ADMIN), ADMIN);
    const html = await livePage(h, live);
    const own = ruleOf(html, HEADLINE);
    expect.ok(own !== null, `the published heading carries a class with a rule of its own (the page: ${html.slice(0, 300)})`);
    const rule = own?.rule ?? '';
    for (const want of ['padding:4px 8px 12px 16px !important', 'margin:0px 0px 24px 0px !important', 'border:2px dashed #0e7c66 !important', 'border-radius:12px !important', 'line-height:1.6 !important']) {
      expect.ok(rule.includes(want), `the heading's rule holds ${want} (its rule: ${rule})`);
    }
    const all = [...html.matchAll(/\.ps-n\d+\{([^}]*)\}/g)].map((m) => m[1] ?? '');
    expect.ok(
      all.some((r) => r.includes('padding:40px 24px 40px 24px !important') && r.includes('border:1px solid var(--colour-primary) !important') && r.includes('border-radius:0px !important')),
      `the section's rule holds its padding and a border in the Site's main colour (the rules: ${JSON.stringify(all)})`,
    );
  },

  async 'a bad look is refused at <part>.props.look, through sites.pages.update and sites.files.write'({ h, expect }) {
    const site = await acmeHome(h, expect, { who: ADMIN });
    const pageId = firstPage(site).id;
    const bad: [string, unknown][] = [
      ['five sides', { padding: [1, 2, 3, 4, 5] }],
      ['padding 500', { padding: [500, 0, 0, 0] }],
      ['margin 401', { margin: [0, 0, 401, 0] }],
      ["style 'groove'", { border: { width: 1, style: 'groove' } }],
      ["colour 'red'", { border: { width: 1, style: 'solid', colour: 'red' } }],
      ['url() in colour', { border: { width: 1, style: 'solid', colour: 'url(https://attacker.example/x.png)' } }],
      ['a token that is no colour token', { border: { width: 1, style: 'solid', colour: { token: 'font.body;background:url(x)' } } }],
      ['border width 21', { border: { width: 21, style: 'solid' } }],
      ['lineHeight 9', { lineHeight: 9 }],
      ['radius as words', { radius: '12px' }],
      ['an unknown key', { shadow: '0 2px 8px #0003' }],
      ['a list', [1, 2, 3, 4]],
      ['padding as words', { padding: ['1px', '2px', '3px', '4px'] }],
    ];
    const file = await pageJson(h, expect, site, pageId);
    for (const [name, look] of bad) {
      const doc = web([section(heading(HEADLINE, { look }))]);
      const updated = await rest(h, ADMIN).call('sites.pages.update', { projectId: site.id, pageId, expectedVersion: file.version, document: doc });
      const paths = updated.ok ? [] : (updated.error.fields ?? []).map((f) => f.path);
      expect.ok(!updated.ok && paths.some((p) => /\.props\.look$/.test(p)), `sites.pages.update refuses a look with ${name} at <part>.props.look (${brief(updated)})`);
      const written = await rest(h, ADMIN).call('sites.files.write', { projectId: site.id, expectedVersion: file.version, files: [{ path: file.path, content: JSON.stringify({ ...file.json, body: doc.body }) }] });
      const wPaths = written.ok ? [] : (written.error.fields ?? []).map((f) => `${f.path} ${f.message}`);
      expect.ok(!written.ok && wPaths.some((p) => /look/.test(p)), `sites.files.write refuses a look with ${name}, naming the look (${brief(written)})`);
    }
    const after = await pageJson(h, expect, site, pageId);
    expect.equal(after.version, file.version, 'nothing was saved');
  },

  async "the editor's upload puts a picture in the media library and answers its public address, which the library lists and serves"({ h, expect }) {
    const site = await acmeHome(h, expect, { who: ADMIN });
    const editor = await openEditor(h, expect, site, ADMIN);
    const token = editorDriver(h, editor.token);
    const name = `bayside-waiting-room-${Date.now().toString(36)}.png`;
    const bytes = png(320, 200, [14, 124, 102]);
    const made = await ok<Picture>(expect, await token.call('sites.editor.media.upload', { projectId: site.id, name, contentType: 'image/png', contentBase64: bytes.toString('base64') }), 'the editor uploads a picture with its token');
    expect.ok(/^https:\/\//.test(made.url), `it answers a public https address (${made.url})`);
    const listed = await editorPictures(expect, token, site.id, 'the editor lists the media library');
    expect.ok(listed.some((p) => p.url === made.url && p.name === name), `sites.editor.media lists the new picture with its address (it lists ${JSON.stringify(listed.map((p) => p.name)).slice(0, 300)})`);
    const found = await libraryNames(h, expect, name);
    expect.ok(found.some((f) => f.publicUrl === made.url), `the media library itself lists it (${JSON.stringify(found).slice(0, 300)})`);
    const queried = await editorPictures(expect, token, site.id, 'the editor searching the library');
    expect.ok(queried.length > 0, 'a search answers pictures');
    const served = await h.fetch(made.url, { method: 'GET', headers: {} });
    const got = Buffer.from(await served.arrayBuffer());
    expect.ok(served.status === 200 && got.equals(bytes), `the address serves the picture's own bytes (status ${served.status}, ${got.length} bytes, type ${served.headers.get('content-type')})`);
    const saved = await rest(h, ADMIN).call('sites.pages.update', { projectId: site.id, pageId: firstPage(site).id, expectedVersion: site.version, document: web([hero(made.url)]) });
    await ok(expect, saved, 'a hero with the uploaded picture saves');
    const live = await publish(h, expect, await getProject(h, expect, site.id, ADMIN), ADMIN);
    const html = await livePage(h, live);
    expect.ok(html.includes(`src="${made.url}"`) || html.includes(made.url.replace(/&/g, '&amp;')), `the published page's picture is the library's address (${(/<img[^>]*>/.exec(html)?.[0] ?? 'no img').slice(0, 300)})`);
  },

  async "the editor's media tools are refused on another project, for a file that is not a picture, and for a read-only session; the token never reaches media.files.*"({ h, expect }) {
    const site = await acmeHome(h, expect, { who: ADMIN });
    const other = await acmeHome(h, expect, { who: ADMIN });
    const editor = await openEditor(h, expect, site, ADMIN);
    const token = editorDriver(h, editor.token);
    const good = png(16, 16, [200, 40, 40]).toString('base64');
    const theirsList = await token.call('sites.editor.media', { projectId: other.id });
    expect.ok(!theirsList.ok, `sites.editor.media on another project with this project's token is refused (${brief(theirsList)})`);
    const theirsUpload = await token.call('sites.editor.media.upload', { projectId: other.id, name: 'harbour-pilates.png', contentType: 'image/png', contentBase64: good });
    expect.ok(!theirsUpload.ok, `sites.editor.media.upload on another project is refused (${brief(theirsUpload)})`);
    const before = (await libraryNames(h, expect, 'harbour-pilates')).length;
    expect.equal(before, 0, 'nothing reached the media library');

    const notPictures: [string, string, Buffer][] = [
      ['a web page as text/html', 'text/html', Buffer.from('<!doctype html><script>parent.postMessage("x","*")</script>')],
      ['a web page sent as image/png', 'image/png', Buffer.from('<!doctype html><html><body><script>alert(document.domain)</script></body></html>')],
      ['a Windows program renamed .png', 'image/png', Buffer.concat([Buffer.from('MZ'), Buffer.alloc(254, 0x90), Buffer.from('This program cannot be run in DOS mode.')])],
      ['a PDF sent as image/jpeg', 'image/jpeg', Buffer.from('%PDF-1.7\n1 0 obj<<>>endobj\ntrailer<<>>\n%%EOF')],
    ];
    for (const [what, contentType, bytes] of notPictures) {
      const sent = await token.call('sites.editor.media.upload', { projectId: site.id, name: `bayside-${what.replace(/\W+/g, '-')}.png`, contentType, contentBase64: bytes.toString('base64') });
      expect.ok(!sent.ok, `${what} is refused (${brief(sent)})`);
    }
    expect.equal((await libraryNames(h, expect, 'bayside-a-')).length, 0, 'none of them reached the media library');

    for (const [tool, input] of [
      ['media.files.upload', { name: 'bayside-direct.png', contentType: 'image/png', contentBase64: good }],
      ['media.files.list', {}],
      ['media.files.search', { query: 'bayside' }],
    ] as const) {
      const direct = await token.call(tool, input);
      expect.ok(!direct.ok, `the editor's token calling ${tool} itself is refused (${brief(direct)})`);
    }
    expect.equal((await libraryNames(h, expect, 'bayside-direct')).length, 0, 'the direct upload added nothing');

    await withRole(h, KIM, VIEW_ONLY, async () => {
      const kims = await openEditor(h, expect, site, KIM);
      expect.equal(kims.mode, 'read-only', "Kim's session is read-only");
      const sent = await editorDriver(h, kims.token).call('sites.editor.media.upload', { projectId: site.id, name: 'bayside-read-only.png', contentType: 'image/png', contentBase64: good });
      expect.ok(!sent.ok, `a read-only session's upload is refused (${brief(sent)})`);
    });
    expect.equal((await libraryNames(h, expect, 'bayside-read-only')).length, 0, 'it added nothing');
  },

  async 'a Role that may not view the media library gets an empty list from the editor, not an error, where the Admin sees pictures'({ h, expect }) {
    const site = await acmeHome(h, expect, { who: ADMIN });
    const picture = await libraryPicture(h, expect, `bayside-smile-${Date.now().toString(36)}.png`, [240, 200, 60]);
    const admins = await openEditor(h, expect, site, ADMIN);
    const seen = await editorPictures(expect, editorDriver(h, admins.token), site.id, "the Admin's editor lists the library");
    expect.ok(seen.some((p) => p.url === picture.url), `the Admin's editor lists the picture (${seen.length} pictures)`);
    await done(expect, rest(h, ADMIN), S.EditorClose, { token: admins.token }, 'the Admin leaving the editor');
    await withRole(h, KIM, lacking('media', [...ACTIONS]), async () => {
      const kims = await openEditor(h, expect, site, KIM);
      expect.equal(kims.mode, 'edit', 'Kim, with every right in Sites, edits');
      const own = await rest(h, KIM).call('media.files.search', { query: 'bayside' });
      expect.ok(!own.ok, `Kim's own read of the media library is refused (${brief(own)})`);
      const listed = await editorDriver(h, kims.token).call('sites.editor.media', { projectId: site.id });
      expect.ok(listed.ok, `Kim's editor's list is answered, not refused (${brief(listed)})`);
      expect.equal(listed.ok ? (listed.data as { pictures: unknown[] }).pictures : null, [], 'and it is empty');
    });
  },

  async 'a Role that may not add to the media library cannot add to it through the editor'({ h, expect }) {
    const site = await acmeHome(h, expect, { who: ADMIN });
    const name = `bayside-kim-${Date.now().toString(36)}.png`;
    await withRole(h, KIM, lacking('media', ACTIONS.filter((a) => a !== 'view')), async () => {
      const own = await rest(h, KIM).call('media.files.upload', { name: `${name}-direct.png`, contentType: 'image/png', contentBase64: png(16, 16, [1, 2, 3]).toString('base64') });
      expect.ok(!own.ok, `Kim's own media.files.upload is refused (${brief(own)})`);
      const kims = await openEditor(h, expect, site, KIM);
      const sent = await editorDriver(h, kims.token).call('sites.editor.media.upload', { projectId: site.id, name, contentType: 'image/png', contentBase64: png(16, 16, [1, 2, 3]).toString('base64') });
      const landed = await libraryNames(h, expect, name);
      expect.ok(!sent.ok && landed.length === 0, `Kim's upload through the editor is refused too, and nothing reaches the media library (the upload answered ${brief(sent)}; the library holds ${JSON.stringify(landed.map((f) => f.name))})`);
    });
  },

  async 'a click inside a section picks its button, the settings show only its words and link, Whole hero goes back, and another part clears the pick'({ h, expect }) {
    const picture = await libraryPicture(h, expect, `bayside-room-${Date.now().toString(36)}.png`, [14, 124, 102]);
    const site = await baysideSite(h, expect, picture.url);
    const { page, editor, canvas } = await inEditor(h, expect, site);
    const clickButton = () => canvas.getByText(BOOK, { exact: true }).first().click({ force: true });
    try {
      await selectPart(canvas, 'section.ps-b-hero');
      expect.ok(await until(async () => /Hero/.test(await panelHead(editor)), 10_000), `selecting the hero names it in the settings (they read: ${await panelHead(editor)})`);
      expect.ok(await shows(fieldNamed(editor, 'headline'), 10_000), 'the whole hero shows its headline field');
      await clickButton();
      const button = await until(async () => /Button/.test(await panelHead(editor)) && /in Hero/i.test(await panelHead(editor)), 10_000);
      expect.ok(button, `clicking its button reads "Button in Hero" (the settings read: ${await panelHead(editor)}; they show: ${(await words(panel(editor), 600)).slice(0, 400)})`);
      expect.ok(await shows(fieldNamed(editor, 'buttonText'), 5_000), "the button's words show");
      expect.ok(await shows(panel(editor).locator('select[aria-label$=": leads to"]'), 5_000), 'and its link');
      expect.equal(await visibleCount(fieldNamed(editor, 'headline')), 0, 'the headline is not shown');
      expect.equal(await visibleCount(panel(editor).locator('.ed-image')), 0, 'nor the picture');
      const whole = panel(editor).getByRole('button', { name: /^Whole hero$/i });
      expect.ok(await shows(whole, 5_000), 'Whole hero is offered');
      await whole.click();
      expect.ok(await until(async () => (await visibleCount(fieldNamed(editor, 'headline'))) === 1 && (await visibleCount(fieldNamed(editor, 'buttonText'))) === 1, 5_000), 'Whole hero shows every field again');
      await clickButton();
      expect.ok(await until(async () => /Button/.test(await panelHead(editor)), 10_000), 'the button is picked again');
      await canvas.getByRole('heading', { name: TEAM }).click({ force: true });
      expect.ok(await until(async () => !/in Hero/i.test(await panelHead(editor)) && /Heading/i.test(await panelHead(editor)), 10_000), `selecting the team heading clears the pick (the settings read: ${await panelHead(editor)})`);
      await selectPart(canvas, 'section.ps-b-hero');
      expect.ok(await until(async () => (await panelHead(editor)).startsWith('Hero') && (await visibleCount(fieldNamed(editor, 'headline'))) === 1, 10_000), `the hero selected again shows all of it (the settings read: ${await panelHead(editor)})`);
    } finally {
      await page.context().close();
    }
  },

  async "a click on a split hero's picture on the canvas picks it: the settings show only Picture and its words"({ h, expect }) {
    const picture = await libraryPicture(h, expect, `bayside-room-${Date.now().toString(36)}.png`, [14, 124, 102]);
    const site = await baysideSite(h, expect, picture.url);
    const { page, editor, canvas } = await inEditor(h, expect, site);
    try {
      await selectPart(canvas, 'section.ps-b-hero');
      expect.ok(await until(async () => /Hero/.test(await panelHead(editor)), 10_000), 'the hero is selected');
      const img = canvas.locator('section.ps-b-hero img');
      const drawn = await shows(img.first(), 10_000);
      const heroHtml = await canvas.locator('section.ps-b-hero').first().evaluate((el) => (el as unknown as { innerHTML: string }).innerHTML.replace(/\s+/g, ' ').slice(0, 600)).catch(() => '');
      expect.ok(drawn, `the split hero draws its picture on the canvas, as the published page does (the hero on the canvas: ${heroHtml})`);
      const box = await img.first().boundingBox();
      expect.ok(box !== null && box.width > 80 && box.height > 50, `the picture has a box to click (${JSON.stringify(box)})`);
      await img.first().click({ force: true });
      const pic = await until(async () => /Picture/.test(await panelHead(editor)), 10_000);
      expect.ok(pic, `clicking its picture reads "Picture in Hero" (the settings read: ${await panelHead(editor)}; they show: ${(await words(panel(editor), 600)).slice(0, 400)})`);
      expect.ok(await shows(panel(editor).locator('.ed-image').first(), 5_000), 'the picture setting shows');
      expect.ok(await shows(fieldNamed(editor, 'imageAlt'), 5_000), 'with its words');
      expect.equal(await visibleCount(fieldNamed(editor, 'buttonText')), 0, "the button's words are not shown");
      expect.equal(await visibleCount(fieldNamed(editor, 'headline')), 0, 'nor the headline');
    } finally {
      await page.context().close();
    }
  },

  async "the link picker offers each kind of link, each saves its value, and the published page's link goes there"({ h, expect }) {
    const picture = await libraryPicture(h, expect, `bayside-link-${Date.now().toString(36)}.png`, [14, 124, 102]);
    const site = await baysideSite(h, expect, picture.url, 'funnel');
    expect.equal(site.type, 'funnel', 'a funnel');
    const bookPath = site.pages.find((p) => p.name === 'Book a visit')?.path ?? '/book';
    const { page, editor, canvas } = await inEditor(h, expect, site);
    try {
      await selectPart(canvas, 'section.ps-b-hero');
      expect.ok(await until(async () => /Hero/.test(await panelHead(editor)), 10_000), 'the hero is selected');
      const kind = panel(editor).locator('select[aria-label$=": leads to"]').first();
      expect.ok(await shows(kind, 10_000), `the button's link offers its kinds (the settings show: ${(await words(panel(editor), 800)).slice(0, 600)})`);
      const offered = (await kind.locator('option').allTextContents()).map((t) => t.trim());
      expect.equal(offered, ['Nowhere yet', 'A page of this site', 'The next funnel step', 'A section of this page', 'A web address', 'A phone number', 'An email address'], 'every kind of link');
      const settle = async (want: string, what: string) => {
        const got = await until(async () => (await savedHref(h, expect, site)) === want, 15_000);
        expect.ok(got, `${what} saves ${want} (saved: ${JSON.stringify(await savedHref(h, expect, site))}; the status: ${await statusOf(page).innerText().catch(() => '')})`);
      };
      await kind.selectOption('page');
      const pages = panel(editor).locator('select[aria-label$=": page"]').first();
      expect.ok(await shows(pages, 5_000), 'choosing a page lists the pages');
      const listed = (await pages.locator('option').allTextContents()).map((t) => t.trim());
      expect.ok(site.pages.every((p) => listed.some((l) => l.includes(p.name) && l.includes(p.path))), `every page of the Site is listed (${JSON.stringify(listed)})`);
      await pages.selectOption(bookPath);
      await settle(bookPath, 'a page of the site');
      await kind.selectOption('next');
      await settle('#next', 'the next funnel step');
      const live = await publish(h, expect, await getProject(h, expect, site.id, ADMIN), ADMIN);
      const first = live.pages[0];
      const html = await livePage(h, live, first?.path ?? '/');
      const anchor = new RegExp(`<a[^>]*href="([^"]*)"[^>]*>(?:(?!</a>).)*${BOOK}`, 's').exec(html)?.[1];
      expect.equal(anchor, live.pages[1]?.path, `on the published step the button leads to the next step (its anchor: ${anchor})`);
      await kind.selectOption('section');
      const sectionId = panel(editor).locator('input[aria-label$=": section id"]').first();
      expect.ok(await shows(sectionId, 5_000), 'choosing a section asks for its id');
      await sectionId.fill('faq');
      await settle('#faq', 'a section of the page');
      await kind.selectOption('web');
      const web_ = panel(editor).locator('input[aria-label$=": web address"]').first();
      expect.ok(await shows(web_, 5_000), 'choosing a web address asks for it');
      await web_.fill('https://www.baysidedental.example/prices');
      await settle('https://www.baysidedental.example/prices', 'a web address');
      await kind.selectOption('phone');
      const phone = panel(editor).locator('input[aria-label$=": phone"]').first();
      expect.ok(await shows(phone, 5_000), 'choosing a phone number asks for it');
      await phone.fill('+44 20 7946 0000');
      await settle('tel:+442079460000', 'a phone number');
      await kind.selectOption('email');
      const email = panel(editor).locator('input[aria-label$=": email"]').first();
      expect.ok(await shows(email, 5_000), 'choosing an email address asks for it');
      await email.fill('hello@baysidedental.example');
      await settle('mailto:hello@baysidedental.example', 'an email address');
      const again = await publish(h, expect, await getProject(h, expect, site.id, ADMIN), ADMIN);
      const html2 = await livePage(h, again, again.pages[0]?.path ?? '/');
      expect.ok(html2.includes('href="mailto:hello@baysidedental.example"'), `the published button leads to the email address (${(new RegExp(`<a[^>]*>(?:(?!</a>).)*${BOOK}`, 's').exec(html2)?.[0] ?? 'no anchor').slice(0, 300)})`);
    } finally {
      await page.context().close();
    }
  },

  async "a picture setting's Upload puts the file in the media library and on the canvas and the published page; Media library places a picture of the library"({ h, expect }) {
    const first = await libraryPicture(h, expect, `bayside-front-${Date.now().toString(36)}.png`, [200, 220, 230]);
    const site = await baysideSite(h, expect, first.url);
    await savePage(h, expect, site, firstPage(site).id, { document: web([c('feature-row', { title: 'Our treatment rooms', text: 'Bright, calm rooms with the latest equipment.', image: first.url, imageAlt: ALT, side: 'right' }), section(heading(TEAM), text(TEAM_LINE))]) }, ADMIN);
    const shelf = await libraryPicture(h, expect, `bayside-treatment-room-${Date.now().toString(36)}.png`, [230, 120, 40]);
    const { page, editor, canvas } = await inEditor(h, expect, site);
    try {
      await selectPart(canvas, '.ps-b-feature-row');
      expect.ok(await until(async () => /Feature/.test(await panelHead(editor)), 10_000), `the feature is selected (the settings read: ${await panelHead(editor)})`);
      const field = panel(editor).locator('.ed-image').first();
      expect.ok(await shows(field, 10_000), `the feature's picture setting shows (the settings: ${(await words(panel(editor), 800)).slice(0, 500)})`);
      const name = `bayside-upload-${Date.now().toString(36)}.png`;
      const uploads: number[] = [];
      page.on('response', (r) => {
        if (new URL(r.url()).pathname.endsWith('/api/sites/editor/media/upload')) uploads.push(r.status());
      });
      await field.locator('input[type="file"]').setInputFiles({ name, mimeType: 'image/png', buffer: png(360, 240, [14, 124, 102]) });
      let found: { name: string; publicUrl: string }[] = [];
      expect.ok(await until(async () => (found = await libraryNames(h, expect, name)).length === 1, 20_000), `the upload reaches the media library (uploads answered: ${JSON.stringify(uploads)}; the setting says: ${await words(field, 300)})`);
      const url = found[0]?.publicUrl ?? '';
      const savedImage = async () => propsOf((await documentOf(h, expect, site)).body[0])['image'];
      expect.ok(await until(async () => (await savedImage()) === url, 15_000), `the feature's picture saves as the library's address (saved: ${JSON.stringify(await savedImage())}; the library's: ${url})`);
      const shown = canvas.locator('img.ps-row-img');
      const loaded = await until(async () => (await shown.getAttribute('src').catch(() => null)) === url && (await shown.evaluate((el) => (el as unknown as { naturalWidth: number }).naturalWidth).catch(() => 0)) > 0, 15_000);
      expect.ok(loaded, `the canvas shows the uploaded picture, loaded (src ${await shown.getAttribute('src').catch(() => null)})`);
      const live = await publish(h, expect, await getProject(h, expect, site.id, ADMIN), ADMIN);
      const visitor = await page.context().newPage();
      await visitor.goto(addressOf(live), { waitUntil: 'load' });
      const onLive = visitor.locator('img.ps-row-img');
      expect.ok(await shows(onLive, 15_000), 'the published page shows the picture');
      expect.equal(await onLive.getAttribute('src'), url, "the published picture is the library's address");
      expect.ok(await until(async () => (await onLive.evaluate((el) => (el as unknown as { naturalWidth: number }).naturalWidth)) > 0, 10_000), 'and it loads for a visitor');
      await field.getByRole('button', { name: 'Media library' }).click();
      const tile = field.locator(`.ed-library-grid button[title="${shelf.name}"]`);
      expect.ok(await shows(tile, 15_000), `the media library lists the Sub-account's pictures (it shows: ${await words(field, 400)})`);
      await tile.click();
      expect.ok(await until(async () => (await savedImage()) === shelf.url, 15_000), `picking one places its address (saved: ${JSON.stringify(await savedImage())})`);
      expect.equal(await settledSaved(page), 'Saved', 'the editor says Saved');
    } finally {
      await page.context().close();
    }
  },

  async "the Styles tab's spacing box, border and corners change the part on the canvas and save"({ h, expect }) {
    const site = await baysideSite(h, expect, '');
    const { page, editor, canvas } = await inEditor(h, expect, site);
    try {
      const shownHeading = canvas.getByRole('heading', { name: TEAM });
      await shownHeading.click();
      await panel(editor).locator('.ed-tabs button', { hasText: 'Styles' }).click();
      const top = panel(editor).locator('input[aria-label="Space inside, top"]');
      expect.ok(await shows(top, 10_000), `the Styles tab shows the spacing box (it shows: ${(await words(panel(editor), 800)).slice(0, 600)})`);
      await top.click();
      await top.pressSequentially('24');
      const below = panel(editor).locator('input[aria-label="Space around, bottom"]');
      await below.click();
      await below.pressSequentially('32');
      const width = panel(editor).locator('input[aria-label="Border width"]');
      await width.click();
      await width.pressSequentially('2');
      await panel(editor).locator('label', { hasText: 'Style' }).locator('select').selectOption('dashed');
      const corners = panel(editor).locator('input[aria-label="Corner radius"]');
      await corners.click();
      await corners.pressSequentially('12');
      const want = { padding: [24, 0, 0, 0], margin: [0, 0, 32, 0], border: { width: 2, style: 'dashed' }, radius: 12 };
      const savedLook = async () => propsOf((await documentOf(h, expect, site)).body[1]?.children?.[0])['look'];
      expect.ok(await until(async () => JSON.stringify(await savedLook()) === JSON.stringify(want), 15_000), `the heading's look saves (saved: ${JSON.stringify(await savedLook())}; the status: ${await statusOf(page).innerText().catch(() => '')})`);
      const drawn = await shownHeading.evaluate((el) => {
        const g = globalThis as unknown as { getComputedStyle(e: unknown): Record<string, string> };
        let at: { parentElement: unknown } | null = el as unknown as { parentElement: unknown };
        for (let i = 0; i < 4 && at; i++) {
          const s = g.getComputedStyle(at);
          if (s['paddingTop'] === '24px') return { paddingTop: s['paddingTop'], marginBottom: s['marginBottom'], borderTopStyle: s['borderTopStyle'], borderTopWidth: s['borderTopWidth'], borderTopLeftRadius: s['borderTopLeftRadius'] };
          at = at.parentElement as { parentElement: unknown } | null;
        }
        return null;
      });
      expect.equal(drawn, { paddingTop: '24px', marginBottom: '32px', borderTopStyle: 'dashed', borderTopWidth: '2px', borderTopLeftRadius: '12px' }, 'the canvas draws the heading with that look');
      expect.equal(await settledSaved(page), 'Saved', 'the editor says Saved');
    } finally {
      await page.context().close();
    }
  },

  async "a line height typed into the Styles tab as a person types it (1.4) saves as 1.4"({ h, expect }) {
    const site = await baysideSite(h, expect, '');
    const { page, editor, canvas } = await inEditor(h, expect, site);
    try {
      await canvas.getByText(TEAM_LINE).click();
      await panel(editor).locator('.ed-tabs button', { hasText: 'Styles' }).click();
      const line = panel(editor).locator('input[aria-label="Line height"]');
      expect.ok(await shows(line, 10_000), 'the Styles tab shows Line height');
      await line.click();
      await line.pressSequentially('1.4', { delay: 60 });
      await page.waitForTimeout(1_500);
      const savedLook = async () => propsOf((await documentOf(h, expect, site)).body[1]?.children?.[1])['look'];
      const shown = await line.inputValue();
      const saved = await until(async () => JSON.stringify(await savedLook()) === JSON.stringify({ lineHeight: 1.4 }), 10_000);
      expect.ok(saved, `typing 1.4 saves lineHeight 1.4 (the field shows "${shown}"; saved: ${JSON.stringify(await savedLook())}; the status: ${await statusOf(page).innerText().catch(() => '')})`);
    } finally {
      await page.context().close();
    }
  },

  async "the Pages drawer copies, moves, deletes, sets a page's details and adds a page that opens, and the editor still saves the open page"({ h, expect }) {
    const site = await baysideSite(h, expect, '');
    await addPage(h, expect, site, 'Our team', '/team', [section(heading('Our team'))], undefined, ADMIN);
    const { page, editor, rows, row, openDrawer, settle, HOME, names, drawer } = await drawerIn(h, expect, site);
    try {
      await openDrawer();
      expect.equal(await rows.count(), 3, `the drawer lists the three pages (it shows: ${await words(drawer, 400)})`);
      expect.ok(await row(HOME).getByRole('button', { name: 'Delete' }).isDisabled(), 'the open page cannot be deleted');
      await row('Book a visit').locator('[data-testid="editor-page-copy"]').click();
      await settle([HOME, 'Book a visit', 'Book a visit copy', 'Our team'], 'Copy');
      await openDrawer();
      await row('Our team').getByRole('button', { name: 'Move up' }).click();
      await settle([HOME, 'Book a visit', 'Our team', 'Book a visit copy'], 'Move up');
      await openDrawer();
      await row('Book a visit').getByRole('button', { name: 'Move down' }).click();
      await settle([HOME, 'Our team', 'Book a visit', 'Book a visit copy'], 'Move down');
      await openDrawer();
      await row('Book a visit copy').getByRole('button', { name: 'Delete' }).click();
      await settle([HOME, 'Our team', 'Book a visit'], 'Delete');
      await openDrawer();
      await row('Our team').locator('[data-testid="editor-page-settings"]').click();
      const form = drawer.locator('[data-testid="page-settings"]');
      expect.ok(await shows(form, 10_000), 'the page settings open in the drawer');
      await form.locator('[data-testid="page-name"]').fill('Meet Dr Patel');
      await form.locator('[data-testid="page-path"]').fill('/dr-patel');
      await form.locator('[data-testid="page-seo-title"]').fill('Dr Maya Patel | Bayside Dental');
      await form.locator('textarea').first().fill('Meet Dr Maya Patel, who has looked after Bayside smiles since 2009.');
      await form.locator('[data-testid="page-save"]').click();
      const details = async () => {
        const p = (await getProject(h, expect, site.id, ADMIN)).pages.find((x) => x.path === '/dr-patel');
        return p ? { name: p.name, title: p.seo.title, description: p.seo.description } : null;
      };
      expect.ok(
        await until(async () => JSON.stringify(await details()) === JSON.stringify({ name: 'Meet Dr Patel', title: 'Dr Maya Patel | Bayside Dental', description: 'Meet Dr Maya Patel, who has looked after Bayside smiles since 2009.' }), 15_000),
        `the name, address and search details save (${JSON.stringify(await details())}; the drawer says: ${(await words(drawer, 300)).slice(0, 300)})`,
      );
      await drawer.getByRole('button', { name: 'All pages' }).click();
      await drawer.locator('[data-testid="editor-page-add"]').click();
      const dialog = page.locator('[data-testid="add-page-dialog"]');
      expect.ok(await shows(dialog, 10_000), 'Add asks for the new page');
      await dialog.locator('[data-testid="add-page-name"]').fill('Insurance and payment');
      await dialog.locator('[data-testid="add-page-submit"]').click();
      let added: string | undefined;
      expect.ok(await until(async () => (added = (await getProject(h, expect, site.id, ADMIN)).pages.find((p) => p.name === 'Insurance and payment')?.id) !== undefined, 15_000), `the page is added (pages: ${JSON.stringify(await names())})`);
      expect.ok(await until(async () => new URL(page.url()).searchParams.get('page') === added, 15_000), `the editor opens the new page (the address: ${page.url()})`);
      expect.ok(await until(async () => (await settledSaved(page, 2_000)) === 'Saved', 30_000), `and reads it (the status: ${await statusOf(page).innerText().catch(() => '')})`);
      await openDrawer();
      await row(HOME).locator('button').first().click();
      expect.ok(await until(async () => new URL(page.url()).searchParams.get('page') === firstPage(site).id, 15_000), `the drawer opens Home (the address: ${page.url()})`);
      const canvas = editor.frameLocator('#preview-frame');
      expect.ok(await until(async () => (await settledSaved(page, 2_000)) === 'Saved', 30_000), `the editor has read its page again (the status: ${await statusOf(page).innerText().catch(() => '')})`);
      const shownTeam = canvas.getByRole('heading', { name: TEAM });
      expect.ok(await shows(shownTeam, 30_000), `the canvas shows the open page (it shows: ${await words(canvas)})`);
      await shownTeam.click({ force: true });
      const field = panel(editor).locator('input[name="text"]');
      expect.ok(await shows(field, 10_000), "the heading's settings show");
      await field.fill('Meet the Bayside team');
      const headingSaved = async () => propsOf((await documentOf(h, expect, site, firstPage(site).id)).body[1]?.children?.[0])['text'];
      expect.ok(await until(async () => (await headingSaved()) === 'Meet the Bayside team', 15_000), `the change on the open page saves after the drawer's change (saved: ${JSON.stringify(await headingSaved())}; the status: ${await statusOf(page).innerText().catch(() => '')})`);
      expect.equal(await settledSaved(page), 'Saved', 'with no version conflict: the editor says Saved');
    } finally {
      await page.context().close();
    }
  },

  async "after a change saved on the canvas, the Pages drawer's Move up still applies"({ h, expect }) {
    const site = await baysideSite(h, expect, '');
    await addPage(h, expect, site, 'Our team', '/team', [section(heading('Our team'))], undefined, ADMIN);
    const { page, editor, row, openDrawer, settle, HOME, drawer } = await drawerIn(h, expect, site);
    try {
      const canvas = editor.frameLocator('#preview-frame');
      const shownTeam = canvas.getByRole('heading', { name: TEAM });
      await shownTeam.click({ force: true });
      const field = panel(editor).locator('input[name="text"]');
      expect.ok(await shows(field, 10_000), "the heading's settings show");
      await field.fill('Meet the Bayside team');
      const headingSaved = async () => propsOf((await documentOf(h, expect, site, firstPage(site).id)).body[1]?.children?.[0])['text'];
      expect.ok(await until(async () => (await headingSaved()) === 'Meet the Bayside team', 15_000), 'the change on the canvas saves');
      await openDrawer();
      await row('Our team').getByRole('button', { name: 'Move up' }).click();
      await page.waitForTimeout(1_500);
      const said = (await words(page, 2_000)).slice(-600);
      const order = (await getProject(h, expect, site.id, ADMIN)).pages.map((p) => p.name);
      expect.equal(order, [HOME, 'Our team', 'Book a visit'], `Move up applies after the editor's own save (the page says: ${said}; the drawer: ${await words(drawer, 300)})`);
      void settle;
    } finally {
      await page.context().close();
    }
  },

  async "after the open page is moved down in the Pages drawer, the editor stays on that page and still saves it"({ h, expect }) {
    const site = await baysideSite(h, expect, '');
    const { page, editor, row, openDrawer, settle, HOME } = await drawerIn(h, expect, site);
    try {
      await openDrawer();
      await row(HOME).getByRole('button', { name: 'Move down' }).click();
      await settle(['Book a visit', HOME], 'Move down');
      await page.keyboard.press('Escape');
      const canvas = editor.frameLocator('#preview-frame');
      expect.ok(await until(async () => (await settledSaved(page, 2_000)) === 'Saved', 30_000), `the editor has read its page again (the status: ${await statusOf(page).innerText().catch(() => '')})`);
      await page.waitForTimeout(1_000);
      const shownTeam = canvas.getByRole('heading', { name: TEAM });
      const stayed = await shows(shownTeam, 15_000);
      expect.ok(stayed, `the editor still shows the page it had open, '${HOME}' (the canvas shows: ${await words(canvas)}; the address: ${page.url()})`);
      await shownTeam.click({ force: true });
      const field = panel(editor).locator('input[name="text"]');
      expect.ok(await shows(field, 10_000), "the heading's settings show");
      await field.fill('Meet the Bayside team');
      const headingSaved = async () => propsOf((await documentOf(h, expect, site, firstPage(site).id)).body[1]?.children?.[0])['text'];
      expect.ok(await until(async () => (await headingSaved()) === 'Meet the Bayside team', 15_000), `the change saves (saved: ${JSON.stringify(await headingSaved())}; the status: ${await statusOf(page).innerText().catch(() => '')})`);
    } finally {
      await page.context().close();
    }
  },

  async 'the Add panel draws each section and simple element small, in a shadow root holding its rendered markup'({ h, expect }) {
    const site = await baysideSite(h, expect, '');
    const { page, editor } = await inEditor(h, expect, site);
    try {
      const search = await openAdd(expect, editor);
      const wanted: [string, string, (m: string) => boolean][] = [
        ['Hero', 'hero', (m) => m.includes('ps-b-hero') && m.includes('Your headline here')],
        ['Call to action', 'cta', (m) => m.includes('ps-b-cta')],
        ['Heading', 'heading', (m) => /<h[1-6][^>]*>/.test(m) && m.includes('Your headline here')],
        ['Button', 'button', (m) => m.includes('Get started')],
      ];
      for (const [query, type, holds] of wanted) {
        await search.fill(query);
        const preview = editor.locator(`.ed-tile[data-part="${type}"] .ed-preview`).first();
        expect.ok(await shows(preview, 10_000), `the ${query} tile has a drawn preview`);
        const markup = (await preview.evaluate((el) => (el as unknown as { shadowRoot: { innerHTML: string } | null }).shadowRoot?.innerHTML ?? null).catch(() => null)) ?? '';
        expect.ok(holds(markup), `its shadow root holds the ${query}'s markup (${markup.slice(0, 300)})`);
      }
    } finally {
      await page.context().close();
    }
  },

  async 'a Heading added with a section selected goes inside that section and saves'({ h, expect }) {
    const site = await baysideSite(h, expect, '');
    const { page, editor, canvas } = await inEditor(h, expect, site);
    try {
      await canvas.getByText(TEAM_LINE).click({ force: true });
      await selectPart(canvas, 'section', 1);
      expect.ok(await until(async () => (await panelHead(editor)).startsWith('Section'), 10_000), `the team section is selected (the settings read: ${await panelHead(editor)})`);
      const search = await openAdd(expect, editor);
      await search.fill('Heading');
      expect.ok(await until(async () => (await panelHead(editor)).startsWith('Section'), 5_000), `it stays selected with the Add panel open (the settings read: ${await panelHead(editor)})`);
      await editor.locator('.ed-tile[data-part="heading"]').click();
      expect.ok(await until(async () => JSON.stringify(await shapeOf(h, expect, site)) === JSON.stringify(['hero[]', 'section[heading,text,heading]']), 15_000), `the Heading goes inside the selected section and saves (saved: ${JSON.stringify(await shapeOf(h, expect, site))}; the status: ${await statusOf(page).innerText().catch(() => '')})`);
      expect.equal(await settledSaved(page), 'Saved', 'the editor says Saved');
    } finally {
      await page.context().close();
    }
  },

  async 'a section added with a section selected goes after it and saves'({ h, expect }) {
    const site = await baysideSite(h, expect, '');
    const { page, editor, canvas } = await inEditor(h, expect, site);
    try {
      await selectPart(canvas, '.ps-b-hero');
      expect.ok(await until(async () => (await panelHead(editor)).startsWith('Hero'), 10_000), `the hero is selected (the settings read: ${await panelHead(editor)})`);
      const search = await openAdd(expect, editor);
      await search.fill('Call to action');
      expect.ok(await until(async () => (await panelHead(editor)).startsWith('Hero'), 5_000), `it stays selected with the Add panel open (the settings read: ${await panelHead(editor)})`);
      expect.ok(await shows(editor.locator('.ed-tile[data-part="cta"]'), 5_000), 'the Add panel still offers the Call to action');
      await editor.locator('.ed-tile[data-part="cta"]').click();
      expect.ok(await until(async () => JSON.stringify(await shapeOf(h, expect, site)) === JSON.stringify(['hero[]', 'cta[]', 'section[heading,text]']), 15_000), `the section goes after the selected one and saves (saved: ${JSON.stringify(await shapeOf(h, expect, site))}; the status: ${await statusOf(page).innerText().catch(() => '')})`);
      expect.equal(await settledSaved(page), 'Saved', 'the editor says Saved');
    } finally {
      await page.context().close();
    }
  },

  async 'an element added with nothing selected gets a new section of its own and saves'({ h, expect }) {
    const site = await baysideSite(h, expect, '');
    const { page, editor } = await inEditor(h, expect, site);
    try {
      const search = await openAdd(expect, editor);
      await search.fill('Button');
      await editor.locator('.ed-tile[data-part="button"]').click();
      expect.ok(await until(async () => JSON.stringify(await shapeOf(h, expect, site)) === JSON.stringify(['hero[]', 'section[heading,text]', 'section[button]']), 15_000), `with nothing selected a Button gets a new section at the end and saves (saved: ${JSON.stringify(await shapeOf(h, expect, site))}; the status: ${await statusOf(page).innerText().catch(() => '')})`);
      expect.equal(await settledSaved(page), 'Saved', 'the editor says Saved');
    } finally {
      await page.context().close();
    }
  },
};

export default checks;
