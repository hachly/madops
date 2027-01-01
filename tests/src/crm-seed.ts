// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { INDEXES, indexUid, meili, searchIndexFromEnv } from '@mados/search';
import pg from 'pg';
import type { Harness } from './index.ts';
import { ok, rest } from './records.ts';

export { ok, rest };

export const ADMIN = 'Acme Admin';

const FIRST_NAMES = [
  'Eve', 'Peter', 'Helen', 'Rene', 'Steve', 'Jeremy', 'Chloe', 'Ethan', 'Grace', 'Kate',
  'Lee', 'Mae', 'Pete', 'Rose', 'Wes', 'Abe', 'Elena', 'Felix', 'Irene', 'Joel',
  'Ada', 'Bob', 'Cy', 'Dora', 'Finn', 'Gus', 'Hugo', 'Ivan', 'Jon', 'Kai',
  'Liam', 'Mia', 'Nora', 'Omar', 'Paul', 'Quinn', 'Ravi', 'Sofia', 'Tom', 'Yara',
] as const;
const LAST_NAMES = [
  'Archer', 'Baker', 'Carter', 'Dalton', 'Ellis', 'Fowler', 'Garcia', 'Hughes', 'Iqbal', 'Jensen',
  'Khan', 'Lopez', 'Moreau', 'Nakamura', 'Okafor', 'Patel', 'Quigley', 'Rossi', 'Silva', 'Tanaka',
  'Usman', 'Varga', 'Walsh', 'Xu', 'Young', 'Zimmer', 'Abbott', 'Brooks', 'Cohen', 'Dubois',
  'Evans', 'Fischer', 'Gray', 'Hayes', 'Ivanov', 'Jones', 'Kowalski', 'Lambert', 'Murphy', 'Novak',
] as const;
const CITIES = ['Paris', 'Lyon', 'Austin', 'Denver', 'Leeds', 'Porto', 'Turin', 'Ghent', 'Cork', 'Bergen'] as const;

const CONTACT_PREFIX = '00000000-0000-7000-8000-';
const COMPANY_PREFIX = '00000000-0000-7000-9000-';
const LINK_PREFIX = '00000000-0000-7000-a000-';
const hex = (i: number) => i.toString(16).padStart(12, '0');
export const contactId = (i: number) => `${CONTACT_PREFIX}${hex(i)}`;
const sqlId = (prefix: string, i: string) => `('${prefix}' || lpad(to_hex(${i}), 12, '0'))::uuid`;

export const emailOf = (i: number) => `p${i}@mail${i % 1000}.example`;
export const codeOf = (i: number) => `IC-${i % 5000}`;
export const companyOf = (i: number, companies: number) => (i % companies) + 1;
export const companyName = (j: number) => (j % 2 === 1 ? `Northwind Corp ${j}` : `Fabrikam Labs ${j}`);

interface SeedSize {
  contacts: number;
  companies: number;
  linked: number;
  valued: number;
}

interface Seeded extends SeedSize {
  subAccountId: string;
  accountId: string;
  field: { id: string; key: string };
  seconds: number;
}

async function chunked(pool: pg.Pool, total: number, chunks: number, sql: (lo: number, hi: number) => string, params: unknown[] = []): Promise<void> {
  const size = Math.ceil(total / chunks);
  const parts: Promise<unknown>[] = [];
  for (let lo = 1; lo <= total; lo += size) {
    const hi = Math.min(total, lo + size - 1);
    parts.push(
      (async () => {
        const client = await pool.connect();
        try {
          await client.query(`SET session_replication_role = replica`);
          await client.query(sql(lo, hi), params);
        } finally {
          await client.query(`RESET session_replication_role`).catch(() => undefined);
          client.release();
        }
      })(),
    );
  }
  await Promise.all(parts);
}

