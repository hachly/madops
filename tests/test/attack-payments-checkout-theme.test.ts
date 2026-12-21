// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import type { Locator, Page } from '@playwright/test';
import { ROLE_ACTIONS } from '@mados/tools';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Driver, Harness, Outcome } from '../src/index.ts';
import { BRAND, CARD, OWNER, code, ok, oneTime, payAccount, product, rest, said, sentInvoice, tokenOf, usd, visitor, type Invoice } from './attack-payments.ts';
import { DAY, bootLifecycle, person, sendInvoice } from './attack-payments-lifecycle.ts';
import { clientTree, linkOf, makeDocument, prose, template, type Doc } from './attack-documents-fields.ts';
import { asRole } from './attack-records.ts';

let h: Harness;
beforeAll(async () => {
  h = await bootLifecycle();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const LONG = 5 * 60_000;
const WAIT = 30_000;
const GET = 'payments.checkout-theme.get';
const UPDATE = 'payments.checkout-theme.update';
const UPDATE_PATH = '/api/payments/checkout-theme/update';
const CDN = 'https://cdn.baysidedental.example';
const PNG = 'iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEklEQVR4nGP4z8DAwPCfAUIBABvyA/3MQfc+AAAAAElFTkSuQmCC';

interface Theme {
  accent: string | null;
  background: string | null;
  logoUrl: string | null;
  buttonText: string | null;
}
const NONE: Theme = { accent: null, background: null, logoUrl: null, buttonText: null };
const ACME: Theme = { accent: '#0b6e4f', background: '#f4f1ea', logoUrl: `${CDN}/acme/logo.png`, buttonText: 'Complete my order, {amount}' };
const BIRCH: Theme = { accent: '#1d3a8a', background: '#eef3fb', logoUrl: `${CDN}/birch/logo.png`, buttonText: 'Pay Birch {amount} now' };
const BRAND_PRIMARY = '#7a1f5c';
const BRAND_BACKGROUND = '#eef2f0';
const GREY = '#8a8a8a';
const SLASHLESS = ['https:cdn.baysidedental.example/acme/logo.png', 'https:/cdn.baysidedental.example/acme/logo.png'];
const PALE = '#ffeb3b';

const owner = (subAccount = 'Acme'): Driver => rest(h, OWNER, subAccount);
const sub = (name: string): string => h.world.subAccount(name).id;
const entryOf = (outcome: Outcome): string | undefined => (outcome.ok ? outcome.operation?.entryId : undefined);
const paths = (outcome: Outcome): string[] => (outcome.ok ? [] : (outcome.error.fields ?? []).map((f) => f.path));
async function themeOf(subAccount = 'Acme', who: Driver = owner(subAccount)): Promise<Theme> {
  return ok<Theme>(await who.call(GET, {}), `reading ${subAccount}'s checkout theme`);
}
async function setTheme(subAccount: string, input: Partial<Theme>): Promise<Theme> {
  return ok<Theme>(await owner(subAccount).call(UPDATE, input), `setting ${subAccount}'s checkout theme`);
}
async function rowOf(subAccount: string): Promise<{ version: number; theme: Record<string, unknown> } | null> {
  const { rows } = await h.pools.admin.query<{ version: string; checkout_theme: Record<string, unknown> }>('SELECT version, checkout_theme FROM payments.settings WHERE sub_account_id = $1', [sub(subAccount)]);
  const row = rows[0];
  return row ? { version: Number(row.version), theme: row.checkout_theme } : null;
}
async function entriesIn(subAccount: string): Promise<number> {
  const { rows } = await h.pools.admin.query<{ n: number }>('SELECT count(*)::int AS n FROM activity_log WHERE action = $1 AND sub_account_id = $2', [UPDATE, sub(subAccount)]);
  return rows[0]?.n ?? -1;
}
async function linesOf(entryId: string | undefined): Promise<number> {
  if (!entryId) return -1;
  const { rows } = await h.pools.admin.query<{ n: number }>('SELECT count(*)::int AS n FROM activity_log_lines WHERE entry_id = $1', [entryId]);
  return rows[0]?.n ?? -1;
}
const undo = async (entryId: string | undefined, what: string): Promise<void> => {
  ok(await owner().call('activity-log.undo', { entryId }), what);
};

describe('reading and changing the theme', () => {
  const seen = {
    first: null as Theme | null,
    set: null as Theme | null,
    read: null as Theme | null,
    stored: null as Record<string, unknown> | null,
    setEntries: 0,
    setLines: 0,
    leftOut: null as Theme | null,
    repeats: [] as { said: string; entry: string | undefined; entries: number; version: number }[],
    beforeRepeats: { entries: 0, version: 0 },
    cleared: null as Theme | null,
    clearedStored: null as Record<string, unknown> | null,
    pageCleared: null as Theme | null,
    clearAgain: { said: '', entry: undefined as string | undefined, entries: 0 },
    afterClearEntries: 0,
    undone: null as Theme | null,
    pageUndone: null as Theme | null,
    pageAtSet: null as Theme | null,
  };
  beforeAll(async () => {
    const who = await person(h, 'Imogen', 'Achterberg');
    const invoice = await sendInvoice(h, who, [['Composite filling', 95]]);
    const page = async () => ok<{ theme: Theme }>(await visitor(h).call('payments.invoice-pages.get', { token: tokenOf(invoice.payUrl) }), 'opening the pay page').theme;
    seen.first = await themeOf();
    const before = await entriesIn('Acme');
    const set = await owner().call(UPDATE, { accent: '#0B6E4F', background: ' #F4F1EA ', logoUrl: ACME.logoUrl, buttonText: '  Complete my order, {amount} ' });
    seen.set = ok<Theme>(set, 'setting every part');
    seen.read = await themeOf();
    seen.stored = (await rowOf('Acme'))?.theme ?? null;
    seen.setEntries = (await entriesIn('Acme')) - before;
    seen.setLines = await linesOf(entryOf(set));
    seen.pageAtSet = await page();

    seen.leftOut = await setTheme('Acme', { buttonText: 'Pay now, {amount}' });
    const row = await rowOf('Acme');
    seen.beforeRepeats = { entries: await entriesIn('Acme'), version: row?.version ?? -1 };
    for (const input of [{ buttonText: 'Pay now, {amount}' }, { accent: '#0B6E4F' }, { ...ACME, buttonText: 'Pay now, {amount}' }, { buttonText: ' Pay now, {amount}' }]) {
      const again = await owner().call(UPDATE, input);
      seen.repeats.push({ said: code(again), entry: entryOf(again), entries: await entriesIn('Acme'), version: (await rowOf('Acme'))?.version ?? -1 });
    }

    const cleared = await owner().call(UPDATE, { logoUrl: null });
    seen.cleared = ok<Theme>(cleared, 'giving the logo back to the Brand');
    seen.clearedStored = (await rowOf('Acme'))?.theme ?? null;
    seen.pageCleared = await page();
    seen.afterClearEntries = await entriesIn('Acme');
    const clearAgain = await owner().call(UPDATE, { logoUrl: null });
    seen.clearAgain = { said: code(clearAgain), entry: entryOf(clearAgain), entries: await entriesIn('Acme') };
    await undo(entryOf(cleared), 'undoing the logo given back');
    seen.undone = await themeOf();
    seen.pageUndone = await page();
    await setTheme('Acme', ACME);
  }, LONG);

  it('reads every part as the Brand\'s (null) before anything is set', () => {
    expect(seen.first).toEqual(NONE);
  });
  it('sets the accent, background, logo and button words, colours answered in lower case and every part trimmed, as the read and the stored settings then say', () => {
    expect({ set: seen.set, read: seen.read, stored: seen.stored }).toEqual({ set: ACME, read: ACME, stored: ACME });
  });
  it('one change is one Activity log entry of one line', () => {
    expect({ entries: seen.setEntries, lines: seen.setLines }).toEqual({ entries: 1, lines: 1 });
  });
  it('a part left out stays as it was', () => {
    expect(seen.leftOut).toEqual({ ...ACME, buttonText: 'Pay now, {amount}' });
  });
  it('the same input again (as given, in capitals, whole, or with spaces round it) succeeds and changes nothing: no entry, no new version', () => {
    expect(seen.repeats).toEqual(seen.repeats.map(() => ({ said: 'ok', entry: undefined, entries: seen.beforeRepeats.entries, version: seen.beforeRepeats.version })));
  });
  it('null gives a part back to the Brand: the read answers it null, the settings keep nothing of it, and the pay page draws the Brand\'s', () => {
    expect({ cleared: seen.cleared, stored: seen.clearedStored, page: seen.pageCleared }).toEqual({
      cleared: { ...ACME, logoUrl: null, buttonText: 'Pay now, {amount}' },
      stored: { accent: ACME.accent, background: ACME.background, buttonText: 'Pay now, {amount}' },
      page: { ...ACME, logoUrl: null, buttonText: 'Pay now, {amount}' },
    });
  });
  it('null for a part that is already the Brand\'s changes nothing', () => {
    expect(seen.clearAgain).toEqual({ said: 'ok', entry: undefined, entries: seen.afterClearEntries });
  });
  it('undo puts the theme back as it was, and the pay page with it', () => {
    expect({ undone: seen.undone, page: seen.pageUndone }).toEqual({ undone: { ...ACME, buttonText: 'Pay now, {amount}' }, page: { ...ACME, buttonText: 'Pay now, {amount}' } });
  });
  it('the pay page answers the theme as it was just set', () => {
    expect(seen.pageAtSet).toEqual(ACME);
  });
});

describe('the first change in a Sub-account with no payment settings yet', () => {
  const seen = { rowBefore: undefined as unknown, before: null as Theme | null, set: null as Theme | null, rowAfter: null as Record<string, unknown> | null, entries: 0, after: null as Theme | null, storedAfter: null as Record<string, unknown> | null };
  beforeAll(async () => {
    seen.rowBefore = await rowOf('Cedar');
    seen.before = await themeOf('Cedar');
    const set = await owner('Cedar').call(UPDATE, { accent: '#0b6e4f', buttonText: 'Book now, {amount}' });
    seen.set = ok<Theme>(set, "setting Cedar's first theme");
    seen.rowAfter = (await rowOf('Cedar'))?.theme ?? null;
    seen.entries = await entriesIn('Cedar');
    ok(await owner('Cedar').call('activity-log.undo', { entryId: entryOf(set) }), "undoing Cedar's first theme");
    seen.after = await themeOf('Cedar');
    seen.storedAfter = (await rowOf('Cedar'))?.theme ?? null;
  }, LONG);

  it('Cedar has no settings row and reads the Brand\'s look; its first change makes one, one entry, keeping only what was set', () => {
    expect({ rowBefore: seen.rowBefore, before: seen.before, set: seen.set, rowAfter: seen.rowAfter, entries: seen.entries }).toEqual({
      rowBefore: null,
      before: NONE,
      set: { ...NONE, accent: '#0b6e4f', buttonText: 'Book now, {amount}' },
      rowAfter: { accent: '#0b6e4f', buttonText: 'Book now, {amount}' },
      entries: 1,
    });
  });
  it('undo gives every part back to the Brand', () => {
    expect({ after: seen.after, stored: seen.storedAfter ?? {} }).toEqual({ after: NONE, stored: {} });
  });
});

describe('over the CLI and MCP', () => {
  const seen = { cli: null as Theme | null, cliRead: null as Theme | null, cliNull: null as Theme | null, mcp: null as Theme | null, mcpRead: null as Theme | null, mcpNull: null as Theme | null, stored: null as Record<string, unknown> | null };
  beforeAll(async () => {
    const cli = h.as(OWNER, { subAccount: 'Acme' }).driver('cli');
    const mcp = h.assistant(OWNER, { subAccount: 'Acme' }).driver('mcp');
    seen.cli = ok<Theme>(await cli.call(UPDATE, { buttonText: 'Settle up, {amount}' }), 'changing the words over the CLI');
    seen.cliRead = await themeOf('Acme', cli);
    seen.cliNull = ok<Theme>(await cli.call(UPDATE, { buttonText: null }), 'giving the words back over the CLI');
    seen.mcp = ok<Theme>(await mcp.call(UPDATE, { background: '#FAFAF7' }), 'changing the background over MCP');
    seen.mcpRead = await themeOf('Acme', mcp);
    seen.mcpNull = ok<Theme>(await mcp.call(UPDATE, { background: null }), 'giving the background back over MCP');
    seen.stored = (await rowOf('Acme'))?.theme ?? null;
    await setTheme('Acme', ACME);
  }, LONG);

  it('the CLI changes and reads it, and its null gives the words back to the Brand (never the words "null")', () => {
    expect({ cli: seen.cli, read: seen.cliRead, cleared: seen.cliNull }).toEqual({ cli: { ...ACME, buttonText: 'Settle up, {amount}' }, read: { ...ACME, buttonText: 'Settle up, {amount}' }, cleared: { ...ACME, buttonText: null } });
  });
  it('MCP changes and reads it, and its null gives the background back', () => {
    expect({ mcp: seen.mcp, read: seen.mcpRead, cleared: seen.mcpNull, stored: seen.stored }).toEqual({
      mcp: { ...ACME, buttonText: null, background: '#fafaf7' },
      read: { ...ACME, buttonText: null, background: '#fafaf7' },
      cleared: { ...ACME, buttonText: null, background: null },
      stored: { accent: ACME.accent, logoUrl: ACME.logoUrl },
    });
  });
});

const LONG_LOGO = `${CDN}/${'a'.repeat(2000)}.png`;
const REFUSED: [string, Record<string, unknown>, string][] = [
  ['a colour name', { accent: 'red' }, 'accent'],
  ['three-digit hex', { accent: '#fff' }, 'accent'],
  ['eight-digit hex', { accent: '#0b6e4fff' }, 'accent'],
  ['hex with no #', { accent: '0b6e4f' }, 'accent'],
  ['a letter past f', { accent: '#0b6e4g' }, 'accent'],
  ['an empty colour', { accent: '' }, 'accent'],
  ['rgb()', { accent: 'rgb(11, 110, 79)' }, 'accent'],
  ['a CSS variable', { accent: 'var(--accent)' }, 'accent'],
  ['a colour and another declaration', { accent: '#0b6e4f; color: red' }, 'accent'],
  ['a colour marked important', { accent: '#0b6e4f !important' }, 'accent'],
  ['a colour closing the rule', { background: '#f4f1ea} body { display: none' }, 'background'],
  ['a background picture', { background: `url(${CDN}/bg.png)` }, 'background'],
  ['a background declaration', { background: `#f4f1ea; background-image: url(${CDN}/bg.png)` }, 'background'],
  ['a gradient', { background: 'linear-gradient(#fff, #000)' }, 'background'],
  ['transparent', { background: 'transparent' }, 'background'],
  ['a CSS expression', { background: 'expression(alert(1))' }, 'background'],
  ['an http logo', { logoUrl: 'http://cdn.baysidedental.example/logo.png' }, 'logoUrl'],
  ['a javascript: logo', { logoUrl: 'javascript:alert(1)' }, 'logoUrl'],
  ['a data: logo', { logoUrl: `data:image/png;base64,${PNG}` }, 'logoUrl'],
  ['an ftp logo', { logoUrl: 'ftp://cdn.baysidedental.example/logo.png' }, 'logoUrl'],
  ['a logo with a user name and password', { logoUrl: 'https://ada:s3cret@cdn.baysidedental.example/logo.png' }, 'logoUrl'],
  ['a logo with a user name alone', { logoUrl: 'https://ada@cdn.baysidedental.example/logo.png' }, 'logoUrl'],
  ['a logo with a password alone', { logoUrl: 'https://:s3cret@cdn.baysidedental.example/logo.png' }, 'logoUrl'],
  ['a logo as a path', { logoUrl: '/logo.png' }, 'logoUrl'],
  ['a logo with no scheme', { logoUrl: '//cdn.baysidedental.example/logo.png' }, 'logoUrl'],
  ['a logo as a host and path', { logoUrl: 'cdn.baysidedental.example/logo.png' }, 'logoUrl'],
  ['a logo as CSS url()', { logoUrl: `url(${CDN}/logo.png)` }, 'logoUrl'],
  ['a logo with three slashes', { logoUrl: 'https:///cdn.baysidedental.example/logo.png' }, 'logoUrl'],
  ['a logo with a backslash for its slashes', { logoUrl: 'https:\\cdn.baysidedental.example/logo.png' }, 'logoUrl'],
  ['a logo past 2000 characters', { logoUrl: LONG_LOGO }, 'logoUrl'],
  ['words of 41 characters', { buttonText: 'Pay for your whitening session now please' }, 'buttonText'],
  ['words with {total}', { buttonText: 'Pay {total}' }, 'buttonText'],
  ['words with {name}', { buttonText: 'Pay {name} {amount}' }, 'buttonText'],
  ['words with {AMOUNT}', { buttonText: 'Pay {AMOUNT}' }, 'buttonText'],
  ['words with an empty placeholder', { buttonText: 'Pay {}' }, 'buttonText'],
  ['{amount} twice', { buttonText: 'Pay {amount}, then {amount}' }, 'buttonText'],
  ['words of spaces only', { buttonText: '   ' }, 'buttonText'],
  ['empty words', { buttonText: '' }, 'buttonText'],
  ['an input naming no part', {}, 'accent'],
];

describe('refusals', () => {
  const seen: Record<string, { code: string; names: boolean; said: string }> = {};
  const state = { before: null as Theme | null, after: null as Theme | null, rowBefore: null as unknown, rowAfter: null as unknown, entriesBefore: 0, entriesAfter: 0 };
  const edges = { forty: null as Theme | null, plain: null as Theme | null, alone: null as Theme | null, capitals: null as Theme | null };
  const slashless: Record<string, { code: string; names: boolean; said: string }> = {};
  const slashlessState = { before: null as Theme | null, after: null as Theme | null };
  const css = { outcome: '', read: [] as string[], stored: [] as string[], page: [] as string[], alone: '' };
  beforeAll(async () => {
    await setTheme('Acme', ACME);
    state.before = await themeOf();
    state.rowBefore = await rowOf('Acme');
    state.entriesBefore = await entriesIn('Acme');
    for (const [name, input, field] of REFUSED) {
      const out = await owner().call(UPDATE, input);
      seen[name] = { code: code(out), names: paths(out).some((p) => p === field || p.startsWith(`${field}.`)), said: said(out).slice(0, 200) };
    }
    state.after = await themeOf();
    state.rowAfter = await rowOf('Acme');
    state.entriesAfter = await entriesIn('Acme');

    const withCss = await owner().call(UPDATE, { accent: '#0b6e50', css: 'body { display: none }' });
    css.outcome = code(withCss);
    css.read = Object.keys(await themeOf()).sort();
    css.stored = Object.keys((await rowOf('Acme'))?.theme ?? {}).sort();
    const who = await person(h, 'Ottoline', 'Ferreira');
    const invoice = await sendInvoice(h, who, [['Night guard', 210]]);
    css.page = Object.keys(ok<{ theme: Theme }>(await visitor(h).call('payments.invoice-pages.get', { token: tokenOf(invoice.payUrl) }), 'opening the pay page').theme).sort();
    css.alone = code(await owner().call(UPDATE, { css: 'body { display: none }' }));

    edges.forty = await setTheme('Acme', { buttonText: 'Pay for your whitening session now pleas' });
    edges.plain = await setTheme('Acme', { buttonText: 'Pay now' });
    edges.alone = await setTheme('Acme', { buttonText: '{amount}' });
    edges.capitals = await setTheme('Acme', { logoUrl: 'HTTPS://cdn.baysidedental.example/acme/logo.png' });
    await setTheme('Acme', ACME);

    slashlessState.before = await themeOf();
    for (const given of SLASHLESS) {
      const out = await owner().call(UPDATE, { logoUrl: given });
      slashless[given] = { code: code(out), names: paths(out).includes('logoUrl'), said: said(out).slice(0, 200) };
    }
    slashlessState.after = await themeOf();
  }, LONG);

  for (const [name, , field] of REFUSED) {
    it(`${name} is invalid_input naming ${field}`, () => {
      expect(seen[name], seen[name]?.said).toEqual({ code: 'invalid_input', names: true, said: seen[name]?.said });
    });
  }
  it('none of them wrote anything: the theme, its row and version, and the Activity log are as before', () => {
    expect({ theme: state.after, row: state.rowAfter, entries: state.entriesAfter }).toEqual({ theme: state.before, row: state.rowBefore, entries: state.entriesBefore });
  });
  it('CSS under a name of its own is taken nowhere: the read, the stored settings and the pay page hold the four parts alone, and CSS alone is refused', () => {
    const four = ['accent', 'background', 'buttonText', 'logoUrl'];
    expect({ read: css.read, stored: css.stored, page: css.page, alone: css.alone, outcome: ['ok', 'invalid_input'].includes(css.outcome) }).toEqual({ read: four, stored: four, page: four, alone: 'invalid_input', outcome: true });
  });
  it('words of exactly 40 characters, words with no placeholder and {amount} alone are taken', () => {
    expect([edges.forty?.buttonText, edges.plain?.buttonText, edges.alone?.buttonText]).toEqual(['Pay for your whitening session now pleas', 'Pay now', '{amount}']);
  });
  it('a logo whose scheme is in capitals (HTTPS://…), which a browser reads as https, is taken as written', () => {
    expect(edges.capitals?.logoUrl).toBe('HTTPS://cdn.baysidedental.example/acme/logo.png');
  });
  it('regression: a logo written without its slashes (https:cdn…, https:/cdn…) is refused on logoUrl and the theme is unchanged', () => {
    expect({ refused: slashless, after: slashlessState.after }).toEqual({
      refused: Object.fromEntries(SLASHLESS.map((given) => [given, { code: 'invalid_input', names: true, said: slashless[given]?.said }])),
      after: slashlessState.before,
    });
  });
});

interface Refusal {
  code: string;
  names: boolean;
  message: string;
}
const refusalOf = (outcome: Outcome): Refusal => ({ code: code(outcome), names: paths(outcome).includes('accent'), message: outcome.ok ? '' : outcome.error.message });

describe('an accent no words read on is refused', () => {
  const seen = {
    grey: {} as Record<string, Refusal>,
    pale: {} as Record<string, Refusal>,
    capitals: null as Refusal | null,
    beside: null as Refusal | null,
    before: { theme: null as Theme | null, row: null as unknown, entries: 0 },
    after: { theme: null as Theme | null, row: null as unknown, entries: 0 },
    readable: null as Theme | null,
    cleared: null as Theme | null,
  };
  beforeAll(async () => {
    await setTheme('Acme', ACME);
    seen.before = { theme: await themeOf(), row: await rowOf('Acme'), entries: await entriesIn('Acme') };
    const surfaces: Record<string, Driver> = {
      REST: owner(),
      CLI: h.as(OWNER, { subAccount: 'Acme' }).driver('cli'),
      MCP: h.assistant(OWNER, { subAccount: 'Acme' }).driver('mcp'),
    };
    for (const [name, driver] of Object.entries(surfaces)) {
      seen.grey[name] = refusalOf(await driver.call(UPDATE, { accent: GREY }));
      seen.pale[name] = refusalOf(await driver.call(UPDATE, { accent: PALE }));
    }
    seen.capitals = refusalOf(await owner().call(UPDATE, { accent: '#8A8A8A' }));
    seen.beside = refusalOf(await owner().call(UPDATE, { accent: GREY, buttonText: 'Pay {amount} today', background: '#ffffff' }));
    seen.after = { theme: await themeOf(), row: await rowOf('Acme'), entries: await entriesIn('Acme') };
    seen.readable = await setTheme('Acme', { accent: '#1d4ed8' });
    seen.cleared = await setTheme('Acme', { accent: null });
    await setTheme('Acme', ACME);
  }, LONG);

  it('a grey (#8a8a8a) is invalid_input on accent over REST, the CLI and MCP, naming the words\' best contrast on it (3.66:1) against the 4.5:1 they need', () => {
    for (const name of ['REST', 'CLI', 'MCP']) {
      const one = seen.grey[name];
      expect({ surface: name, code: one?.code, names: one?.names, ratio: one?.message.includes('3.66:1'), needs: one?.message.includes('4.5:1') }, one?.message).toEqual({ surface: name, code: 'invalid_input', names: true, ratio: true, needs: true });
    }
  });
  it("a pale yellow (#ffeb3b) is invalid_input on accent over REST, the CLI and MCP, naming its contrast against the page's card (1.22:1) against the 3:1 it needs", () => {
    for (const name of ['REST', 'CLI', 'MCP']) {
      const one = seen.pale[name];
      expect({ surface: name, code: one?.code, names: one?.names, ratio: one?.message.includes('1.22:1'), needs: one?.message.includes('3:1'), card: /card/i.test(one?.message ?? '') }, one?.message).toEqual({ surface: name, code: 'invalid_input', names: true, ratio: true, needs: true, card: true });
    }
  });
  it('the grey written in capitals is refused the same way', () => {
    expect({ code: seen.capitals?.code, names: seen.capitals?.names, ratio: seen.capitals?.message.includes('3.66:1') }, seen.capitals?.message).toEqual({ code: 'invalid_input', names: true, ratio: true });
  });
  it('refused beside other parts (words and a background), nothing is written: the theme, its row and version, and the Activity log are as before', () => {
    expect({ code: seen.beside?.code, names: seen.beside?.names, theme: seen.after.theme, row: seen.after.row, entries: seen.after.entries }).toEqual({ code: 'invalid_input', names: true, theme: seen.before.theme, row: seen.before.row, entries: seen.before.entries });
  });
  it('a readable accent is still saved, and null still gives the accent back to the Brand', () => {
    expect({ readable: seen.readable, cleared: seen.cleared }).toEqual({ readable: { ...ACME, accent: '#1d4ed8' }, cleared: { ...ACME, accent: null } });
  });
});

describe('who may change it', () => {
  const seen = { read: null as Theme | null, refused: '', builtInRead: '', builtInUpdate: '', after: null as Theme | null, entries: { before: 0, after: 0 }, allowed: null as Theme | null };
  beforeAll(async () => {
    await setTheme('Acme', ACME);
    seen.entries.before = await entriesIn('Acme');
    const sam = () => rest(h, 'Sam', 'Acme');
    await asRole(h, 'Sam', { rights: { payments: ROLE_ACTIONS.filter((a) => a !== 'manage-settings') } }, async () => {
      seen.read = await themeOf('Acme', sam());
      seen.refused = code(await sam().call(UPDATE, { accent: '#123456' }));
    });
    seen.builtInRead = code(await sam().call(GET, {}));
    seen.builtInUpdate = code(await sam().call(UPDATE, { buttonText: 'Pay me {amount}' }));
    seen.after = await themeOf();
    seen.entries.after = await entriesIn('Acme');
    await asRole(h, 'Sam', { rights: { payments: ['view', 'manage-settings'] } }, async () => {
      seen.allowed = ok<Theme>(await sam().call(UPDATE, { buttonText: 'Pay me {amount}' }), 'Sam with the settings right changing the words');
    });
    await setTheme('Acme', ACME);
  }, LONG);

  it('a User with every Payments right but manage-settings reads the theme and is forbidden to change it', () => {
    expect({ read: seen.read, refused: seen.refused }).toEqual({ read: ACME, refused: 'forbidden' });
  });
  it('the built-in User Role cannot change it either, and nothing was written', () => {
    expect({ update: seen.builtInUpdate, after: seen.after, entries: seen.entries.after }).toEqual({ update: 'forbidden', after: ACME, entries: seen.entries.before });
  });
  it('with view and manage-settings in Payments the same User changes it', () => {
    expect(seen.allowed).toEqual({ ...ACME, buttonText: 'Pay me {amount}' });
  });
});

interface Pages {
  invoice: Theme;
  checkout: Theme;
  linkCheckout: Theme;
  estimate: Theme;
  cardLink: Theme;
  cardConfirm: Theme;
  document: Theme;
}

async function pagesOf(subAccount: string): Promise<Pages> {
  await payAccount(h, subAccount);
  const d = owner(subAccount);
  const v = visitor(h, subAccount);
  const theme = (outcome: Outcome, what: string): Theme => ok<{ theme: Theme }>(outcome, what).theme;
  const who = await person(h, 'Rosalind', `Okafor-${subAccount}`, subAccount);
  const { invoice } = await sentInvoice(h, { subAccount, amount: usd(120) });
  const kit = await product(h, { oneTime: usd(120), subAccount });
  const co = ok<{ id: string }>(await v.call('payments.checkouts.create', { items: [{ priceId: oneTime(kit).id, quantity: 1 }], customer: { email: `buyer-${randomUUID()}@example.com` } }), 'starting a checkout');
  const link = ok<{ url: string }>(await d.call('payments.links.create', { name: 'Whitening deposit', items: [{ priceId: oneTime(kit).id, quantity: 1 }] }), 'making a payment link');
  const fromLink = ok<{ id: string }>(await v.call('payments.checkouts.create', { linkToken: tokenOf(link.url) }), 'opening the payment link');
  const est = ok<{ id: string }>(await d.call('payments.estimates.create', { contactIds: [who.id], lines: [{ description: 'Veneers, upper arch', unitAmount: usd(2400), quantity: 1 }], expiresOn: new Date(h.clock.now() + 30 * DAY).toISOString().slice(0, 10) }), 'drafting an estimate');
  const sentEst = ok<{ estimate: { recipients: { url: string | null }[] } }>(await d.call('payments.estimates.send', { id: est.id, channels: ['email'] }), 'sending it').estimate;
  const card = ok<{ url: string }>(await d.call('payments.card-links.create', { contactId: who.id }), 'making a card link');
  const written = await template(h, { body: prose(clientTree()) }, subAccount);
  const doc = await makeDocument(h, written.id, [{ contactId: who.id }], subAccount);
  const sentDoc = ok<{ documents: Doc[] }>(await d.call('payments.documents.send', { ids: [doc.id], channels: ['email'] }), 'sending the document').documents[0];
  if (!sentDoc) throw new Error('the send answered no document');
  return {
    invoice: theme(await v.call('payments.invoice-pages.get', { token: tokenOf(invoice.payUrl) }), 'the invoice pay page'),
    checkout: theme(await v.call('payments.checkout-pages.get', { checkoutId: co.id }), 'the checkout pay page'),
    linkCheckout: theme(await v.call('payments.checkout-pages.get', { checkoutId: fromLink.id }), "the payment link's pay page"),
    estimate: theme(await v.call('payments.estimate-pages.get', { token: tokenOf(sentEst.recipients[0]?.url ?? '') }), "the estimate's page"),
    cardLink: theme(await v.call('payments.card-links.page', { token: tokenOf(card.url) }), "the card link's page"),
    cardConfirm: theme(await v.call('payments.card-links.confirm', { token: tokenOf(card.url), card: CARD }), "the card link's confirm"),
    document: theme(await v.call('payments.documents.open', { token: tokenOf(linkOf(sentDoc, who.id)) }), 'the document to sign'),
  };
}
const every = (pages: Pages | null): Theme[] => (pages ? [pages.invoice, pages.checkout, pages.linkCheckout, pages.estimate, pages.cardLink, pages.cardConfirm, pages.document] : []);
const fits = (words: string | undefined, pattern: RegExp): string => (words !== undefined && pattern.test(words) ? 'matches' : (words ?? ''));

describe('every hosted page answers its own Sub-account\'s theme', () => {
  const seen = { acme: null as Pages | null, birch: null as Pages | null, cedar: null as Pages | null, acmeTheme: null as Theme | null, birchTheme: null as Theme | null };
  beforeAll(async () => {
    await setTheme('Acme', ACME);
    await setTheme('Birch', BIRCH);
    seen.acmeTheme = await themeOf('Acme');
    seen.birchTheme = await themeOf('Birch');
    seen.acme = await pagesOf('Acme');
    seen.birch = await pagesOf('Birch');
    seen.cedar = await pagesOf('Cedar');
  }, 2 * LONG);

  it("Acme's seven pages (invoice, checkout, payment link, estimate, card link and its confirm, document) answer Acme's theme", () => {
    expect({ read: seen.acmeTheme, pages: seen.acme }).toEqual({ read: ACME, pages: { invoice: ACME, checkout: ACME, linkCheckout: ACME, estimate: ACME, cardLink: ACME, cardConfirm: ACME, document: ACME } });
  });
  it("Birch's seven pages answer Birch's theme, never Acme's", () => {
    expect({ read: seen.birchTheme, pages: seen.birch }).toEqual({ read: BIRCH, pages: { invoice: BIRCH, checkout: BIRCH, linkCheckout: BIRCH, estimate: BIRCH, cardLink: BIRCH, cardConfirm: BIRCH, document: BIRCH } });
  });
  it("Cedar, with no theme, answers the Brand's look (every part null) on every page, neither Acme's nor Birch's", () => {
    expect(every(seen.cedar)).toEqual(every(seen.cedar).map(() => NONE));
    expect(every(seen.cedar).length).toBe(7);
  });
});

const rgb = (hex: string): string => `rgb(${parseInt(hex.slice(1, 3), 16)}, ${parseInt(hex.slice(3, 5), 16)}, ${parseInt(hex.slice(5, 7), 16)})`;
function contrast(a: string, b: string): number {
  const lum = (css: string): number => {
    const m = /^rgba?\((\d+),\s*(\d+),\s*(\d+)/.exec(css);
    if (!m) return Number.NaN;
    const [r, g, bl] = [m[1], m[2], m[3]].map((x) => {
      const c = Number(x) / 255;
      return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
    }) as [number, number, number];
    return 0.2126 * r + 0.7152 * g + 0.0722 * bl;
  };
  const [hi, lo] = [lum(a), lum(b)].sort((x, y) => y - x) as [number, number];
  return Math.round(((hi + 0.05) / (lo + 0.05)) * 100) / 100;
}

interface Styled {
  backgroundColor: string;
  color: string;
}
const styleOf = (target: Locator): Promise<Styled> =>
  target.evaluate((el) => {
    const style = (globalThis as unknown as { getComputedStyle(e: unknown): Styled }).getComputedStyle(el);
    return { backgroundColor: style.backgroundColor, color: style.color };
  });
interface Img {
  complete: boolean;
  naturalWidth: number;
  addEventListener(type: string, listener: () => void, options: { once: boolean }): void;
}
const loaded = (img: Locator): Promise<boolean> =>
  img.evaluate((el) => {
    const i = el as unknown as Img;
    if (i.complete) return i.naturalWidth > 0;
    return new Promise<boolean>((resolve) => {
      i.addEventListener('load', () => resolve(i.naturalWidth > 0), { once: true });
      i.addEventListener('error', () => resolve(false), { once: true });
    });
  });

interface Look {
  background: string;
  accent: string;
  logo: string | null;
  name?: string | undefined;
  logoLoaded: boolean;
  logoAboveCard: boolean;
  button: string;
  words: string;
  wordsColour: string;
  readable: boolean;
}

async function lookOf(page: Page, testId: string, button: Locator): Promise<Look> {
  const frame = page.getByTestId(testId);
  await button.waitFor({ state: 'visible', timeout: WAIT });
  await page.waitForTimeout(500);
  const background = (await styleOf(frame)).backgroundColor;
  const accent = await frame.evaluate((el) => (globalThis as unknown as { getComputedStyle(e: unknown): { getPropertyValue(name: string): string } }).getComputedStyle(el).getPropertyValue('--accent').trim().toLowerCase());
  const logo = frame.locator('img[data-testid="visitor-logo"]');
  const hasLogo = (await logo.count()) > 0;
  const logoLoaded = hasLogo ? await loaded(logo) : false;
  const logoBox = hasLogo ? await logo.boundingBox() : null;
  const cardBox = hasLogo ? await frame.locator('img[data-testid="visitor-logo"] + *').boundingBox() : null;
  const business = frame.locator('[data-testid="visitor-business"]');
  const colours = await styleOf(button);
  return {
    background,
    accent,
    logo: hasLogo ? await logo.getAttribute('src') : null,
    name: (await business.count()) > 0 ? ((await business.textContent()) ?? '') : undefined,
    logoLoaded,
    logoAboveCard: logoBox !== null && cardBox !== null && logoBox.y + logoBox.height <= cardBox.y,
    button: colours.backgroundColor,
    words: ((await button.textContent()) ?? '').replace(/\s+/g, ' ').trim(),
    wordsColour: colours.color,
    readable: contrast(colours.color, colours.backgroundColor) >= 4.5,
  };
}

describe('the pay pages, in a browser on the Brand\'s host', () => {
  const seen = {
    brandLogo: '' as string,
    cedar: null as Look | null,
    acmeInvoice: null as Look | null,
    acmeCheckout: null as Look | null,
    placeOrder: '',
    birchInvoice: null as Look | null,
    amount: '',
    radioAccent: '',
  };
  beforeAll(async () => {
    ok(await rest(h, OWNER, null).call('brands.update', { id: h.world.brand(BRAND).id, colours: { primary: BRAND_PRIMARY, background: BRAND_BACKGROUND }, logo: { contentType: 'image/png', contentBase64: PNG } }), "giving Harbor Digital its own look");
    seen.brandLogo = ok<{ logoUrl: string | null }>(await owner('Cedar').call('brands.theme.get', {}), "reading the Brand's look").logoUrl ?? '';
    await setTheme('Acme', ACME);
    await setTheme('Birch', BIRCH);
    const browser = await h.browser();
    const host = h.world.brand(BRAND).host;
    const tab = async (path: string): Promise<Page> => {
      const page = await browser.page({ host });
      await page.route(`${CDN}/**`, (route) => route.fulfill({ status: 200, contentType: 'image/png', body: Buffer.from(PNG, 'base64') }));
      await page.goto(`https://${host}${path}`);
      return page;
    };
    const invoicePage = async (invoice: Invoice): Promise<Look> => {
      const page = await tab(new URL(invoice.payUrl).pathname);
      const look = await lookOf(page, 'invoice-pay', page.locator('[data-testid="invoice-pay"] button[type="submit"]'));
      await page.close();
      return look;
    };

    const { invoice: cedarInvoice } = await sentInvoice(h, { subAccount: 'Cedar', amount: usd(120) });
    seen.cedar = await invoicePage(cedarInvoice);
    seen.amount = seen.cedar.words.replace(/^Pay /, '');

    const who = await person(h, 'Benedikt', 'Larsson');
    seen.acmeInvoice = await invoicePage(await sendInvoice(h, who, [['Teeth whitening, one session', 120]]));
    const kit = await product(h, { oneTime: usd(120) });
    const co = ok<{ id: string }>(await visitor(h).call('payments.checkouts.create', { items: [{ priceId: oneTime(kit).id, quantity: 1 }], customer: { email: `buyer-${randomUUID()}@example.com` } }), 'starting a checkout');
    ok(await owner().call('payments.manual-methods.update', { methods: [{ method: 'cash', on: true, instructions: 'Pay at the front desk.' }] }), 'switching cash on');
    const page = await tab(`/checkouts/${co.id}`);
    seen.acmeCheckout = await lookOf(page, 'checkout-pay', page.getByTestId('checkout-submit'));
    seen.radioAccent = await page.getByTestId('checkout-way-card').evaluate((el) => (globalThis as unknown as { getComputedStyle(e: unknown): { accentColor: string } }).getComputedStyle(el).accentColor);
    await page.getByTestId('checkout-way-cash').check({ timeout: WAIT });
    await page.waitForTimeout(300);
    seen.placeOrder = ((await page.getByTestId('checkout-submit').textContent()) ?? '').replace(/\s+/g, ' ').trim();
    await page.close();
    ok(await owner().call('payments.manual-methods.update', { methods: [{ method: 'cash', on: false }] }), 'switching cash off');

    const { invoice: birchInvoice } = await sentInvoice(h, { subAccount: 'Birch', amount: usd(120) });
    seen.birchInvoice = await invoicePage(birchInvoice);

  }, 2 * LONG);

  it("with no theme, the page draws the Brand's colour on the pay button and its background, the business's name above the card (never the Brand's logo), and the words \"Pay <amount>\"", () => {
    expect({ ...seen.cedar, brandLogo: seen.brandLogo === '' ? 'none' : 'set' }).toEqual({
      background: rgb(BRAND_BACKGROUND),
      accent: BRAND_PRIMARY,
      logo: null,
      name: 'Cedar',
      logoLoaded: false,
      logoAboveCard: false,
      brandLogo: 'set',
      button: rgb(BRAND_PRIMARY),
      words: `Pay ${seen.amount}`,
      wordsColour: seen.cedar?.wordsColour,
      readable: true,
    });
    expect(seen.amount).toMatch(/120\.00/);
  });
  it("Acme's invoice pay page draws Acme's logo above the card, its background, holds its accent, and the pay button reads in its own wording", () => {
    expect({ ...seen.acmeInvoice, button: undefined, wordsColour: undefined }).toEqual({
      background: rgb(ACME.background ?? ''),
      accent: ACME.accent,
      logo: ACME.logoUrl,
      logoLoaded: true,
      logoAboveCard: true,
      button: undefined,
      words: `Complete my order, ${seen.amount}`,
      wordsColour: undefined,
      readable: true,
    });
  });
  it("Acme's checkout draws the same, its card pay button in the theme's words", () => {
    expect({ ...seen.acmeCheckout, button: undefined, wordsColour: undefined }).toEqual({
      background: rgb(ACME.background ?? ''),
      accent: ACME.accent,
      logo: ACME.logoUrl,
      logoLoaded: true,
      logoAboveCard: true,
      button: undefined,
      words: `Complete my order, ${seen.amount}`,
      wordsColour: undefined,
      readable: true,
    });
  });
  it('paying by cash, the checkout\'s button keeps its own words ("Place order for <amount>")', () => {
    expect(seen.placeOrder).toBe(`Place order for ${seen.amount}`);
  });
  it("Birch's pay page, opened after Acme's, draws Birch's logo, background, accent and words, nothing of Acme's", () => {
    expect({ ...seen.birchInvoice, button: undefined, wordsColour: undefined }).toEqual({
      background: rgb(BIRCH.background ?? ''),
      accent: BIRCH.accent,
      logo: BIRCH.logoUrl,
      logoLoaded: true,
      logoAboveCard: true,
      button: undefined,
      words: `Pay Birch ${seen.amount} now`,
      wordsColour: undefined,
      readable: true,
    });
  });
  it("inside the frame the theme's accent is applied: the checkout's choice of way to pay is drawn in Acme's accent", () => {
    expect(seen.radioAccent).toBe(rgb(ACME.accent ?? ''));
  });
  it("regression: the pay pages' pay button is drawn in the theme's accent, as the preview shows it, with readable words", () => {
    expect({
      acmeInvoice: [seen.acmeInvoice?.button, seen.acmeInvoice?.readable],
      acmeCheckout: [seen.acmeCheckout?.button, seen.acmeCheckout?.readable],
      birchInvoice: [seen.birchInvoice?.button, seen.birchInvoice?.readable],
    }).toEqual({
      acmeInvoice: [rgb(ACME.accent ?? ''), true],
      acmeCheckout: [rgb(ACME.accent ?? ''), true],
      birchInvoice: [rgb(BIRCH.accent ?? ''), true],
    });
  });
});

describe('Settings › Checkout theme', () => {
  const NEW_LOGO = `${CDN}/acme/new-logo.png`;
  const seen = {
    brandLogo: '',
    start: null as { words: string; button: string; background: string; logo: string | null } | null,
    live: null as { words: string; button: string; background: string; logo: string | null; save: string } | null,
    liveRequests: -1,
    liveSaved: null as Theme | null,
    brands: null as { logo: string | null; name: string | null; field: string } | null,
    unreadable: null as { warned: boolean; saveDisabled: boolean; button: string } | null,
    pale: null as { warned: boolean; saveDisabled: boolean } | null,
    enterRequests: -1,
    enterSaved: null as Theme | null,
    saved: null as Theme | null,
    saveRequests: -1,
    undoShown: false,
    undone: null as Theme | null,
    readOnly: null as { notice: boolean; accent: boolean; words: boolean; save: boolean } | null,
    readOnlySaved: null as Theme | null,
  };
  beforeAll(async () => {
    seen.brandLogo = ok<{ logoUrl: string | null }>(await owner('Acme').call('brands.theme.get', {}), "reading the Brand's look").logoUrl ?? '';
    await setTheme('Acme', ACME);
    const browser = await h.browser();
    const open = async (as: string): Promise<{ page: Page; requests: { n: number } }> => {
      const page = await browser.page({ as, subAccount: 'Acme' });
      await page.setViewportSize({ width: 1440, height: 1000 });
      await page.route(`${CDN}/**`, (route) => route.fulfill({ status: 200, contentType: 'image/png', body: Buffer.from(PNG, 'base64') }));
      const requests = { n: 0 };
      page.on('request', (r) => {
        if (r.method() === 'POST' && new URL(r.url()).pathname === UPDATE_PATH) requests.n++;
      });
      await page.goto(browser.path('Acme', 'payments/settings/payment-checkout-theme'));
      await page.getByTestId('checkout-theme-preview').waitFor({ state: 'visible', timeout: WAIT });
      return { page, requests };
    };
    const preview = async (page: Page) => {
      await page.waitForTimeout(300);
      const frame = page.getByTestId('checkout-theme-preview');
      const button = page.getByTestId('checkout-theme-preview-pay');
      const logo = frame.locator('img[data-testid="visitor-logo"]');
      const business = frame.locator('[data-testid="visitor-business"]');
      return {
        words: ((await button.textContent()) ?? '').replace(/\s+/g, ' ').trim(),
        button: (await styleOf(button)).backgroundColor,
        background: (await styleOf(frame)).backgroundColor,
        logo: (await logo.count()) > 0 ? await logo.getAttribute('src') : null,
        name: (await business.count()) > 0 ? ((await business.textContent()) ?? '') : undefined,
      };
    };

    const { page, requests } = await open('Acme Admin');
    seen.start = await preview(page);
    await page.getByTestId('theme-accent').fill('#1d4ed8');
    await page.getByTestId('theme-background').fill('#fdf6e3');
    await page.getByTestId('theme-logo').fill(NEW_LOGO);
    await page.getByTestId('theme-button').fill('Book and pay {amount}');
    seen.live = { ...(await preview(page)), save: (await styleOf(page.getByTestId('checkout-theme-save'))).backgroundColor };
    seen.liveRequests = requests.n;
    seen.liveSaved = await themeOf();
    await page.getByTestId('theme-logo-clear').click({ timeout: WAIT });
    const cleared = await preview(page);
    seen.brands = { logo: cleared.logo, name: cleared.name ?? null, field: await page.getByTestId('theme-logo').inputValue() };
    await page.getByTestId('theme-accent').fill(GREY);
    await page.waitForTimeout(300);
    seen.unreadable = {
      warned: await page.getByTestId('theme-unreadable').isVisible(),
      saveDisabled: await page.getByTestId('checkout-theme-save').isDisabled(),
      button: (await preview(page)).button,
    };
    await page.getByTestId('theme-button').press('Enter');
    await page.getByTestId('theme-accent').press('Enter');
    await page.getByTestId('theme-accent').fill(PALE);
    await page.waitForTimeout(300);
    seen.pale = { warned: await page.getByTestId('theme-unreadable').isVisible(), saveDisabled: await page.getByTestId('checkout-theme-save').isDisabled() };
    await page.getByTestId('theme-accent').press('Enter');
    await page.waitForTimeout(1_500);
    seen.enterRequests = requests.n;
    seen.enterSaved = await themeOf();
    await page.getByTestId('theme-accent').fill('#1d4ed8');
    const answered = page.waitForResponse((r) => new URL(r.url()).pathname === UPDATE_PATH && r.request().method() === 'POST', { timeout: WAIT });
    await page.getByTestId('checkout-theme-save').click({ timeout: WAIT });
    await answered;
    seen.saveRequests = requests.n;
    seen.saved = await themeOf();
    const undoButton = page.getByRole('button', { name: /^undo$/i });
    seen.undoShown = await undoButton.waitFor({ state: 'visible', timeout: WAIT }).then(
      () => true,
      () => false,
    );
    if (seen.undoShown) {
      await undoButton.click();
      for (let i = 0; i < 40; i++) {
        seen.undone = await themeOf();
        if (JSON.stringify(seen.undone) === JSON.stringify(ACME)) break;
        await page.waitForTimeout(250);
      }
    }
    await page.close();
    await setTheme('Acme', ACME);

    await asRole(h, 'Sam', { rights: { payments: ROLE_ACTIONS.filter((a) => a !== 'manage-settings') } }, async () => {
      const { page: samPage } = await open('Sam');
      await samPage.getByTestId('theme-accent').fill('#123456');
      const refused = samPage.waitForResponse((r) => new URL(r.url()).pathname === UPDATE_PATH && r.request().method() === 'POST', { timeout: WAIT });
      await samPage.getByTestId('checkout-theme-save').click({ timeout: WAIT });
      await refused;
      await samPage.getByTestId('settings-read-only').waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
      seen.readOnly = {
        notice: await samPage.getByTestId('settings-read-only').isVisible(),
        accent: await samPage.getByTestId('theme-accent').isDisabled(),
        words: await samPage.getByTestId('theme-button').isDisabled(),
        save: await samPage.getByTestId('checkout-theme-save').isDisabled(),
      };
      await samPage.close();
    });
    seen.readOnlySaved = await themeOf();
  }, 2 * LONG);

  it('opens with the saved theme in its preview: the logo, background, accent and the words with a sample amount', () => {
    expect({ ...seen.start, words: fits(seen.start?.words, /^Complete my order, \S*120\.00$/) }).toEqual({ words: 'matches', button: rgb(ACME.accent ?? ''), background: rgb(ACME.background ?? ''), logo: ACME.logoUrl });
  });
  it('the preview follows each field as it changes, with nothing sent or saved, and its accent stays inside it (Save keeps the app\'s)', () => {
    expect({ live: { ...seen.live, words: fits(seen.live?.words, /^Book and pay \S*120\.00$/) }, requests: seen.liveRequests, saved: seen.liveSaved }).toEqual({
      live: { words: 'matches', button: rgb('#1d4ed8'), background: rgb('#fdf6e3'), logo: NEW_LOGO, save: rgb(BRAND_PRIMARY) },
      requests: 0,
      saved: ACME,
    });
  });
  it('"Use your business logo" empties the logo and the preview shows the business\'s name, never the Brand\'s logo', () => {
    expect({ ...seen.brands, brandLogo: seen.brandLogo === '' ? 'none' : 'set' }).toEqual({ logo: null, name: 'Acme', field: '', brandLogo: 'set' });
  });
  it('an unreadable accent (a grey, or a pale yellow) is warned, Save is disabled, the preview keeps the Brand\'s accent, and Enter sends nothing', () => {
    expect({ unreadable: seen.unreadable, pale: seen.pale, requests: seen.enterRequests, saved: seen.enterSaved }).toEqual({ unreadable: { warned: true, saveDisabled: true, button: rgb(BRAND_PRIMARY) }, pale: { warned: true, saveDisabled: true }, requests: 0, saved: ACME });
  });
  it('Save sends the changed parts once and the theme is then as the form said, the logo the Brand\'s', () => {
    expect({ saved: seen.saved, requests: seen.saveRequests }).toEqual({ saved: { accent: '#1d4ed8', background: '#fdf6e3', logoUrl: null, buttonText: 'Book and pay {amount}' }, requests: 1 });
  });
  it('the save shows Undo, which puts the theme back', () => {
    expect({ shown: seen.undoShown, undone: seen.undone }).toEqual({ shown: true, undone: ACME });
  });
  it('a Role without manage-settings is refused its first save, and the section then reads read only with nothing saved', () => {
    expect({ readOnly: seen.readOnly, saved: seen.readOnlySaved }).toEqual({ readOnly: { notice: true, accent: true, words: true, save: true }, saved: ACME });
  });
});

describe("a Brand with no colour of its own on its pages", () => {
  const APP_ACCENT = '#155eef';
  const seen = { cedar: null as Look | null, acme: null as Look | null };
  beforeAll(async () => {
    ok(await rest(h, OWNER, null).call('brands.update', { id: h.world.brand(BRAND).id, colours: { primary: PALE } }), 'giving Harbor Digital a primary its pages cannot use');
    await setTheme('Acme', ACME);
    const browser = await h.browser();
    const host = h.world.brand(BRAND).host;
    const invoicePage = async (invoice: Invoice): Promise<Look> => {
      const page = await browser.page({ host });
      await page.route(`${CDN}/**`, (route) => route.fulfill({ status: 200, contentType: 'image/png', body: Buffer.from(PNG, 'base64') }));
      await page.goto(`https://${host}${new URL(invoice.payUrl).pathname}`);
      const look = await lookOf(page, 'invoice-pay', page.locator('[data-testid="invoice-pay"] button[type="submit"]'));
      await page.close();
      return look;
    };
    seen.cedar = await invoicePage((await sentInvoice(h, { subAccount: 'Cedar', amount: usd(120) })).invoice);
    seen.acme = await invoicePage(await sendInvoice(h, await person(h, 'Annika', 'Lindqvist'), [['Hygienist visit', 120]]));
  }, 2 * LONG);

  it("with no theme (Cedar), the pay button is the app's own accent, not the Brand's pale primary", () => {
    expect({ accent: seen.cedar?.accent, button: seen.cedar?.button, readable: seen.cedar?.readable }).toEqual({ accent: APP_ACCENT, button: rgb(APP_ACCENT), readable: true });
  });
  it("Acme's themed pay button is still in the theme's accent, with readable words", () => {
    expect({ accent: seen.acme?.accent, button: seen.acme?.button, readable: seen.acme?.readable }).toEqual({ accent: ACME.accent, button: rgb(ACME.accent ?? ''), readable: true });
  });
});
