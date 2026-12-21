// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import type { Locator } from '@playwright/test';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Driver, Harness, Outcome } from '../src/index.ts';
import { OWNER, bootPayments, code, ok, rest, said, usd, type Money } from './attack-payments.ts';
import { STAFF_ACTIONS, asRole } from './attack-records.ts';

const LONG = 5 * 60_000;
const WAIT = 30_000;

interface Row {
  row: number;
  outcome: 'added' | 'updated' | 'rejected';
  productId: string | null;
  reason: string | null;
}
interface Job {
  id: string;
  status: string;
  rows: number;
  added: number;
  updated: number;
  rejected: number;
  rejectedFileId: string | null;
  undone: boolean;
  results?: Row[];
}
interface Price {
  id: string;
  amount: Money;
  recurring: { interval: string; every: number } | null;
  active: boolean;
}
interface Variant {
  id: string;
  options: Record<string, string>;
  sku: string;
  stock: number | null;
  price: Money | null;
}
interface Product {
  id: string;
  name: string;
  description: string | null;
  imageUrl: string | null;
  collection: string | null;
  seo: { title: string | null; description: string | null; handle: string | null };
  prices: Price[];
  options: { option: string; values: string[] }[];
  variants: Variant[];
  deletedAt: string | null;
}

let h: Harness;
beforeAll(async () => {
  h = await bootPayments();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const owner = (subAccount = 'Acme') => rest(h, OWNER, subAccount);
const tag = () => randomUUID().slice(0, 6);
const b64 = (text: string) => Buffer.from(text).toString('base64');
const cellOf = (value: string) => (/[",\n\r]/.test(value) ? `"${value.replace(/"/g, '""')}"` : value);
const csv = (rows: readonly (readonly string[])[]) => `${rows.map((r) => r.map(cellOf).join(',')).join('\n')}\n`;

let files = 0;
const startInput = (text: string, mapping: Record<string, string | null>, extra: Record<string, unknown> = {}) => ({ fileName: `catalogue-${++files}.csv`, contentBase64: b64(text), mapping, ...extra });
const start = (d: Driver, text: string, mapping: Record<string, string | null>, extra: Record<string, unknown> = {}): Promise<Outcome> => d.call('payments.products.import.start', startInput(text, mapping, extra));

async function imported(d: Driver, text: string, mapping: Record<string, string | null>, extra: Record<string, unknown> = {}): Promise<Job> {
  const started = ok<Job>(await start(d, text, mapping, extra), 'importing');
  return ok<Job>(await d.call('payments.products.import.get', { id: started.id, results: true }), 'reading the import');
}

const counts = (job: Job) => ({ status: job.status, rows: job.rows, added: job.added, updated: job.updated, rejected: job.rejected, undone: job.undone });
const outcomes = (job: Job) => (job.results ?? []).map((r) => `${r.row} ${r.outcome}`);
const reasonOf = (job: Job, row: number) => job.results?.find((r) => r.row === row)?.reason ?? '';
const productOf = (job: Job, row: number) => job.results?.find((r) => r.row === row)?.productId ?? null;

async function product(id: string, subAccount = 'Acme'): Promise<Product> {
  return ok<Product>(await owner(subAccount).call('payments.products.get', { id }), 'reading a product');
}
async function named(name: string, subAccount = 'Acme'): Promise<Product[]> {
  return ok<{ products: Product[] }>(await owner(subAccount).call('payments.products.list', { query: name, limit: 200 }), 'listing products').products.filter((p) => p.name === name);
}
async function only(name: string, subAccount = 'Acme'): Promise<Product> {
  const found = await named(name, subAccount);
  if (found.length !== 1) throw new Error(`${found.length} products are named ${name}`);
  return found[0] as Product;
}
async function made(name: string, prices: Record<string, unknown>[], extra: Record<string, unknown> = {}, variants?: { options?: { option: string; values: string[] }[]; variants: Record<string, unknown>[] }, subAccount = 'Acme'): Promise<Product> {
  const p = ok<Product>(await owner(subAccount).call('payments.products.create', { name, prices, ...extra }), `adding ${name}`);
  if (!variants) return p;
  return ok<Product>(await owner(subAccount).call('payments.products.update', { id: p.id, ...(variants.options ? { options: variants.options } : {}), variants: variants.variants }), `giving ${name} its variants`);
}

const priceText = (p: Price) => `${p.amount.amountMicros / 1_000_000} ${p.amount.currency}${p.recurring ? ` every ${p.recurring.every} ${p.recurring.interval}` : ''}`;
const onSale = (p: Product) => p.prices.filter((x) => x.active).map(priceText);
const variantText = (v: Variant) => `${Object.entries(v.options).map(([o, value]) => `${o}=${value}`).join(' ')} ${v.sku} ${v.stock ?? '-'} ${v.price ? v.price.amountMicros / 1_000_000 : '-'}`.trim();
const variantsOf = (p: Product) => p.variants.map(variantText).sort();

async function entryOf(importId: string): Promise<string> {
  const { rows } = await h.pools.admin.query<{ entry_id: string | null }>('SELECT entry_id FROM payments.product_imports WHERE id = $1', [importId]);
  const id = rows[0]?.entry_id;
  if (!id) throw new Error(`the import ${importId} names no entry`);
  return id;
}
async function entriesAbout(ids: readonly string[]): Promise<string[]> {
  const { rows } = await h.pools.admin.query<{ id: string }>('SELECT DISTINCT entry_id::text AS id FROM activity_log_lines WHERE record_id::text = ANY ($1::text[]) ORDER BY 1', [[...ids]]);
  return rows.map((r) => r.id);
}

async function download(d: Driver, fileId: string): Promise<string> {
  const { url } = ok<{ url: string }>(await d.call('records.files.link', { fileId }), 'linking the file');
  const response = await h.fetch(url, { method: 'GET', headers: {} });
  if (response.status !== 200) throw new Error(`the file host answered ${response.status}`);
  return response.text();
}
function parse(text: string): string[][] {
  const rows: string[][] = [];
  let row: string[] = [];
  let cell = '';
  let quoted = false;
  for (let i = 0; i < text.length; i++) {
    const c = text[i] ?? '';
    if (quoted) {
      if (c === '"' && text[i + 1] === '"') {
        cell += '"';
        i++;
      } else if (c === '"') quoted = false;
      else cell += c;
    } else if (c === '"') quoted = true;
    else if (c === ',') {
      row.push(cell);
      cell = '';
    } else if (c === '\n') {
      row.push(cell);
      rows.push(row);
      row = [];
      cell = '';
    } else if (c !== '\r') cell += c;
  }
  if (cell !== '' || row.length > 0) {
    row.push(cell);
    rows.push(row);
  }
  return rows;
}

const MAP = { Name: 'name', Price: 'price' } as const;

describe('a clean file', () => {
  it(
    'adds each product with its one-time and recurring prices (money as the Sub-account writes it, the same price twice once), variants from two option columns (options in column order, values in row order) with their SKU and stock, a variant price only where it differs from the first, and an https picture kept as given; over MCP and the CLI too',
    async () => {
      const t = tag();
      const picture = `https://cdn.example.com/products/guide-${t}.png?w=800&fit=crop`;
      const text = csv([
        ['Name', 'Description', 'Price', 'Interval', 'Every', 'Size', 'Colour', 'SKU', 'Stock', 'Image'],
        [`Trail guide ${t}`, 'Printed, waterproof', '49.00', '', '', '', '', '', '', picture],
        [`Trail guide ${t}`, '', '19.00', 'month', '', '', '', '', '', ''],
        [`Trail guide ${t}`, '', '$1,200.50', 'year', '2', '', '', '', '', ''],
        [`trail guide ${t}`, '', '49', 'one-time', '', '', '', '', '', ''],
        [`Rain shell ${t}`, '', '120.00', '', '', 'M', 'Red', `SHELL-M-RED-${t}`, '5', ''],
        ['', '', '120.00', '', '', 'L', 'Red', `SHELL-L-RED-${t}`, '3', ''],
        ['', '', '135.00', '', '', 'L', 'Blue', `SHELL-L-BLUE-${t}`, '0', ''],
      ]);
      const job = await imported(owner(), text, { Name: 'name', Description: 'description', Price: 'price', Interval: 'interval', Every: 'every', Size: 'option', Colour: 'option', SKU: 'sku', Stock: 'stock', Image: 'imageUrl' });
      const guide = await only(`Trail guide ${t}`);
      const shell = await only(`Rain shell ${t}`);
      const assistant = h.assistant(OWNER, { subAccount: 'Acme' }).driver('mcp');
      const cli = h.as(OWNER, { subAccount: 'Acme' }).driver('cli');
      const byMcp = ok<Job>(await start(assistant, csv([['Name', 'Price', 'Interval'], [`Camp lantern ${t}`, '24.50', ''], [`Camp lantern ${t}`, '3.00', 'week']]), { Name: 'name', Price: 'price', Interval: 'interval' }), 'importing over MCP');
      const byCli = ok<Job>(await start(cli, csv([['Name', 'Price'], [`Kettle ${t}`, '31.00']]), MAP), 'importing over the CLI');
      const mcpRead = ok<Job>(await cli.call('payments.products.import.get', { id: byMcp.id, results: true }), 'reading the MCP import over the CLI');
      const cliRead = ok<Job>(await assistant.call('payments.products.import.get', { id: byCli.id, results: true }), 'reading the CLI import over MCP');
      expect({
        job: { ...counts(job), rejectedFileId: job.rejectedFileId },
        outcomes: outcomes(job),
        products: (job.results ?? []).map((r) => (r.productId === guide.id ? 'guide' : r.productId === shell.id ? 'shell' : r.productId)),
        guide: { description: guide.description, imageUrl: guide.imageUrl, onSale: onSale(guide), options: guide.options, variants: variantsOf(guide) },
        shell: { onSale: onSale(shell), options: shell.options, variants: variantsOf(shell) },
        mcp: [counts(mcpRead), onSale(await only(`Camp lantern ${t}`))],
        cli: [counts(cliRead), outcomes(cliRead), onSale(await only(`Kettle ${t}`))],
      }).toEqual({
        job: { status: 'finished', rows: 7, added: 2, updated: 0, rejected: 0, undone: false, rejectedFileId: null },
        outcomes: ['1 added', '2 added', '3 added', '4 added', '5 added', '6 added', '7 added'],
        products: ['guide', 'guide', 'guide', 'guide', 'shell', 'shell', 'shell'],
        guide: { description: 'Printed, waterproof', imageUrl: picture, onSale: ['49 USD', '19 USD every 1 month', '1200.5 USD every 2 year'], options: [], variants: [] },
        shell: {
          onSale: ['120 USD'],
          options: [
            { option: 'Size', values: ['M', 'L'] },
            { option: 'Colour', values: ['Red', 'Blue'] },
          ],
          variants: [`Size=L Colour=Blue SHELL-L-BLUE-${t} 0 135`, `Size=L Colour=Red SHELL-L-RED-${t} 3 -`, `Size=M Colour=Red SHELL-M-RED-${t} 5 -`],
        },
        mcp: [{ status: 'finished', rows: 2, added: 1, updated: 0, rejected: 0, undone: false }, ['24.5 USD', '3 USD every 1 week']],
        cli: [{ status: 'finished', rows: 1, added: 1, updated: 0, rejected: 0, undone: false }, ['1 added'], ['31 USD']],
      });
    },
    LONG,
  );

  it(
    "rows with one handle are one product whatever their names, a row with neither name nor handle goes with the product above, and a file of SKUs alone changes each SKU's own product, row by row",
    async () => {
      const t = tag();
      const job = await imported(
        owner(),
        csv([
          ['Handle', 'Name', 'Price', 'Size', 'SKU'],
          [`desk-lamp-${t}`, `Desk lamp ${t}`, '30.00', 'Small', `LAMP-S-${t}`],
          [`desk-lamp-${t}`, `Desk lamp large ${t}`, '45.00', 'Large', `LAMP-L-${t}`],
          ['', '', '45.00', 'Huge', `LAMP-H-${t}`],
        ]),
        { Handle: 'handle', Name: 'name', Price: 'price', Size: 'option', SKU: 'sku' },
      );
      const lamp = await only(`Desk lamp ${t}`);
      const apron = await made(`Linen apron ${t}`, [{ amount: usd(18) }], {}, { variants: [{ options: {}, sku: `APRON-${t}`, stock: 1 }] });
      const skus = await imported(
        owner(),
        csv([
          ['SKU', 'Stock'],
          [`LAMP-S-${t}`, '11'],
          [`APRON-${t}`, '4'],
        ]),
        { SKU: 'sku', Stock: 'stock' },
        { updateExisting: true },
      );
      expect({
        job: [counts(job), (job.results ?? []).every((r) => r.productId === lamp.id)],
        lamp: { handle: lamp.seo.handle, onSale: onSale(lamp), options: lamp.options, variants: variantsOf(lamp) },
        largeNamed: (await named(`Desk lamp large ${t}`)).length,
        skus: [counts(skus), outcomes(skus), productOf(skus, 1) === lamp.id, productOf(skus, 2) === apron.id],
        after: [variantsOf(await product(lamp.id)), variantsOf(await product(apron.id))],
      }).toEqual({
        job: [{ status: 'finished', rows: 3, added: 1, updated: 0, rejected: 0, undone: false }, true],
        lamp: { handle: `desk-lamp-${t}`, onSale: ['30 USD'], options: [{ option: 'Size', values: ['Small', 'Large', 'Huge'] }], variants: [`Size=Huge LAMP-H-${t} - 45`, `Size=Large LAMP-L-${t} - 45`, `Size=Small LAMP-S-${t} - -`] },
        largeNamed: 0,
        skus: [{ status: 'finished', rows: 2, added: 0, updated: 2, rejected: 0, undone: false }, ['1 updated', '2 updated'], true, true],
        after: [[`Size=Huge LAMP-H-${t} - 45`, `Size=Large LAMP-L-${t} - 45`, `Size=Small LAMP-S-${t} 11 -`], [`APRON-${t} 4 -`]],
      });
    },
    LONG,
  );
});

describe('rows that cannot be imported', () => {
  it(
    'each bad row is rejected with its reason and the rest are imported; the rejected-rows file holds them as they came after their row and reason, and opens only for whoever ran the import or an agent acting for them',
    async () => {
      const t = tag();
      const header = ['Name', 'Price', 'Currency', 'Interval', 'Every', 'Stock', 'Image', 'Handle', 'Collection', 'TaxCode', 'SeoTitle', 'SeoDescription', 'Size'];
      const line = (name: string, price: string, extra: Partial<Record<(typeof header)[number], string>> = {}) => header.map((column) => (column === 'Name' ? name : column === 'Price' ? price : (extra[column] ?? '')));
      const rows = [
        line('', '5.00'),
        line(`Good one ${t}`, '10.00'),
        line(`Words price ${t}`, 'twelve dollars'),
        line(`Euro price ${t}`, '€49.00'),
        line(`Negative ${t}`, '-5.00'),
        line(`Sub cent ${t}`, '0.005'),
        line(`Fortnightly ${t}`, '10.00', { Interval: 'fortnight' }),
        line(`Every alone ${t}`, '10.00', { Every: '2' }),
        line(`Stock words ${t}`, '10.00', { Stock: 'lots' }),
        line(`Http picture ${t}`, '10.00', { Image: 'http://cdn.example.com/a.png' }),
        line(`Script picture ${t}`, '10.00', { Image: 'javascript:alert(1)' }),
        line(`Not a link ${t}`, '10.00', { Image: 'cdn.example.com/a.png' }),
        line(`Bad handle ${t}`, '10.00', { Handle: 'Not A Handle!' }),
        line(`Long collection ${t}`, '10.00', { Collection: 'c'.repeat(101) }),
        line(`Long tax code ${t}`, '10.00', { TaxCode: 't'.repeat(101) }),
        line(`Long search title ${t}`, '10.00', { SeoTitle: 's'.repeat(201) }),
        line(`Long search text ${t}`, '10.00', { SeoDescription: 'd'.repeat(501) }),
        line(`Shirt ${t}`, '20.00', { Size: 'M' }),
        line(`Shirt ${t}`, '20.00', { Size: 'M' }),
        line('', '10.00', { Handle: `no-name-${t}` }),
        line(`No price ${t}`, ''),
        line(`Bad currency ${t}`, '10.00', { Currency: 'EURO' }),
        line(`Interval only ${t}`, '', { Interval: 'month' }),
      ];
      const expected: Record<number, string> = {
        1: 'The row has no name, and no row above it to go with.',
        3: 'price: "twelve dollars" is not an amount of money',
        4: 'is in another currency (€)',
        5: 'cannot be negative',
        6: "must be a whole number of the currency's smallest unit",
        7: 'interval: "fortnight" is not one-time, day, week, month or year.',
        8: 'every: a one-time price repeats at no interval',
        9: 'stock: "lots" is not a whole number of items.',
        10: 'imageUrl: "http://cdn.example.com/a.png" is not an https address.',
        11: 'imageUrl: "javascript:alert(1)" is not an https address.',
        12: 'imageUrl: "cdn.example.com/a.png" is not an https address.',
        13: 'handle: "Not A Handle!" is not a handle',
        14: 'collection: at most 100 characters.',
        15: 'taxCode: at most 100 characters.',
        16: 'seoTitle: at most 200 characters.',
        17: 'seoDescription: at most 500 characters.',
        19: 'Row 18 is the same variant (Size: M).',
        20: 'A new product needs a name.',
        21: `No price ${t} has no price: a new product needs one.`,
        22: 'currency: "EURO" is not a three-letter currency code.',
        23: 'price: an interval or a currency was given with no price.',
      };
      const job = await imported(owner(), csv([header, ...rows]), {
        Name: 'name',
        Price: 'price',
        Currency: 'currency',
        Interval: 'interval',
        Every: 'every',
        Stock: 'stock',
        Image: 'imageUrl',
        Handle: 'handle',
        Collection: 'collection',
        TaxCode: 'taxCode',
        SeoTitle: 'seoTitle',
        SeoDescription: 'seoDescription',
        Size: 'option',
      });
      const kept = ok<{ products: Product[] }>(await owner().call('payments.products.list', { query: t, limit: 200 }), 'listing what was imported').products.map((p) => p.name).sort();
      const shirt = await only(`Shirt ${t}`);
      const fileId = job.rejectedFileId ?? '';
      const file = parse(await download(owner(), fileId));
      const asAgent = await download(h.assistant(OWNER, { subAccount: 'Acme' }).driver('mcp'), fileId);
      const others = await Promise.all([rest(h, 'Admin of Harbor').call('records.files.link', { fileId }), rest(h, 'Acme Admin').call('records.files.link', { fileId }), owner('Birch').call('records.files.link', { fileId })]);
      const rejectedRows = Object.keys(expected).map(Number);
      expect(
        {
          job: counts(job),
          outcomes: outcomes(job),
          reasons: rejectedRows.map((row) => [row, reasonOf(job, row).includes(expected[row] ?? '?')]),
          kept,
          shirt: variantsOf(shirt).length,
          header: file[0],
          rows: file.slice(1).map((r) => r[0]),
          reasonsInFile: file.slice(1).every((r) => r[1] === reasonOf(job, Number(r[0]))),
          asCame: [file.find((r) => r[0] === '4')?.slice(2), file.find((r) => r[0] === '11')?.slice(2), file.find((r) => r[0] === '14')?.slice(2)],
          agentSameFile: asAgent === (await download(owner(), fileId)),
          others: others.map(code),
        },
        rejectedRows.map((row) => `${row}: ${reasonOf(job, row)}`).join(' | '),
      ).toEqual({
        job: { status: 'finished', rows: 23, added: 2, updated: 0, rejected: 21, undone: false },
        outcomes: rows.map((_, i) => `${i + 1} ${i + 1 === 2 || i + 1 === 18 ? 'added' : 'rejected'}`),
        reasons: rejectedRows.map((row) => [row, true]),
        kept: [`Good one ${t}`, `Shirt ${t}`],
        shirt: 1,
        header: ['row', 'reason', ...header],
        rows: rejectedRows.map(String),
        reasonsInFile: true,
        asCame: [rows[3], rows[10], rows[13]],
        agentSameFile: true,
        others: ['not_found', 'not_found', 'not_found'],
      });
    },
    LONG,
  );

  it(
    'a file none of whose rows can be imported is refused naming each row, and writes no product, no import and no Activity log entry; a file that is not CSV, a header with no rows, a mapping the file does not fit and a file past the size every in-call import takes are refused saying what to do',
    async () => {
      const t = tag();
      const count = async () => {
        const { rows } = await h.pools.admin.query<{ entries: number; imports: number }>(
          `SELECT (SELECT count(*)::int FROM activity_log WHERE action = 'payments.products.import.start') AS entries, (SELECT count(*)::int FROM payments.product_imports) AS imports`,
        );
        return rows[0];
      };
      const before = await count();
      const none = await start(owner(), csv([['Name', 'Price'], [`Unpriced lamp ${t}`, 'about twelve'], [`Negative lamp ${t}`, '-1.00'], ['', '']]), MAP);
      const after = await count();
      const listed = ok<{ products: Product[] }>(await owner().call('payments.products.list', { query: t }), 'listing').products.length;
      const notCsv = await owner().call('payments.products.import.start', { fileName: 'catalogue.xlsx', contentBase64: Buffer.concat([Buffer.from('PK\u0003\u0004'), Buffer.alloc(64, 7)]).toString('base64'), mapping: MAP });
      const headerOnly = await start(owner(), 'Name,Price\n', MAP);
      const noColumn = await start(owner(), csv([['Name', 'Price'], [`Lamp ${t}`, '1.00']]), { Title: 'name' });
      const noField = await start(owner(), csv([['Name', 'Price'], [`Lamp ${t}`, '1.00']]), { Name: 'title' });
      const noName = await start(owner(), csv([['Name', 'Price'], [`Lamp ${t}`, '1.00']]), { Price: 'price' });
      const big = await owner().call('payments.products.import.start', { fileName: 'catalogue.csv', contentBase64: 'A'.repeat(140_000_001), mapping: MAP });
      const bound = (tool: string) => (h.registry.get(tool)?.input.shape['contentBase64'] as { maxLength?: number | null } | undefined)?.maxLength ?? null;
      const refusal = (o: Outcome) => (o.ok ? `ok ${said(o)}` : `${o.error.code} ${(o.error.fields ?? []).map((f) => `${f.path}: ${f.message}`).join(' ')}`);
      expect({
        none: refusal(none).replace(/catalogue-\d+/, 'catalogue').replace(/row 1: .*row 2: .*$/, 'row 1: … row 2: …'),
        names: none.ok ? [] : [none.error.message.includes(`row 1: price: "about twelve" is not an amount of money`), none.error.message.includes('row 2: price: The price -$1.00 cannot be negative')],
        written: { entries: after?.entries === before?.entries, imports: after?.imports === before?.imports, listed },
        notCsv: refusal(notCsv),
        headerOnly: refusal(headerOnly).replace(/catalogue-\d+/, 'catalogue'),
        noColumn: refusal(noColumn),
        noField: refusal(noField),
        noName: refusal(noName),
        big: refusal(big),
        bounds: ['payments.products.import.start', 'contacts.import.start', 'companies.import.start', 'custom-objects.import.start'].map(bound),
      }).toEqual({
        none: 'invalid_input contentBase64: No row of catalogue.csv could be imported: row 1: … row 2: …',
        names: [true, true],
        written: { entries: true, imports: true, listed: 0 },
        notCsv: 'invalid_input contentBase64: catalogue.xlsx is not a CSV file; save it as CSV (comma-separated values) and try again.',
        headerOnly: 'invalid_input contentBase64: catalogue.csv has no rows under its header, so there is nothing to import.',
        noColumn: 'invalid_input mapping.Title: The file has no column "Title".',
        noField: 'invalid_input mapping.Name: There is no field "title".',
        noName: 'invalid_input mapping: Map a column to name (or to sku, to change products already there by their SKU).',
        big: 'invalid_input contentBase64: Use at most 140000000 characters.',
        bounds: [140_000_000, 140_000_000, 140_000_000, 140_000_000],
      });
    },
    LONG,
  );
});

describe('matching products already there', () => {
  it(
    'a product matches by the SKU of one of its variants before its name; SKUs of two products, and a name two products share, are rejected naming both; a product in the trash is never matched; two groups of one file matching one product: the second is rejected',
    async () => {
      const t = tag();
      const tote = await made(`Canvas tote ${t}`, [{ amount: usd(25) }], {}, { options: [{ option: 'Colour', values: ['Natural'] }], variants: [{ options: { Colour: 'Natural' }, sku: `TOTE-${t}`, stock: 5 }] });
      const wallet = await made(`Leather wallet ${t}`, [{ amount: usd(40) }]);
      const apron = await made(`Linen apron ${t}`, [{ amount: usd(18) }], {}, { variants: [{ options: {}, sku: `APRON-${t}`, stock: 1 }] });
      const mugs = [await made(`Enamel mug ${t}`, [{ amount: usd(12) }]), await made(`Enamel mug ${t}`, [{ amount: usd(12) }])];
      const banner = await made(`Old banner ${t}`, [{ amount: usd(15) }], {}, { variants: [{ options: {}, sku: `BANNER-${t}`, stock: 7 }] });
      ok(await owner().call('payments.products.delete', { id: banner.id }), 'putting the banner in the trash');
      const job = await imported(
        owner(),
        csv([
          ['Name', 'Price', 'Colour', 'SKU', 'Stock'],
          [`Leather wallet ${t}`, '', 'Natural', `TOTE-${t}`, '9'],
          [`Two holders ${t}`, '30.00', 'Natural', `APRON-${t}`, '1'],
          [`Two holders ${t}`, '30.00', 'Blue', `TOTE-${t}`, '1'],
          [`Enamel mug ${t}`, '13.00', '', '', ''],
          [`Old banner ${t}`, '15.00', '', `BANNER-${t}`, '2'],
        ]),
        { Name: 'name', Price: 'price', Colour: 'option', SKU: 'sku', Stock: 'stock' },
        { updateExisting: true },
      );
      const twice = await imported(
        owner(),
        csv([
          ['Name', 'Handle', 'SKU', 'Stock', 'Price'],
          [`Linen apron ${t}`, '', '', '', '19.00'],
          ['', `apron-again-${t}`, `APRON-${t}`, '3', ''],
        ]),
        { Name: 'name', Handle: 'handle', SKU: 'sku', Stock: 'stock', Price: 'price' },
        { updateExisting: true },
      );
      const trashed = ok<Product>(await owner().call('payments.products.get', { id: banner.id, trash: true }), 'reading the banner in the trash');
      const banners = await named(`Old banner ${t}`);
      const toteAfter = await product(tote.id);
      const walletAfter = await product(wallet.id);
      const apronAfter = await product(apron.id);
      expect(
        {
          outcomes: outcomes(job),
          bySku: productOf(job, 1) === tote.id,
          tote: variantsOf(toteAfter),
          wallet: [walletAfter.name, onSale(walletAfter)],
          two: [2, 3].map((row) => /^Its SKUs belong to 2 products: .+ and .+\.$/.test(reasonOf(job, row)) && reasonOf(job, row).includes(`Linen apron ${t} (${apron.id})`) && reasonOf(job, row).includes(`Canvas tote ${t} (${tote.id})`)),
          mug: reasonOf(job, 4),
          mugs: await Promise.all(mugs.map(async (m) => onSale(await product(m.id)))),
          banner: { added: productOf(job, 5) !== null && productOf(job, 5) !== banner.id, live: banners.map((b) => [b.id === productOf(job, 5), variantsOf(b)]), trashed: [trashed.deletedAt !== null, variantsOf(trashed)] },
          twice: [outcomes(twice), reasonOf(twice, 2)],
          apron: [onSale(apronAfter), variantsOf(apronAfter)],
        },
        `${outcomes(job).join(', ')} | ${(job.results ?? []).map((r) => r.reason).join(' | ')}`,
      ).toEqual({
        outcomes: ['1 updated', '2 rejected', '3 rejected', '4 rejected', '5 added'],
        bySku: true,
        tote: [`Colour=Natural TOTE-${t} 9 -`],
        wallet: [`Leather wallet ${t}`, ['40 USD']],
        two: [true, true],
        mug: `2 products are named Enamel mug ${t}: ${mugs.map((m) => m.id).sort().join(', ')}; give a SKU one of them has to say which.`,
        mugs: [['12 USD'], ['12 USD']],
        banner: { added: true, live: [[true, [`BANNER-${t} 2 -`]]], trashed: [true, [`BANNER-${t} 7 -`]] },
        twice: [['1 updated', '2 rejected'], `Row 1 already changes Linen apron ${t} (${apron.id}).`],
        apron: [['18 USD', '19 USD'], [`APRON-${t} 1 -`]],
      });
    },
    LONG,
  );

  it(
    'without updateExisting a product already there is rejected naming it and how it matched, and the rest of the file is imported',
    async () => {
      const t = tag();
      const apron = await made(`Linen apron ${t}`, [{ amount: usd(18) }], {}, { variants: [{ options: {}, sku: `APRON-${t}`, stock: 1 }] });
      const job = await imported(
        owner(),
        csv([
          ['Name', 'Price', 'SKU', 'Stock'],
          ['', '', `APRON-${t}`, '6'],
          [`Linen apron ${t}`, '21.00', '', ''],
          [`Wool scarf ${t}`, '22.00', '', ''],
        ]),
        { Name: 'name', Price: 'price', SKU: 'sku', Stock: 'stock' },
      );
      const after = await product(apron.id);
      expect({ outcomes: outcomes(job), reasons: [reasonOf(job, 1), reasonOf(job, 2)], apron: [onSale(after), variantsOf(after)], scarf: onSale(await only(`Wool scarf ${t}`)) }).toEqual({
        outcomes: ['1 rejected', '2 rejected', '3 added'],
        reasons: [`Linen apron ${t} (${apron.id}) is already in the catalogue (matched by the SKU APRON-${t}); import with updateExisting to change it.`, `Linen apron ${t} (${apron.id}) is already in the catalogue (matched by its name); import with updateExisting to change it.`],
        apron: [['18 USD'], [`APRON-${t} 1 -`]],
        scarf: ['22 USD'],
      });
    },
    LONG,
  );

  it(
    "Birch's products are never matched or touched by Acme's import, even with Birch's name and SKU; Acme's import and its rejected rows are not found from Birch",
    async () => {
      const t = tag();
      const birch = await made(`Shared blanket ${t}`, [{ amount: usd(30) }], {}, { variants: [{ options: {}, sku: `BLANKET-${t}`, stock: 6 }] }, 'Birch');
      const job = await imported(
        owner(),
        csv([
          ['Name', 'Price', 'SKU', 'Stock'],
          ['', '', `BLANKET-${t}`, '2'],
          [`Shared blanket ${t}`, '35.00', `BLANKET-${t}`, '1'],
        ]),
        { Name: 'name', Price: 'price', SKU: 'sku', Stock: 'stock' },
        { updateExisting: true },
      );
      const acme = await only(`Shared blanket ${t}`);
      const birchAfter = await product(birch.id, 'Birch');
      const fromBirch = [
        await owner('Birch').call('payments.products.import.get', { id: job.id }),
        await owner('Birch').call('records.files.link', { fileId: job.rejectedFileId ?? '' }),
        await owner().call('payments.products.get', { id: birch.id }),
      ];
      expect({ outcomes: outcomes(job), skuAlone: reasonOf(job, 1), acme: [acme.id !== birch.id, productOf(job, 2) === acme.id, onSale(acme), variantsOf(acme)], birch: [birchAfter.name, onSale(birchAfter), variantsOf(birchAfter)], fromBirch: fromBirch.map(code) }).toEqual({
        outcomes: ['1 rejected', '2 added'],
        skuAlone: 'A new product needs a name.',
        acme: [true, true, ['35 USD'], [`BLANKET-${t} 1 -`]],
        birch: [`Shared blanket ${t}`, ['30 USD'], [`BLANKET-${t} 6 -`]],
        fromBirch: ['not_found', 'not_found', 'not_found'],
      });
    },
    LONG,
  );
});

describe('updating products already there', () => {
  it(
    "with updateExisting an empty cell blanks nothing, the prices on sale stay with their ids and the file's new ones are added, the variants stay and the file's are added or changed by their options, and a handle another product has is rejected naming it",
    async () => {
      const t = tag();
      const boots = await made(
        `Hiking boots ${t}`,
        [{ amount: usd(89) }, { amount: usd(9), recurring: { interval: 'month', every: 1 } }],
        { description: 'Full-grain leather', collection: 'Footwear' },
        {
          options: [{ option: 'Size', values: ['8', '9'] }],
          variants: [
            { options: { Size: '8' }, sku: `BOOT-8-${t}`, stock: 4 },
            { options: { Size: '9' }, sku: `BOOT-9-${t}`, stock: 2 },
          ],
        },
      );
      await made(`Trail socks ${t}`, [{ amount: usd(6) }], { seo: { handle: `socks-${t}` } });
      const pricesBefore = Object.fromEntries(boots.prices.map((p) => [priceText(p), p.id]));
      const job = await imported(
        owner(),
        csv([
          ['Name', 'Description', 'Price', 'Interval', 'Size', 'SKU', 'Stock', 'Collection', 'Image'],
          [`Hiking boots ${t}`, '', '99.00', '', '', '', '', '', ''],
          [`Hiking boots ${t}`, '', '9.00', 'month', '', '', '', '', ''],
          [`Hiking boots ${t}`, '', '', '', '9', '', '7', '', ''],
          [`Hiking boots ${t}`, '', '', '', '10', `BOOT-10-${t}`, '1', '', ''],
        ]),
        { Name: 'name', Description: 'description', Price: 'price', Interval: 'interval', Size: 'option', SKU: 'sku', Stock: 'stock', Collection: 'collection', Image: 'imageUrl' },
        { updateExisting: true },
      );
      const after = await product(boots.id);
      const handles = await imported(
        owner(),
        csv([
          ['Name', 'Price', 'Handle'],
          [`Hiking boots ${t}`, '', `socks-${t}`],
          [`Gaiters ${t}`, '14.00', `socks-${t}`],
          [`Water bottle ${t}`, '11.00', `bottle-${t}`],
        ]),
        { Name: 'name', Price: 'price', Handle: 'handle' },
        { updateExisting: true },
      );
      const handled = await product(boots.id);
      expect({
        job: [counts(job), outcomes(job), (job.results ?? []).every((r) => r.productId === boots.id)],
        kept: { description: after.description, collection: after.collection, imageUrl: after.imageUrl },
        onSale: onSale(after),
        sameIds: after.prices.filter((p) => p.active && pricesBefore[priceText(p)] !== undefined).every((p) => p.id === pricesBefore[priceText(p)]),
        options: after.options,
        variants: variantsOf(after),
        handles: [outcomes(handles), reasonOf(handles, 1), reasonOf(handles, 2), handled.seo.handle, (await only(`Water bottle ${t}`)).seo.handle, (await named(`Gaiters ${t}`)).length],
      }).toEqual({
        job: [{ status: 'finished', rows: 4, added: 0, updated: 1, rejected: 0, undone: false }, ['1 updated', '2 updated', '3 updated', '4 updated'], true],
        kept: { description: 'Full-grain leather', collection: 'Footwear', imageUrl: null },
        onSale: ['89 USD', '9 USD every 1 month', '99 USD'],
        sameIds: true,
        options: [{ option: 'Size', values: ['8', '9', '10'] }],
        variants: [`Size=10 BOOT-10-${t} 1 -`, `Size=8 BOOT-8-${t} 4 -`, `Size=9 BOOT-9-${t} 7 -`],
        handles: [
          ['1 rejected', '2 rejected', '3 added'],
          `seo.handle: Another product's page address already ends with "socks-${t}". Choose another handle.`,
          `seo.handle: Another product's page address already ends with "socks-${t}". Choose another handle.`,
          null,
          `bottle-${t}`,
          0,
        ],
      });
    },
    LONG,
  );
});

describe('rights', () => {
  it(
    'a Role without Payments rights may neither import products nor read an import; one that may add products but not edit them is refused updateExisting and writes nothing, and may still add',
    async () => {
      const t = tag();
      const boots = await made(`Trail runners ${t}`, [{ amount: usd(120) }], {}, { variants: [{ options: {}, sku: `RUN-${t}`, stock: 3 }] });
      const ownersImport = await imported(owner(), csv([['Name', 'Price'], [`Owner's cap ${t}`, '15.00']]), MAP);
      const update = csv([
        ['Name', 'Price', 'SKU', 'Stock'],
        [`Trail runners ${t}`, '130.00', `RUN-${t}`, '9'],
        [`Running vest ${t}`, '45.00', '', ''],
      ]);
      const noPayments = await asRole(h, 'Kim', { rights: { contacts: STAFF_ACTIONS } }, async () => [
        await start(rest(h, 'Kim'), csv([['Name', 'Price'], [`Kim's hat ${t}`, '9.00']]), MAP),
        await rest(h, 'Kim').call('payments.products.import.get', { id: ownersImport.id }),
      ]);
      const noEdit = await asRole(h, 'Kim', { rights: { payments: ['view', 'create'] } }, async () => [await start(rest(h, 'Kim'), update, { Name: 'name', Price: 'price', SKU: 'sku', Stock: 'stock' }, { updateExisting: true }), await start(rest(h, 'Kim'), csv([['Name', 'Price'], [`Kim's vest ${t}`, '44.00']]), MAP)]);
      const after = await product(boots.id);
      expect({ noPayments: noPayments.map(code), noEdit: noEdit.map(code), runners: [onSale(after), variantsOf(after)], written: [(await named(`Kim's hat ${t}`)).length, (await named(`Running vest ${t}`)).length, (await named(`Kim's vest ${t}`)).length] }, [...noPayments, ...noEdit].map(said).join(' | ')).toEqual({
        noPayments: ['forbidden', 'forbidden'],
        noEdit: ['forbidden', 'ok'],
        runners: [['120 USD'], [`RUN-${t} 3 -`]],
        written: [0, 0, 1],
      });
    },
    LONG,
  );
});

describe('two imports at once', () => {
  it(
    'two imports of the same new products in one Sub-account at once never both add them: one waits, then finds and changes what the other added',
    async () => {
      const t = tag();
      const text = csv([
        ['Name', 'Price', 'SKU', 'Stock'],
        [`Bird feeder ${t}`, '28.00', `FEEDER-${t}`, '4'],
        [`Bird bath ${t}`, '64.00', `BATH-${t}`, '2'],
      ]);
      const mapping = { Name: 'name', Price: 'price', SKU: 'sku', Stock: 'stock' };
      const both = await Promise.all([start(owner(), text, mapping, { updateExisting: true }), start(owner(), text, mapping, { updateExisting: true })]);
      const added = both.map((o) => (o.ok ? `${(o.data as Job).added} added ${(o.data as Job).updated} updated` : said(o))).sort();
      const plain = await Promise.all([start(owner(), csv([['Name', 'Price'], [`Plant stand ${t}`, '33.00']]), MAP), start(owner(), csv([['Name', 'Price'], [`Plant stand ${t}`, '33.00']]), MAP)]);
      expect({ added, counts: [(await named(`Bird feeder ${t}`)).length, (await named(`Bird bath ${t}`)).length, (await named(`Plant stand ${t}`)).length], plain: plain.map(code).sort() }, plain.map(said).join(' | ')).toEqual({
        added: ['0 added 2 updated', '2 added 0 updated'],
        counts: [1, 1, 1],
        plain: ['invalid_input', 'ok'],
      });
    },
    LONG,
  );
});

describe('cells a spreadsheet would run', () => {
  it(
    "a cell our exports wrote inert ('=…) comes back without its apostrophe; a formula cell is kept as its text and never worked out (a price of =49+1 is no amount); and the rejected-rows file writes every such cell inert again",
    async () => {
      const t = tag();
      const link = `=HYPERLINK("https://evil.example/collect","Open") ${t}`;
      const job = await imported(
        owner(),
        csv([
          ['Name', 'Price', 'Description'],
          [`'=SUM(A1:A3) ${t}`, '5.00', "'+44 20 7946 0000"],
          [link, '6.00', '=1+1'],
          [`Formula price ${t}`, '=49+1', '@SUM(1)'],
        ]),
        { Name: 'name', Price: 'price', Description: 'description' },
      );
      const sum = await named(`=SUM(A1:A3) ${t}`);
      const hyperlink = await named(link);
      const file = parse(await download(owner(), job.rejectedFileId ?? ''));
      expect({
        outcomes: outcomes(job),
        sum: sum.map((p) => [p.description, onSale(p)]),
        hyperlink: hyperlink.map((p) => [p.description, onSale(p)]),
        price: reasonOf(job, 3),
        file: file.slice(1),
      }).toEqual({
        outcomes: ['1 added', '2 added', '3 rejected'],
        sum: [['+44 20 7946 0000', ['5 USD']]],
        hyperlink: [['=1+1', ['6 USD']]],
        price: 'price: "=49+1" is not an amount of money as this Sub-account writes them, such as 1,234.56.',
        file: [['3', 'price: "=49+1" is not an amount of money as this Sub-account writes them, such as 1,234.56.', `Formula price ${t}`, "'=49+1", "'@SUM(1)"]],
      });
    },
    LONG,
  );
});

describe('undo', () => {
  it(
    'the import is one Activity log entry: undoing it takes away the products it added and puts back the one it changed, the import then reads undone, and undoing the undo brings it all back',
    async () => {
      const t = tag();
      const lamp = await made(`Reading lamp ${t}`, [{ amount: usd(55) }], {}, { variants: [{ options: {}, sku: `RLAMP-${t}`, stock: 3 }] });
      const job = await imported(
        owner(),
        csv([
          ['Name', 'Price', 'Interval', 'Size', 'SKU', 'Stock'],
          ['', '60.00', '', '', `RLAMP-${t}`, '8'],
          [`Garden kneeler ${t}`, '14.00', '', '', '', ''],
          [`Garden kneeler ${t}`, '4.00', 'month', '', '', ''],
          [`Seed tray ${t}`, '9.00', '', 'Small', `TRAY-S-${t}`, '10'],
          ['', '9.00', '', 'Large', `TRAY-L-${t}`, '5'],
        ]),
        { Name: 'name', Price: 'price', Interval: 'interval', Size: 'option', SKU: 'sku', Stock: 'stock' },
        { updateExisting: true },
      );
      const kneeler = productOf(job, 2) ?? '';
      const tray = productOf(job, 4) ?? '';
      const entry = await entryOf(job.id);
      const entries = await entriesAbout([kneeler, tray, job.id]);
      const lampOnIt = (await entriesAbout([lamp.variants[0]?.id ?? ''])).includes(entry);
      const undo = ok<{ entryId: string; conflicts: unknown[] }>(await owner().call('activity-log.undo', { entryId: entry }), 'undoing the import');
      const undone = {
        gone: (await Promise.all([owner().call('payments.products.get', { id: kneeler }), owner().call('payments.products.get', { id: tray })])).map(code),
        listed: [(await named(`Garden kneeler ${t}`)).length, (await named(`Seed tray ${t}`)).length],
        lamp: [onSale(await product(lamp.id)), variantsOf(await product(lamp.id))],
        job: ok<Job>(await owner().call('payments.products.import.get', { id: job.id }), 'reading the import').undone,
      };
      const redo = ok<{ conflicts: unknown[] }>(await owner().call('activity-log.undo', { entryId: undo.entryId }), 'undoing the undo');
      const back = {
        kneeler: onSale(await product(kneeler)),
        tray: variantsOf(await product(tray)),
        lamp: [onSale(await product(lamp.id)), variantsOf(await product(lamp.id))],
        job: ok<Job>(await owner().call('payments.products.import.get', { id: job.id }), 'reading the import').undone,
      };
      expect({ outcomes: outcomes(job), entries, lampOnIt, conflicts: undo.conflicts, undone, redo: redo.conflicts, back }).toEqual({
        outcomes: ['1 updated', '2 added', '3 added', '4 added', '5 added'],
        entries: [entry],
        lampOnIt: true,
        conflicts: [],
        undone: { gone: ['not_found', 'not_found'], listed: [0, 0], lamp: [['55 USD'], [`RLAMP-${t} 3 -`]], job: true },
        redo: [],
        back: { kneeler: ['14 USD', '4 USD every 1 month'], tray: [`Size=Large TRAY-L-${t} 5 -`, `Size=Small TRAY-S-${t} 10 -`], lamp: [['55 USD', '60 USD'], [`RLAMP-${t} 8 -`]], job: false },
      });
    },
    LONG,
  );

  async function undoneAfterAChange(t: string) {
    const job = await imported(
      owner(),
      csv([
        ['Name', 'Price', 'Size', 'SKU', 'Stock'],
        [`Patchwork quilt ${t}`, '80.00', 'Single', `QUILT-S-${t}`, '2'],
        ['', '80.00', 'Double', `QUILT-D-${t}`, '1'],
        [`Cushion cover ${t}`, '12.00', '', '', ''],
      ]),
      { Name: 'name', Price: 'price', Size: 'option', SKU: 'sku', Stock: 'stock' },
    );
    const quilt = productOf(job, 1) ?? '';
    const cushion = productOf(job, 3) ?? '';
    ok(await owner().call('payments.products.update', { id: quilt, name: `Patchwork quilt (handmade) ${t}` }), 'renaming the quilt');
    const before = await product(quilt);
    const undo = ok<{ conflicts: { recordId: string; reason: string }[] }>(await owner().call('activity-log.undo', { entryId: await entryOf(job.id) }), 'undoing the import');
    return { job, quilt, cushion, undo, before };
  }
  const sells = (p: Product) => ({ onSale: onSale(p), options: p.options, variants: variantsOf(p) });
  const quiltSells = (t: string) => ({ onSale: ['80 USD'], options: [{ option: 'Size', values: ['Single', 'Double'] }], variants: [`Size=Double QUILT-D-${t} 1 -`, `Size=Single QUILT-S-${t} 2 -`] });

  it(
    'undone once a product it added was changed since, the import leaves that product with its change, names it as edited since and takes the rest away, as the Contacts import does with a Contact edited since',
    async () => {
      const t = tag();
      const { job, quilt, cushion, undo, before } = await undoneAfterAChange(t);
      const left = await owner().call('payments.products.get', { id: quilt });
      expect({
        renamed: [before.name, sells(before)],
        conflicts: undo.conflicts.map((c) => [c.recordId === quilt, c.reason]),
        quilt: left.ok ? (left.data as Product).name : said(left),
        cushion: code(await owner().call('payments.products.get', { id: cushion })),
        undone: ok<Job>(await owner().call('payments.products.import.get', { id: job.id }), 'reading the import').undone,
      }).toEqual({ renamed: [`Patchwork quilt (handmade) ${t}`, quiltSells(t)], conflicts: [[true, 'It was edited since.']], quilt: `Patchwork quilt (handmade) ${t}`, cushion: 'not_found', undone: true });
    },
    LONG,
  );

  it(
    'regression: a product the import added, left standing by its undo because it was edited since, keeps its prices and variants',
    async () => {
      const t = tag();
      const { quilt } = await undoneAfterAChange(t);
      expect(sells(await product(quilt))).toEqual(quiltSells(t));
    },
    LONG,
  );
});

describe('the Products screen', () => {
  const textOf = async (locator: Locator) => ((await locator.textContent({ timeout: WAIT })) ?? '').replace(/\s+/g, ' ').trim();

  it(
    '"Import a CSV file" maps each column with a preview of its first values and offers no custom field, updates a product already there when asked, and ends with the counts and the rejected rows',
    async () => {
      const t = tag();
      ok(await owner().call('custom-fields.create', { kind: 'product', name: `Fabric weight ${t}`, type: 'text' }), 'a custom field of products');
      const throw_ = await made(`Wool throw ${t}`, [{ amount: usd(70) }], {}, { variants: [{ options: {}, sku: `THROW-${t}`, stock: 2 }] });
      const text = csv([
        ['Name', 'Price', 'Size', 'SKU', 'Stock'],
        [`Picnic blanket ${t}`, '40.00', 'M', `PB-M-${t}`, '4'],
        [`Picnic blanket ${t}`, '40.00', 'L', `PB-L-${t}`, '2'],
        [`Wool throw ${t}`, '', '', `THROW-${t}`, '9'],
        [`Broken price ${t}`, 'lots', '', '', ''],
      ]);
      const browser = await h.browser();
      const page = await browser.page({ as: OWNER, subAccount: 'Acme' });
      await page.setViewportSize({ width: 1440, height: 900 });
      await page.goto(browser.path('Acme', 'payments?type=products'));
      await page.getByTestId('products-import-csv').click({ timeout: WAIT });
      const dialog = page.getByTestId('import-dialog');
      await dialog.locator('input[type="file"]').setInputFiles({ name: `catalogue-${t}.csv`, mimeType: 'text/csv', buffer: Buffer.from(text) });
      await dialog.getByTestId('import-column').first().waitFor({ state: 'visible', timeout: WAIT });
      const columns = await Promise.all((await dialog.getByTestId('import-column').all()).map((row) => row.getAttribute('data-column')));
      const preview = await textOf(dialog.locator('[data-testid="import-column"][data-column="Size"] td').nth(1));
      const guessed = await Promise.all(['Name', 'Price', 'SKU', 'Stock', 'Size'].map((c) => textOf(dialog.getByRole('combobox', { name: `Field for ${c}` }))));
      await dialog.getByRole('combobox', { name: 'Field for Size' }).click();
      const offered = (await page.getByRole('option').allTextContents()).map((x) => x.trim());
      await page.getByRole('option', { name: 'Option (named by the column)' }).click();
      await dialog.getByTestId('import-next').click();
      const update = dialog.getByRole('checkbox', { name: 'Update a Record that matches a row' });
      const updateOn = await update.getAttribute('aria-checked', { timeout: WAIT });
      await dialog.getByTestId('import-start').click();
      const result = dialog.getByTestId('import-result');
      await expect.poll(() => textOf(result), { timeout: WAIT }).toMatch(/^Done:/);
      const said_ = await textOf(result);
      const rejectedButton = await dialog.getByRole('button', { name: 'Download rejected rows' }).isVisible();
      const blanket = await only(`Picnic blanket ${t}`);
      expect({
        columns,
        preview,
        guessed,
        offered,
        updateOn,
        said: said_,
        rejectedButton,
        blanket: [onSale(blanket), variantsOf(blanket)],
        throw: variantsOf(await product(throw_.id)),
        broken: (await named(`Broken price ${t}`)).length,
      }).toEqual({
        columns: ['Name', 'Price', 'Size', 'SKU', 'Stock'],
        preview: 'M, L',
        guessed: ['Name', 'Price', 'SKU', 'Stock', 'Skip'],
        offered: [
          'Skip',
          'Name',
          'Description',
          'SKU',
          'Price',
          'Currency',
          'Repeats every (one-time, day, week, month, year)',
          'How many intervals',
          'Option (named by the column)',
          'Stock',
          'Picture address (https)',
          'Collection',
          'Tax code',
          'Search title',
          'Search description',
          'Handle',
          'Sell when out of stock (yes or no)',
        ],
        updateOn: 'true',
        said: 'Done: 1 added, 1 updated, 1 rejected',
        rejectedButton: true,
        blanket: [['40 USD'], [`Size=L PB-L-${t} 2 -`, `Size=M PB-M-${t} 4 -`]],
        throw: [`THROW-${t} 9 -`],
        broken: 0,
      });
    },
    LONG,
  );
});