export async function seedAcme(h: Harness, size: SeedSize, subAccount = 'Acme'): Promise<Seeded> {
  const started = Date.now();
  const place = h.world.subAccount(subAccount);
  const admin = rest(h, ADMIN, subAccount);

  const field = ok<{ id: string; key: string }>(await admin.call('custom-fields.create', { kind: 'contact', name: 'Internal code', type: 'text' }), 'adding the field');
  const template = ok<{ id: string }>(await admin.call('contacts.create', { firstName: 'Template', email: 'template.scale@example.com' }), 'adding the template Contact');
  ok(await admin.call('companies.create', { name: 'Template Corp', domain: 'template-scale.example' }), 'adding the template Company');
  ok(await admin.call('companies.contacts.link', { contactIds: [template.id], domain: 'template-scale.example' }), 'linking the template');
  const link = (
    await h.pools.admin.query<{ label_id: string; from_id: string }>(
      `SELECT label_id, from_id FROM record_links WHERE sub_account_id = $1 AND (from_id = $2 OR to_id = $2) AND deleted_at IS NULL`,
      [place.id, template.id],
    )
  ).rows[0];
  if (!link) throw new Error('companies.contacts.link left no record_links row to copy');
  const contactIsFrom = link.from_id === template.id;

  const pool = new pg.Pool({ connectionString: h.database.admin, max: 16 });
  try {
    const S = `'${place.id}'::uuid`;
    const A = `'${place.accountId}'::uuid`;
    const cid = sqlId(CONTACT_PREFIX, 'i');
    const coid = sqlId(COMPANY_PREFIX, 'j');
    const at = (n: string) => `timestamptz '2026-01-01 00:00:00+00' + ${n} * interval '1 second'`;
    const email = `'p' || i || '@mail' || (i % 1000) || '.example'`;
    const phone = `'+1404' || lpad(i::text, 7, '0')`;
    const company = `((i % ${size.companies}) + 1)`;
    const n = 8;
    const names = [FIRST_NAMES, LAST_NAMES, CITIES];

    await Promise.all([
      chunked(pool, size.contacts, n, (lo, hi) => `INSERT INTO records (sub_account_id, account_id, kind, id, created_at)
        SELECT ${S}, ${A}, 'contact', ${cid}, ${at('i')} FROM generate_series(${lo}, ${hi}) i`),
      chunked(pool, size.companies, 2, (lo, hi) => `INSERT INTO records (sub_account_id, account_id, kind, id, created_at)
        SELECT ${S}, ${A}, 'company', ${coid}, ${at('j')} FROM generate_series(${lo}, ${hi}) j`),
    ]);
    await Promise.all([
      chunked(pool, size.contacts, n, (lo, hi) => `INSERT INTO contacts (sub_account_id, account_id, id, first_name, last_name, email, phone, emails, phones, city)
        SELECT ${S}, ${A}, ${cid}, ($1::text[])[(i * 7) % 40 + 1], ($2::text[])[(i * 13) % 40 + 1], e, p,
          jsonb_build_array(jsonb_build_object('value', e, 'label', null, 'primary', true)),
          jsonb_build_array(jsonb_build_object('value', p, 'label', null, 'primary', true)),
          ($3::text[])[i % 10 + 1]
        FROM (SELECT i, ${email} AS e, ${phone} AS p FROM generate_series(${lo}, ${hi}) i) s`, names),
      chunked(pool, size.contacts, n, (lo, hi) => `INSERT INTO record_state (sub_account_id, account_id, record_id, kind, fields)
        SELECT ${S}, ${A}, ${cid}, 'contact', CASE WHEN i <= ${size.valued} THEN jsonb_build_object('${field.id}', 'IC-' || (i % 5000)) ELSE '{}'::jsonb END
        FROM generate_series(${lo}, ${hi}) i`),
      chunked(pool, size.contacts, n, (lo, hi) => `INSERT INTO contact_values (sub_account_id, account_id, kind, value, contact_id)
        SELECT ${S}, ${A}, k, CASE WHEN k = 'email' THEN ${email} ELSE ${phone} END, ${cid}
        FROM generate_series(${lo}, ${hi}) i CROSS JOIN (VALUES ('email'), ('phone')) v(k)`),
      chunked(pool, size.valued, n, (lo, hi) => `INSERT INTO custom_field_index (sub_account_id, account_id, field_id, record_id, position, kind, index_type, value_text)
        SELECT ${S}, ${A}, '${field.id}'::uuid, ${cid}, 0, 'contact', 'text', 'IC-' || (i % 5000) FROM generate_series(${lo}, ${hi}) i`),
      chunked(pool, size.companies, 2, (lo, hi) => `INSERT INTO companies (sub_account_id, account_id, id, name, domain)
        SELECT ${S}, ${A}, ${coid}, CASE WHEN j % 2 = 1 THEN 'Northwind Corp ' ELSE 'Fabrikam Labs ' END || j, 'co' || j || '.example'
        FROM generate_series(${lo}, ${hi}) j`),
      chunked(pool, size.companies, 2, (lo, hi) => `INSERT INTO record_state (sub_account_id, account_id, record_id, kind)
        SELECT ${S}, ${A}, ${coid}, 'company' FROM generate_series(${lo}, ${hi}) j`),
      chunked(pool, size.linked, n, (lo, hi) => {
        const contact = cid;
        const to = sqlId(COMPANY_PREFIX, company);
        const [from, other] = contactIsFrom ? [contact, to] : [to, contact];
        return `INSERT INTO record_links (sub_account_id, account_id, id, from_id, to_id, label_id, created_at)
          SELECT ${S}, ${A}, ${sqlId(LINK_PREFIX, 'i')}, ${from}, ${other}, '${link.label_id}'::uuid, ${at('i')} FROM generate_series(${lo}, ${hi}) i`;
      }),
    ]);
    const tables = ['records', 'contacts', 'record_state', 'contact_values', 'custom_field_index', 'companies', 'record_links', 'search_values'];
    await Promise.all(tables.map((t) => pool.query(`VACUUM (ANALYZE) ${t}`)));
  } finally {
    await pool.end();
  }
  return { ...size, subAccountId: place.id, accountId: place.accountId, field, seconds: Math.round((Date.now() - started) / 1000) };
}

export async function bootedAt(h: Harness): Promise<string> {
  const { rows } = await h.pools.admin.query<{ now: string }>('SELECT now()::text AS now');
  return rows[0]?.now ?? '-infinity';
}

export async function settled(h: Harness, since: string, what: string, capMs = 900_000): Promise<void> {
  const index = searchIndexFromEnv(process.env, h.pools.migrator.options);
  const uids = INDEXES.map((name) => indexUid(index, name)).join(',');
  const started = performance.now();
  let quiet = 0;
  let last: string;
  for (;;) {
    const { rows } = await h.pools.admin.query<{ relay: string }>(
      `SELECT r.relay FROM outbox_relay_positions r
        WHERE r.updated_at >= $1::timestamptz
          AND (r.target IS NOT NULL OR EXISTS (SELECT 1 FROM outbox_events e WHERE NOT pg_visible_in_snapshot(e.txid, r.base)))`,
      [since],
    );
    const tasks = await meili<{ results: unknown[] }>(index, 'GET', `/tasks?statuses=enqueued,processing&indexUids=${uids}&limit=1`).catch(() => ({ results: [] }));
    last = `relays behind: ${rows.map((r) => r.relay).join(', ') || 'none'}; search tasks left: ${tasks.results.length > 0 ? 'some' : 'none'}`;
    quiet = rows.length === 0 && tasks.results.length === 0 ? quiet + 1 : 0;
    if (quiet >= 3) break;
    if (performance.now() - started > capMs) throw new Error(`the background work never caught up before ${what} (${last})`);
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
}

export async function lanes(n: number, width: number, fn: (i: number) => Promise<void>): Promise<void> {
  let next = 0;
  await Promise.all(
    Array.from({ length: width }, async () => {
      for (let i = next++; i < n; i = next++) await fn(i);
    }),
  );
}
