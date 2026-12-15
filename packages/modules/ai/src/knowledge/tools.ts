// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Network } from '@mados/code-runtime';
import { databaseNow } from '@mados/db';
import { cancelEvents, DueEvent, scheduleEvent, takeDue } from '@mados/engine';
import { dbOf, invalid, json, kept, notFound, one, parseCsv, placeOf, rows, toCsv, type Place, type RecordUndoTarget } from '@mados/record-core';
import { fixPage, ToolError, uuidv7, type AnyTool, type ToolContext } from '@mados/tools';
import { createHash } from 'node:crypto';
import type { ClientBase } from 'pg';
import * as z from 'zod';
import { pdfText } from '../assistant/prompt.ts';
import { Id, Instant } from '../agents/definition.ts';
import type { Gateway } from '../gateway.ts';
import { AI_PRINCIPALS, EMBED_ESTIMATE, MODULE, SETTINGS_PRINCIPALS, aiTool } from '../tools/shapes.ts';
import { CRAWLER, crawlSite, siteUrl, type CrawledPage } from './crawl.ts';
import {
  BASE_KIND,
  KnowledgeBase,
  KnowledgeSource,
  PAGE_KIND,
  PageOut,
  Passage,
  SOURCE_KIND,
  SiteRefresh,
  TABLE_KIND,
  baseOut,
  cut,
  keepPassages,
  loadBase,
  loadSource,
  nearest,
  sourcesOf,
  sourceLine,
  sourceOut,
  usersOf,
  type PageRow,
  type SiteState,
  type SourceRow,
} from './store.ts';

const EXAMPLE = '0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b';
const COPIED = { snapshots: 'copy', sharedItems: 'link' } as const;
const NOT_COPIED = { snapshots: 'not-applicable', sharedItems: 'not-applicable', reason: "A knowledge base's working state, not setup." } as const;
const MB = 1024 * 1024;
const DOCUMENT_LIMIT = 20 * MB;
const REFRESH_TOOL = 'knowledge-bases.crawl.refresh';
const refreshKey = (sourceId: string) => `kb-refresh:${sourceId}`;
const DAY = 86_400_000;
const PERIOD: Record<Exclude<SiteRefresh, 'never'>, number> = { daily: DAY, weekly: 7 * DAY, monthly: 30 * DAY };

export const SourceInput = z.union([
  z.object({ kind: z.literal('document'), fileName: z.string().min(1).max(300), contentType: z.string().min(1).max(200), contentBase64: z.string().min(1) }),
  z.object({ kind: z.literal('text'), name: z.string().min(1).max(300), text: z.string().min(1).max(2_000_000) }),
  z.object({ kind: z.literal('qa'), question: z.string().min(1).max(2_000), answer: z.string().min(1).max(20_000) }),
]);
type SourceInput = z.output<typeof SourceInput>;

const READABLE = 'PDF, plain text, Markdown, HTML or CSV';

async function documentText(source: Extract<SourceInput, { kind: 'document' }>, path: string): Promise<string> {
  const type = (source.contentType.split(';')[0] ?? '').trim().toLowerCase();
  const bytes = Buffer.from(source.contentBase64, 'base64');
  if (bytes.length > DOCUMENT_LIMIT) throw invalid(path, `${source.fileName} is over the 20 MB a knowledge base reads.`);
  if (type === 'application/pdf') {
    try {
      return await pdfText(new Uint8Array(bytes));
    } catch {
      throw invalid(`${path}.contentBase64`, `${source.fileName} could not be read as a PDF.`);
    }
  }
  if (type === 'text/html') {
    const { convert } = await import('html-to-text');
    return convert(bytes.toString('utf8'), { wordwrap: false });
  }
  if (type.startsWith('text/') || type === 'application/json' || type === 'application/csv') return bytes.toString('utf8');
  throw invalid(`${path}.contentType`, `A knowledge base cannot read ${type || 'that type of'} files (${source.fileName}); add a ${READABLE} file.`);
}

async function addSources(context: ToolContext, gateway: Gateway, db: ClientBase, place: Place, baseId: string, sources: readonly SourceInput[], at = 'sources'): Promise<number> {
  return insertRead(context, gateway, db, place, baseId, await readSources(sources, at));
}

type ReadSource = { row: Omit<SourceRow, 'version' | 'updated_at' | 'removed_at' | 'knowledge_base_id'>; passages: { title: string; text: string }[] };

const sameSource = (r: Pick<SourceRow, 'kind' | 'name' | 'question' | 'answer' | 'file_name' | 'content_type' | 'body'>) => JSON.stringify([r.kind, r.name, r.question, r.answer, r.file_name, r.content_type, r.body]);

async function readSources(sources: readonly SourceInput[], at: string): Promise<ReadSource[]> {
  const read: ReadSource[] = [];
  for (const [n, s] of sources.entries()) {
    const id = uuidv7();
    if (s.kind === 'document') {
      const text = await documentText(s, `${at}.${n}`);
      read.push({ row: { id, kind: 'document', name: s.fileName, question: null, answer: null, file_name: s.fileName, content_type: s.contentType, body: text, site: null, status: 'ready', status_detail: null }, passages: cut(text).map((t) => ({ title: s.fileName, text: t })) });
    } else if (s.kind === 'text') {
      read.push({ row: { id, kind: 'text', name: s.name, question: null, answer: null, file_name: null, content_type: null, body: s.text, site: null, status: 'ready', status_detail: null }, passages: cut(s.text).map((t) => ({ title: s.name, text: t })) });
    } else {
      read.push({ row: { id, kind: 'qa', name: s.question, question: s.question, answer: s.answer, file_name: null, content_type: null, body: '', site: null, status: 'ready', status_detail: null }, passages: [{ title: s.question, text: `${s.question}\n${s.answer}` }] });
    }
  }
  return read;
}

async function insertRead(context: ToolContext, gateway: Gateway, db: ClientBase, place: Place, baseId: string, read: readonly ReadSource[]): Promise<number> {
  const held = new Set(
    (await rows<SourceRow>(db, 'SELECT *, version::text FROM ai_knowledge_sources WHERE sub_account_id = $1 AND account_id = $2 AND knowledge_base_id = $3 AND removed_at IS NULL', [place.subAccountId, place.accountId, baseId])).map(sameSource),
  );
  let added = 0;
  for (const r of read) {
    if (held.has(sameSource(r.row))) continue;
    held.add(sameSource(r.row));
    const row = await insertSource(db, place, baseId, r.row, context.now());
    sourceLine(context, null, row);
    await keepPassages(context, gateway, db, place, { id: row.id, baseId }, r.passages);
    added++;
  }
  return added;
}

async function insertSource(db: ClientBase, place: Place, baseId: string, r: Omit<SourceRow, 'version' | 'updated_at' | 'removed_at' | 'knowledge_base_id'>, now: number): Promise<SourceRow> {
  const row = await one<SourceRow>(
    db,
    `INSERT INTO ai_knowledge_sources (sub_account_id, account_id, id, knowledge_base_id, kind, name, question, answer, file_name, content_type, body, site, status, status_detail, updated_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12::jsonb, $13, $14, to_timestamp($15 / 1000.0)) RETURNING *, version::text`,
    [place.subAccountId, place.accountId, r.id, baseId, r.kind, r.name, r.question, r.answer, r.file_name, r.content_type, r.body, r.site === null ? null : JSON.stringify(r.site), r.status, r.status_detail, now],
  );
  if (!row) throw new Error('a knowledge source came back empty');
  return row;
}

async function removeSources(context: ToolContext, db: ClientBase, place: Place, baseId: string, sourceIds: readonly string[]): Promise<boolean> {
  let changed = false;
  for (const sourceId of [...new Set(sourceIds)]) {
    const before = await one<SourceRow>(db, 'SELECT *, version::text FROM ai_knowledge_sources WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND knowledge_base_id = $4 FOR UPDATE', [
      place.subAccountId,
      place.accountId,
      sourceId,
      baseId,
    ]);
    if (!before || before.removed_at !== null) continue;
    const after = await one<SourceRow>(db, 'UPDATE ai_knowledge_sources SET removed_at = to_timestamp($4 / 1000.0), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *, version::text', [
      place.subAccountId,
      place.accountId,
      sourceId,
      context.now(),
    ]);
    if (after) sourceLine(context, before, after);
    if (before.kind === 'site') await cancelEvents(db, refreshKey(sourceId));
    changed = true;
  }
  return changed;
}

function tableOf(csv: string, at: string): { columns: string[]; rows: string[][] } {
  const parsed = parseCsv(Buffer.from(csv, 'utf8'));
  if (parsed === null || parsed.length === 0) throw invalid(at, 'That is not a CSV file.');
  const [header, ...body] = parsed;
  const columns = (header ?? []).map((c) => c.trim());
  if (columns.length === 0 || columns.some((c) => c === '')) throw invalid(at, 'The first row must name every column.');
  const bad = body.findIndex((r) => r.length !== columns.length);
  if (bad !== -1) {
    const row = body[bad] ?? [];
    throw invalid(at, `Row ${bad + 1} (line ${bad + 2}: ${row.join(', ')}) has ${row.length} column${row.length === 1 ? '' : 's'}; the header has ${columns.length}. Nothing was imported.`);
  }
  return { columns, rows: body };
}

async function importTable(context: ToolContext, gateway: Gateway, db: ClientBase, place: Place, baseId: string, name: string, csv: string, at: string): Promise<TableRow> {
  const { columns, rows: body } = tableOf(csv, at);
  const now = context.now();
  const source = await insertSource(db, place, baseId, { id: uuidv7(), kind: 'table', name, question: null, answer: null, file_name: null, content_type: 'text/csv', body: '', site: null, status: 'ready', status_detail: null }, now);
  sourceLine(context, null, source);
  const table = await one<TableRow>(
    db,
    `INSERT INTO ai_knowledge_tables (sub_account_id, account_id, id, knowledge_base_id, source_id, name, columns, rows, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7::jsonb, $8::jsonb, to_timestamp($9 / 1000.0)) RETURNING *, version::text`,
    [place.subAccountId, place.accountId, uuidv7(), baseId, source.id, name, JSON.stringify(columns), JSON.stringify(body), now],
  );
  if (!table) throw new Error('a table came back empty');
  await keepPassages(context, gateway, db, place, { id: source.id, baseId }, rowPassages({ name, columns, rows: body }));
  context.activity.change({ recordKind: TABLE_KIND, recordId: table.id, before: null, after: json({ name: table.name, columns, rows: body }), versionBefore: null, versionAfter: 1 });
  return table;
}

function baseLine(context: ToolContext, before: { name: string; deleted: boolean; version: number } | null, after: { id: string; name: string; deleted: boolean; version: number }): void {
  context.activity.change({ recordKind: BASE_KIND, recordId: after.id, before: before === null ? null : json({ name: before.name, deleted: before.deleted }), after: json({ name: after.name, deleted: after.deleted }), versionBefore: before?.version ?? null, versionAfter: after.version });
}

function withCrawl(site: SiteState, at: number, error: string | null): SiteState {
  return error === null ? { ...site, lastCrawledAt: new Date(at).toISOString(), lastError: null } : { ...site, lastError: error };
}

const pageHash = (p: { title: string; text: string }) => createHash('sha256').update(`${p.title}\n${p.text}`).digest('hex');

async function placePages(context: ToolContext, gateway: Gateway, db: ClientBase, place: Place, source: SourceRow, crawled: readonly CrawledPage[], skipped: ReadonlySet<string>): Promise<void> {
  const now = context.now();
  const existing = await rows<PageRow>(db, 'SELECT *, version::text FROM ai_knowledge_pages WHERE sub_account_id = $1 AND account_id = $2 AND source_id = $3', [place.subAccountId, place.accountId, source.id]);
  const byUrl = new Map(existing.map((p) => [p.url, p]));
  const seen = new Set<string>();
  for (const page of crawled) {
    seen.add(page.url);
    const hash = pageHash(page);
    const old = byUrl.get(page.url);
    if (old && old.removed_at === null && old.hash === hash) continue;
    if (old?.edited && old.hash === hash) continue;
    const id = old?.id ?? uuidv7();
    await db.query(
      `INSERT INTO ai_knowledge_pages (sub_account_id, account_id, id, source_id, url, title, text, hash, fetched_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, to_timestamp($9 / 1000.0))
       ON CONFLICT (sub_account_id, account_id, id) DO UPDATE SET title = EXCLUDED.title, text = EXCLUDED.text, hash = EXCLUDED.hash, fetched_at = EXCLUDED.fetched_at, removed_at = NULL, edited = false, version = ai_knowledge_pages.version + 1`,
      [place.subAccountId, place.accountId, id, source.id, page.url, page.title, page.text, hash, now],
    );
    await keepPassages(context, gateway, db, place, { id: source.id, baseId: source.knowledge_base_id }, cut(page.text).map((t) => ({ title: page.title, text: t })), id);
  }
  for (const old of existing) {
    if (seen.has(old.url) || skipped.has(old.url) || old.removed_at !== null) continue;
    await db.query('UPDATE ai_knowledge_pages SET removed_at = to_timestamp($4 / 1000.0), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3', [place.subAccountId, place.accountId, old.id, now]);
    await db.query('DELETE FROM ai_knowledge_passages WHERE sub_account_id = $1 AND account_id = $2 AND page_id = $3', [place.subAccountId, place.accountId, old.id]);
  }
}

async function scheduleRefresh(db: ClientBase, source: SourceRow, site: SiteState, now: number): Promise<void> {
  if (site.refresh === 'never') {
    await cancelEvents(db, refreshKey(source.id));
    return;
  }
  await scheduleEvent(db, { key: refreshKey(source.id), type: 'knowledge-bases.refresh', recordKind: 'knowledge-source', recordId: source.id, data: { sourceId: source.id }, at: new Date(now + PERIOD[site.refresh]), now, tool: REFRESH_TOOL });
}

async function saveSite(db: ClientBase, place: Place, source: SourceRow, site: SiteState, status: SourceRow['status'], detail: string | null, now: number): Promise<SourceRow> {
  const row = await one<SourceRow>(
    db,
    `UPDATE ai_knowledge_sources SET site = $4::jsonb, status = $5, status_detail = $6, updated_at = to_timestamp($7 / 1000.0), version = version + 1
      WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *, version::text`,
    [place.subAccountId, place.accountId, source.id, JSON.stringify(site), status, detail, now],
  );
  if (!row) throw notFound();
  return row;
}

async function excludedUrls(db: ClientBase, place: Place, sourceId: string): Promise<Set<string>> {
  const found = await rows<{ url: string }>(db, 'SELECT url FROM ai_knowledge_pages WHERE sub_account_id = $1 AND account_id = $2 AND source_id = $3 AND excluded', [place.subAccountId, place.accountId, sourceId]);
  return new Set(found.map((r) => r.url));
}

const pageOut = (p: PageRow): z.input<typeof PageOut> => ({ id: p.id, sourceId: p.source_id, url: p.url, title: p.title, text: p.text, excluded: p.excluded, edited: p.edited, fetchedAt: p.fetched_at.toISOString() });

export const Table = z.object({ id: Id, knowledgeBaseId: Id, name: z.string(), columns: z.array(z.string()), rows: z.array(z.array(z.string())), updatedAt: Instant });

interface TableRow {
  id: string;
  knowledge_base_id: string;
  source_id: string;
  name: string;
  columns: string[];
  rows: string[][];
  version: string;
  updated_at: Date;
}

const tableOut = (t: TableRow): z.input<typeof Table> => ({ id: t.id, knowledgeBaseId: t.knowledge_base_id, name: t.name, columns: t.columns, rows: t.rows, updatedAt: t.updated_at.toISOString() });

const rowPassages = (t: { name: string; columns: readonly string[]; rows: readonly (readonly string[])[] }) =>
  t.rows.map((r) => ({ title: t.name, text: `${t.name}: ${t.columns.map((c, i) => `${c}: ${r[i] ?? ''}`).join('; ')}` }));

async function loadTable(db: ClientBase, place: Place, id: string, lock = false): Promise<TableRow> {
  const row = await one<TableRow>(
    db,
    `SELECT t.*, t.version::text FROM ai_knowledge_tables t
       JOIN ai_knowledge_sources s ON s.sub_account_id = t.sub_account_id AND s.account_id = t.account_id AND s.id = t.source_id AND s.removed_at IS NULL
       JOIN ai_knowledge_bases b ON b.sub_account_id = t.sub_account_id AND b.account_id = t.account_id AND b.id = t.knowledge_base_id AND b.deleted_at IS NULL
      WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.id = $3${lock ? ' FOR UPDATE OF t' : ''}`,
    [place.subAccountId, place.accountId, id],
  );
  if (!row) throw notFound();
  return row;
}

export interface KnowledgeDeps {
  network: Network | null;
  gateway: Gateway;
}

export function knowledgeTools(deps: KnowledgeDeps): { tools: AnyTool[]; undoTargets: Record<string, RecordUndoTarget> } {
  const create = aiTool({
    name: 'knowledge-bases.create',
    title: 'Create a knowledge base',
    description: 'Makes a knowledge base, optionally with its first documents (PDF, text, Markdown, HTML, CSV), rich text and question-and-answer pairs. AI agents, the assistant and the helpdesk answer from it; one can serve several agents.',
    input: z.object({ name: z.string().trim().min(1).max(200), sources: z.array(SourceInput).max(50).optional() }),
    output: KnowledgeBase,
    tables: ['ai_knowledge_bases', 'ai_knowledge_sources', 'ai_knowledge_passages'],
    actionClass: 'reversible',
    principals: SETTINGS_PRINCIPALS,
    permission: { module: MODULE, action: 'create' },
    copy: COPIED,
    spends: { estimate: () => EMBED_ESTIMATE },
    examples: [{ name: 'FAQ', sources: [{ kind: 'qa', question: 'Do you work Sundays?', answer: 'No' }] }],
    handler: async (input, context) => {
      const db = dbOf(context);
      const place = placeOf(context.tenant);
      const id = uuidv7();
      await db.query('INSERT INTO ai_knowledge_bases (sub_account_id, account_id, id, name, created_at) VALUES ($1, $2, $3, $4, to_timestamp($5 / 1000.0))', [place.subAccountId, place.accountId, id, input.name, context.now()]);
      baseLine(context, null, { id, name: input.name, deleted: false, version: 1 });
      await addSources(context, deps.gateway, db, place, id, input.sources ?? []);
      return baseOut(db, place, await loadBase(db, place, id));
    },
  });

  const get = aiTool({
    name: 'knowledge-bases.get',
    title: 'Read a knowledge base',
    description: 'A knowledge base with its sources (documents, text, pairs, websites with their last crawl, tables with the id their table tools take) and the agents that answer from it.',
    input: z.object({ id: Id }),
    output: KnowledgeBase,
    tables: [],
    actionClass: 'read',
    principals: SETTINGS_PRINCIPALS,
    permission: { module: MODULE, action: 'view' },
    examples: [{ id: EXAMPLE }],
    handler: async (input, context) => {
      const db = dbOf(context);
      const place = placeOf(context.tenant);
      return baseOut(db, place, await loadBase(db, place, input.id));
    },
  });

  const list = aiTool({
    name: 'knowledge-bases.list',
    title: 'List knowledge bases',
    description: "The Sub-account's knowledge bases, by name.",
    input: z.object({ cursor: z.string().max(100).optional(), limit: z.coerce.number().int().min(1).max(200).optional() }),
    output: z.object({ knowledgeBases: z.array(KnowledgeBase), cursor: z.string().nullable() }),
    tables: [],
    actionClass: 'read',
    principals: SETTINGS_PRINCIPALS,
    permission: { module: MODULE, action: 'view' },
    examples: [{}],
    handler: async (input, context) => {
      const db = dbOf(context);
      const place = placeOf(context.tenant);
      const limit = input.limit ?? 50;
      const offset = input.cursor === undefined ? 0 : Math.max(0, Number.parseInt(input.cursor, 10) || 0);
      const found = await rows<{ id: string }>(db, 'SELECT id FROM ai_knowledge_bases WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL ORDER BY lower(name), id LIMIT $3 OFFSET $4', [
        place.subAccountId,
        place.accountId,
        limit + 1,
        offset,
      ]);
      const out = [];
      for (const r of found.slice(0, limit)) out.push(await baseOut(db, place, await loadBase(db, place, r.id)));
      return { knowledgeBases: out, cursor: found.length > limit ? String(offset + limit) : null };
    },
  });

  const add = aiTool({
    name: 'knowledge-bases.sources.add',
    title: 'Add to a knowledge base',
    description: `Adds documents (${READABLE}), rich text or question-and-answer pairs to a knowledge base. Answers use them within a minute. A file that cannot be read is refused, naming its type, and nothing is added; one it holds already, as it is, is left as it is.`,
    input: z.object({ id: Id, sources: z.array(SourceInput).min(1).max(50) }),
    output: KnowledgeBase,
    tables: ['ai_knowledge_sources', 'ai_knowledge_passages'],
    actionClass: 'reversible',
    principals: SETTINGS_PRINCIPALS,
    permission: { module: MODULE, action: 'manage-settings' },
    copy: COPIED,
    spends: { estimate: () => EMBED_ESTIMATE },
    examples: [{ id: EXAMPLE, sources: [{ kind: 'qa', question: 'Do you clean ovens?', answer: 'Yes' }] }],
    handler: async (input, context) => {
      const db = dbOf(context);
      const place = placeOf(context.tenant);
      const base = await loadBase(db, place, input.id, true);
      const added = await addSources(context, deps.gateway, db, place, base.id, input.sources);
      return added > 0 ? baseOut(db, place, base) : kept(context, await baseOut(db, place, base));
    },
  });

  const remove = aiTool({
    name: 'knowledge-bases.sources.remove',
    title: 'Remove from a knowledge base',
    description: 'Removes sources (documents, text, pairs, websites, tables) from a knowledge base; answers stop using them within a minute. A source not in it is left as it is. Undo puts them back.',
    input: z.object({ id: Id, sourceIds: z.array(Id).min(1).max(200) }),
    output: KnowledgeBase,
    tables: ['ai_knowledge_sources'],
    actionClass: 'reversible',
    principals: SETTINGS_PRINCIPALS,
    permission: { module: MODULE, action: 'manage-settings' },
    copy: COPIED,
    examples: [{ id: EXAMPLE, sourceIds: [EXAMPLE] }],
    handler: async (input, context) => {
      const db = dbOf(context);
      const place = placeOf(context.tenant);
      const base = await loadBase(db, place, input.id, true);
      const changed = await removeSources(context, db, place, base.id, input.sourceIds);
      const out = await baseOut(db, place, base);
      return changed ? out : kept(context, out);
    },
  });

  const search = aiTool({
    name: 'knowledge-bases.search',
    title: 'Find what a knowledge base says',
    description:
      'The retrieval tester, and what AI agents answer from: the passages of these knowledge bases nearest a question, best first, each with its source. Changes reach it within a minute. The question is embedded through the AI gateway, charged as AI usage.',
    input: z.object({ ids: z.array(Id).min(1).max(20), query: z.string().min(1).max(2_000), limit: z.coerce.number().int().min(1).max(50).optional() }),
    output: z.object({ passages: z.array(Passage) }),
    tables: ['ai_calls'],
    actionClass: 'irreversible',
    undo: { none: 'A search changes nothing; the model call it made stays charged.' },
    principals: AI_PRINCIPALS,
    permission: { module: MODULE, action: 'view' },
    copy: NOT_COPIED,
    spends: { estimate: () => EMBED_ESTIMATE },
    examples: [{ ids: [EXAMPLE], query: 'Are you open on Sunday?' }],
    handler: async (input, context) => {
      const db = dbOf(context);
      const place = placeOf(context.tenant);
      for (const id of input.ids) await loadBase(db, place, id);
      return { passages: await nearest(context, deps.gateway, db, place, [...new Set(input.ids)], input.query, input.limit ?? 5) };
    },
  });

  const remove_ = aiTool({
    name: 'knowledge-bases.delete',
    title: 'Delete a knowledge base',
    description: 'Deletes a knowledge base. Refused, naming the agent, while a published AI agent answers from it: take it off the agent first.',
    input: z.object({ id: Id }),
    output: KnowledgeBase,
    tables: ['ai_knowledge_bases'],
    actionClass: 'reversible',
    principals: SETTINGS_PRINCIPALS,
    permission: { module: MODULE, action: 'delete' },
    copy: COPIED,
    examples: [{ id: EXAMPLE }],
    handler: async (input, context) => {
      const db = dbOf(context);
      const place = placeOf(context.tenant);
      const base = await loadBase(db, place, input.id, true);
      const users = await usersOf(db, place, base.id, true);
      if (users.length) throw invalid('id', `${users.map((u) => u.name).join(', ')} ${users.length === 1 ? 'is' : 'are'} published and answer${users.length === 1 ? 's' : ''} from '${base.name}'; remove it from ${users.length === 1 ? 'that agent' : 'them'} first.`);
      const version = Number(base.version) + 1;
      await db.query('UPDATE ai_knowledge_bases SET deleted_at = to_timestamp($4 / 1000.0), version = $5 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3', [place.subAccountId, place.accountId, base.id, context.now(), version]);
      baseLine(context, { name: base.name, deleted: false, version: Number(base.version) }, { id: base.id, name: base.name, deleted: true, version });
      const out = await baseOut(db, place, base);
      return { ...out, deletedAt: new Date(context.now()).toISOString() };
    },
  });

  const crawlStart = aiTool({
    name: 'knowledge-bases.crawl.start',
    title: 'Add a website to a knowledge base',
    description:
      "Reads a website into a knowledge base: pages on that site only, up to the page limit (50 unless given), honouring the site's rules for crawlers, then refreshes them daily, weekly (the default), monthly or never. A site whose rules refuse crawlers adds nothing.",
    input: z.object({ id: Id, url: z.string().min(1).max(2_000), pageLimit: z.number().int().min(1).max(5000).optional(), refresh: SiteRefresh.optional() }),
    output: z.object({ knowledgeBase: KnowledgeBase, sourceId: Id }),
    tables: ['ai_knowledge_sources', 'ai_knowledge_pages', 'ai_knowledge_passages'],
    actionClass: 'reversible',
    principals: SETTINGS_PRINCIPALS,
    permission: { module: MODULE, action: 'manage-settings' },
    copy: COPIED,
    spends: { estimate: () => EMBED_ESTIMATE },
    examples: [{ id: EXAMPLE, url: 'https://www.cleaning.example/', refresh: 'weekly' }],
    handler: async (input, context) => {
      const network = deps.network;
      if (network === null) throw new ToolError({ code: 'internal', message: 'This server cannot reach websites.' });
      const home = siteUrl(input.url);
      if (home === null) throw invalid('url', `${input.url} is not a web address.`);
      const place = placeOf(context.tenant);
      await loadBase(dbOf(context), place, input.id);
      const limit = input.pageLimit ?? 50;
      const crawled = await context.outside(() => crawlSite(network, home, limit, new Set()), { again: 'reads' });
      if (!crawled.ok) {
        if (crawled.refusedByRules) throw invalid('url', `The site does not allow it: ${crawled.reason}. Nothing was added.`);
        throw invalid('url', `The site could not be read: ${crawled.reason}. Nothing was added.`);
      }
      const db = dbOf(context);
      const base = await loadBase(db, place, input.id, true);
      const now = context.now();
      const site: SiteState = { url: home.href, pageLimit: limit, refresh: input.refresh ?? 'weekly', lastCrawledAt: new Date(now).toISOString(), lastError: null };
      const source = await insertSource(db, place, base.id, { id: uuidv7(), kind: 'site', name: home.hostname, question: null, answer: null, file_name: null, content_type: null, body: '', site, status: 'ready', status_detail: null }, now);
      sourceLine(context, null, source);
      await placePages(context, deps.gateway, db, place, source, crawled.pages, new Set());
      await scheduleRefresh(db, source, site, now);
      return { knowledgeBase: await baseOut(db, place, base), sourceId: source.id };
    },
  });

  const crawlSchedule = aiTool({
    name: 'knowledge-bases.crawl.schedule',
    title: "Set how often a website refreshes",
    description: "Sets how often a knowledge base's website is read again: daily, weekly, monthly or never.",
    input: z.object({ sourceId: Id, refresh: SiteRefresh }),
    output: KnowledgeSource,
    tables: ['ai_knowledge_sources'],
    actionClass: 'reversible',
    principals: SETTINGS_PRINCIPALS,
    permission: { module: MODULE, action: 'manage-settings' },
    copy: COPIED,
    examples: [{ sourceId: EXAMPLE, refresh: 'daily' }],
    handler: async (input, context) => {
      const db = dbOf(context);
      const place = placeOf(context.tenant);
      const source = await loadSource(db, place, input.sourceId, true);
      if (source.site === null) throw invalid('sourceId', 'Only a website refreshes.');
      if (source.site.refresh === input.refresh) return kept(context, sourceOut(source));
      const site = { ...source.site, refresh: input.refresh };
      const saved = await saveSite(db, place, source, site, source.status, source.status_detail, context.now());
      sourceLine(context, source, saved);
      await scheduleRefresh(db, saved, site, context.now());
      return sourceOut(saved);
    },
  });

  const refresh = aiTool({
    name: REFRESH_TOOL,
    title: "Refresh a knowledge base's website",
    description:
      "For the platform's timers only: reads a website source again, replacing changed pages, dropping removed ones and skipping excluded ones. When the site cannot be read, answers keep the last good copy and Needs attention names the site and why.",
    input: DueEvent,
    output: z.object({ pages: z.number().int(), error: z.string().nullable() }),
    tables: ['ai_knowledge_sources', 'ai_knowledge_pages', 'ai_knowledge_passages'],
    actionClass: 'irreversible',
    principals: ['system'],
    permission: { module: MODULE, action: 'view' },
    copy: NOT_COPIED,
    examples: [{ eventId: EXAMPLE, type: 'knowledge-bases.refresh', recordKind: 'knowledge-source', recordId: EXAMPLE, data: { sourceId: EXAMPLE }, activityId: null, occurredAt: '2027-01-04T09:00:00.000Z' }],
    handler: async (input, context) => {
      const network = deps.network;
      const sourceId = typeof input.data['sourceId'] === 'string' ? input.data['sourceId'] : null;
      if (!(await takeDue(dbOf(context), input.eventId))) return kept(context, { pages: 0, error: null });
      if (sourceId === null || network === null) return kept(context, { pages: 0, error: null });
      const place = placeOf(context.tenant);
      const first = await one<SourceRow>(dbOf(context), 'SELECT *, version::text FROM ai_knowledge_sources WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND removed_at IS NULL', [place.subAccountId, place.accountId, sourceId]);
      if (!first?.site || first.site.refresh === 'never') return kept(context, { pages: 0, error: null });
      const skip = await excludedUrls(dbOf(context), place, sourceId);
      const home = siteUrl(first.site.url);
      if (home === null) return kept(context, { pages: 0, error: null });
      const limit = first.site.pageLimit;
      const crawled = await context.outside(() => crawlSite(network, home, limit, skip), { again: 'reads' });
      const db = dbOf(context);
      const source = await loadSource(db, place, sourceId, true).catch(() => null);
      if (source?.site == null) return kept(context, { pages: 0, error: null });
      const now = context.now();
      const base = await one<{ name: string }>(db, 'SELECT name FROM ai_knowledge_bases WHERE sub_account_id = $1 AND account_id = $2 AND id = $3', [place.subAccountId, place.accountId, source.knowledge_base_id]);
      const key = `kb-crawl:${source.id}`;
      if (!crawled.ok) {
        const saved = await saveSite(db, place, source, withCrawl(source.site, now, crawled.reason), source.status, `The last refresh failed: ${crawled.reason}`, now);
        await scheduleRefresh(db, saved, source.site, now);
        context.activity.event({
          type: 'knowledge-bases.refresh.failed',
          schemaVersion: 1,
          data: {
            sourceId: source.id,
            attention: {
              key,
              kind: 'knowledge-base',
              title: `${home.hostname} could not be refreshed for '${base?.name ?? 'a knowledge base'}'`,
              detail: `Reading ${home.hostname} failed: ${crawled.reason}. Agents keep answering from the last good copy. Let our crawler (${CRAWLER}) read the site, or remove it from the knowledge base.`,
              about: { kind: 'knowledge-base', id: source.knowledge_base_id },
              fix: { label: 'Open the knowledge base', tool: null, input: null, url: fixPage(context.tenant.subAccountId, `ai-agents/knowledge/${source.knowledge_base_id}`) },
              right: { module: 'ai', action: 'manage-settings' },
            },
          },
        });
        return { pages: 0, error: crawled.reason };
      }
      await placePages(context, deps.gateway, db, place, source, crawled.pages, skip);
      const saved = await saveSite(db, place, source, withCrawl(source.site, now, null), 'ready', null, now);
      await scheduleRefresh(db, saved, source.site, now);
      context.activity.event({ type: 'knowledge-bases.refreshed', schemaVersion: 1, data: { sourceId: source.id, pages: crawled.pages.length, attentionResolved: key } });
      return { pages: crawled.pages.length, error: null };
    },
  });

  const pagesList = aiTool({
    name: 'knowledge-bases.pages.list',
    title: "List a website's pages",
    description: "The pages a knowledge base's website source holds, with their text as read, whether each is excluded from answers and whether it was edited by hand.",
    input: z.object({ sourceId: Id, cursor: z.string().max(100).optional(), limit: z.coerce.number().int().min(1).max(200).optional() }),
    output: z.object({ pages: z.array(PageOut), cursor: z.string().nullable() }),
    tables: [],
    actionClass: 'read',
    principals: SETTINGS_PRINCIPALS,
    permission: { module: MODULE, action: 'view' },
    examples: [{ sourceId: EXAMPLE }],
    handler: async (input, context) => {
      const db = dbOf(context);
      const place = placeOf(context.tenant);
      await loadSource(db, place, input.sourceId);
      const limit = input.limit ?? 50;
      const offset = input.cursor === undefined ? 0 : Math.max(0, Number.parseInt(input.cursor, 10) || 0);
      const found = await rows<PageRow>(db, 'SELECT *, version::text FROM ai_knowledge_pages WHERE sub_account_id = $1 AND account_id = $2 AND source_id = $3 AND removed_at IS NULL ORDER BY url LIMIT $4 OFFSET $5', [
        place.subAccountId,
        place.accountId,
        input.sourceId,
        limit + 1,
        offset,
      ]);
      return { pages: found.slice(0, limit).map(pageOut), cursor: found.length > limit ? String(offset + limit) : null };
    },
  });

  const pagesUpdate = aiTool({
    name: 'knowledge-bases.pages.update',
    title: "Exclude or edit a website's page",
    description: 'Excludes a crawled page from answers (later refreshes skip it) or brings it back, or edits its text by hand (a refresh keeps the edit until the page itself changes).',
    input: z.object({ id: Id, excluded: z.boolean().optional(), text: z.string().max(200_000).optional() }),
    output: PageOut,
    tables: ['ai_knowledge_pages', 'ai_knowledge_passages'],
    actionClass: 'reversible',
    principals: SETTINGS_PRINCIPALS,
    permission: { module: MODULE, action: 'manage-settings' },
    copy: COPIED,
    spends: { estimate: () => EMBED_ESTIMATE },
    examples: [{ id: EXAMPLE, excluded: true }],
    handler: async (input, context) => {
      const db = dbOf(context);
      const place = placeOf(context.tenant);
      const page = await one<PageRow>(db, 'SELECT *, version::text FROM ai_knowledge_pages WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND removed_at IS NULL FOR UPDATE', [place.subAccountId, place.accountId, input.id]);
      if (!page) throw notFound();
      const source = await loadSource(db, place, page.source_id);
      const excluded = input.excluded ?? page.excluded;
      const text = input.text ?? page.text;
      if (excluded === page.excluded && text === page.text) return kept(context, pageOut(page));
      const after = await one<PageRow>(
        db,
        'UPDATE ai_knowledge_pages SET excluded = $4, text = $5, edited = edited OR $6, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *, version::text',
        [place.subAccountId, place.accountId, page.id, excluded, text, text !== page.text],
      );
      if (!after) throw notFound();
      if (text !== page.text) await keepPassages(context, deps.gateway, db, place, { id: source.id, baseId: source.knowledge_base_id }, cut(text).map((t) => ({ title: page.title, text: t })), page.id);
      context.activity.change({ recordKind: PAGE_KIND, recordId: page.id, before: json({ excluded: page.excluded, text: page.text }), after: json({ excluded, text }), versionBefore: Number(page.version), versionAfter: Number(after.version) });
      return pageOut(after);
    },
  });

  const tablesImport = aiTool({
    name: 'knowledge-bases.tables.import',
    title: 'Import a table into a knowledge base',
    description: 'Imports a table from CSV (its first row the column names), such as a price list or opening hours per branch, so agents look up exact rows. A row with a different number of columns refuses the import, naming the first such row.',
    input: z.object({ id: Id, name: z.string().trim().min(1).max(200), csv: z.string().min(1).max(5_000_000) }),
    output: Table,
    tables: ['ai_knowledge_sources', 'ai_knowledge_tables', 'ai_knowledge_passages'],
    actionClass: 'reversible',
    principals: SETTINGS_PRINCIPALS,
    permission: { module: MODULE, action: 'manage-settings' },
    copy: COPIED,
    spends: { estimate: () => EMBED_ESTIMATE },
    examples: [{ id: EXAMPLE, name: 'Prices', csv: 'Service,Price\nDeep clean,120\n' }],
    handler: async (input, context) => {
      const db = dbOf(context);
      const place = placeOf(context.tenant);
      const base = await loadBase(db, place, input.id, true);
      return tableOut(await importTable(context, deps.gateway, db, place, base.id, input.name, input.csv, 'csv'));
    },
  });

  const tablesUpdate = aiTool({
    name: 'knowledge-bases.tables.update',
    title: 'Edit a table in a knowledge base',
    description: 'Sets cells of a knowledge base table in place, by row (0 is the first row under the header) and column name; answers use the new values within a minute.',
    input: z.object({ id: Id, cells: z.array(z.object({ row: z.number().int().min(0), column: z.string(), value: z.string().max(10_000) })).min(1).max(1_000) }),
    output: Table,
    tables: ['ai_knowledge_tables', 'ai_knowledge_passages'],
    actionClass: 'reversible',
    principals: SETTINGS_PRINCIPALS,
    permission: { module: MODULE, action: 'manage-settings' },
    copy: COPIED,
    spends: { estimate: () => EMBED_ESTIMATE },
    examples: [{ id: EXAMPLE, cells: [{ row: 0, column: 'Price', value: '130' }] }],
    handler: async (input, context) => {
      const db = dbOf(context);
      const place = placeOf(context.tenant);
      const table = await loadTable(db, place, input.id, true);
      const next = table.rows.map((r) => [...r]);
      for (const [n, cell] of input.cells.entries()) {
        const col = table.columns.indexOf(cell.column);
        const row = next[cell.row];
        if (col === -1 || row === undefined) throw invalid(`cells.${n}`, col === -1 ? `The table has no column ${cell.column}.` : `The table has no row ${cell.row}.`);
        row[col] = cell.value;
      }
      if (JSON.stringify(next) === JSON.stringify(table.rows)) return kept(context, tableOut(table));
      const saved = await one<TableRow>(db, 'UPDATE ai_knowledge_tables SET rows = $4::jsonb, updated_at = to_timestamp($5 / 1000.0), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *, version::text', [
        place.subAccountId,
        place.accountId,
        table.id,
        JSON.stringify(next),
        context.now(),
      ]);
      if (!saved) throw notFound();
      await keepPassages(context, deps.gateway, db, place, { id: table.source_id, baseId: table.knowledge_base_id }, rowPassages({ name: table.name, columns: table.columns, rows: next }));
      context.activity.change({ recordKind: TABLE_KIND, recordId: table.id, before: json({ name: table.name, columns: table.columns, rows: table.rows }), after: json({ name: table.name, columns: table.columns, rows: next }), versionBefore: Number(table.version), versionAfter: Number(saved.version) });
      return tableOut(saved);
    },
  });

  const tablesExport = aiTool({
    name: 'knowledge-bases.tables.export',
    title: 'Download a knowledge base table',
    description: 'A knowledge base table as CSV, its column names first, as it stands now with any edits.',
    input: z.object({ id: Id }),
    output: z.object({ fileName: z.string(), contentType: z.literal('text/csv'), csv: z.string() }),
    tables: [],
    actionClass: 'read',
    principals: SETTINGS_PRINCIPALS,
    permission: { module: MODULE, action: 'view' },
    examples: [{ id: EXAMPLE }],
    handler: async (input, context) => {
      const table = await loadTable(dbOf(context), placeOf(context.tenant), input.id);
      return { fileName: `${table.name}.csv`, contentType: 'text/csv' as const, csv: toCsv([table.columns, ...table.rows]) };
    },
  });

  const exportBase = aiTool({
    name: 'knowledge-bases.export',
    title: 'Read a knowledge base whole',
    description:
      "A knowledge base's content as sources it could be made from again: its pairs, its text and documents as text, a website's pages as text, and its tables as CSV. A Snapshot or a Shared item carries an agent's knowledge bases this way.",
    input: z.object({ id: Id }),
    output: z.object({ id: Id, name: z.string(), sources: z.array(SourceInput), tables: z.array(z.object({ name: z.string(), csv: z.string() })) }),
    tables: [],
    actionClass: 'read',
    principals: SETTINGS_PRINCIPALS,
    permission: { module: MODULE, action: 'view' },
    examples: [{ id: EXAMPLE }],
    handler: async (input, context) => {
      const db = dbOf(context);
      const place = placeOf(context.tenant);
      const base = await loadBase(db, place, input.id);
      const sources: SourceInput[] = [];
      const tables: { name: string; csv: string }[] = [];
      for (const s of await sourcesOf(db, place, base.id)) {
        if (s.kind === 'qa' && s.question !== null && s.answer !== null) sources.push({ kind: 'qa', question: s.question, answer: s.answer });
        else if ((s.kind === 'text' || s.kind === 'document') && s.body.trim() !== '') sources.push({ kind: 'text', name: s.name, text: s.body });
        else if (s.kind === 'site') {
          const pages = await rows<PageRow>(db, 'SELECT *, version::text FROM ai_knowledge_pages WHERE sub_account_id = $1 AND account_id = $2 AND source_id = $3 AND removed_at IS NULL AND NOT excluded ORDER BY url', [place.subAccountId, place.accountId, s.id]);
          for (const p of pages) if (p.text.trim() !== '') sources.push({ kind: 'text', name: p.url, text: p.text });
        } else if (s.kind === 'table') {
          const t = await one<TableRow>(db, 'SELECT *, version::text FROM ai_knowledge_tables WHERE sub_account_id = $1 AND account_id = $2 AND source_id = $3', [place.subAccountId, place.accountId, s.id]);
          if (t) tables.push({ name: t.name, csv: toCsv([t.columns, ...t.rows]) });
        }
      }
      return { id: base.id, name: base.name, sources, tables };
    },
  });

  const copyBase = aiTool({
    name: 'knowledge-bases.copy',
    title: 'Make a knowledge base from a definition',
    description:
      "Makes a knowledge base from a definition as knowledge-bases.export answers one (its pairs, text and tables), as a Snapshot or a Shared item places one in a Sub-account; with into, changes that knowledge base to match it instead, keeping its id and the agents answering from it: sources it holds as they are stay (nothing is read again), the ones the definition no longer holds are taken out, a table whose CSV changed is imported again, and the rest are added. With into it needs the right to change settings in AI, as knowledge-bases.sources.add and .sources.remove do. A website's crawled pages arrive as text, so nothing is crawled again. Undo takes it all back.",
    input: z.object({
      name: z.string().trim().min(1).max(200),
      definition: z.object({
        sources: z.array(SourceInput).max(5_000).default([]),
        tables: z.array(z.object({ name: z.string().trim().min(1).max(200), csv: z.string().min(1).max(5_000_000) })).max(200).default([]),
      }),
      into: Id.optional().describe('A knowledge base of this Sub-account to change to match the definition, instead of making one.'),
    }),
    output: KnowledgeBase,
    tables: ['ai_knowledge_bases', 'ai_knowledge_sources', 'ai_knowledge_tables', 'ai_knowledge_passages'],
    actionClass: 'reversible',
    principals: SETTINGS_PRINCIPALS,
    permission: { module: MODULE, action: 'create' },
    needs: [{ action: 'manage-settings', for: "changing a knowledge base's sources (into)", when: (input) => input.into !== undefined }],
    copy: COPIED,
    spends: { estimate: () => EMBED_ESTIMATE },
    examples: [
      { name: 'FAQ', definition: { sources: [{ kind: 'qa', question: 'Do you work Sundays?', answer: 'No' }], tables: [{ name: 'Prices', csv: 'Service,Price\nDeep clean,120\n' }] } },
      { name: 'FAQ', definition: { sources: [{ kind: 'text', name: 'Opening hours', text: 'Monday to Friday, 9 to 5.' }] }, into: EXAMPLE },
    ],
    handler: async (input, context) => {
      const db = dbOf(context);
      const place = placeOf(context.tenant);
      const read = await readSources(input.definition.sources, 'definition.sources');
      const wanted = input.definition.tables.map((t, i) => ({ name: t.name, csv: t.csv, table: tableOf(t.csv, `definition.tables.${i}.csv`) }));
      const names = new Set<string>();
      wanted.forEach((t, i) => {
        if (names.has(t.name)) throw invalid(`definition.tables.${i}.name`, `Two tables are named "${t.name}"; give each its own name.`);
        names.add(t.name);
      });
      let baseId: string;
      const keptTables = new Set<string>();
      if (input.into === undefined) {
        baseId = uuidv7();
        await db.query('INSERT INTO ai_knowledge_bases (sub_account_id, account_id, id, name, created_at) VALUES ($1, $2, $3, $4, to_timestamp($5 / 1000.0))', [place.subAccountId, place.accountId, baseId, input.name, context.now()]);
        baseLine(context, null, { id: baseId, name: input.name, deleted: false, version: 1 });
      } else {
        const base = await loadBase(db, place, input.into, true);
        baseId = base.id;
        if (base.name !== input.name) {
          const version = Number(base.version) + 1;
          await db.query('UPDATE ai_knowledge_bases SET name = $4, version = $5 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3', [place.subAccountId, place.accountId, base.id, input.name, version]);
          baseLine(context, { name: base.name, deleted: false, version: Number(base.version) }, { id: base.id, name: input.name, deleted: false, version });
        }
        const keys = new Set(read.map((r) => sameSource(r.row)));
        const drop: string[] = [];
        for (const s of await sourcesOf(db, place, base.id)) {
          if (s.kind !== 'table') {
            if (!keys.has(sameSource(s))) drop.push(s.id);
            continue;
          }
          const t = await one<TableRow>(db, 'SELECT *, version::text FROM ai_knowledge_tables WHERE sub_account_id = $1 AND account_id = $2 AND source_id = $3', [place.subAccountId, place.accountId, s.id]);
          const w = wanted.find((x) => x.name === s.name);
          if (t && w && !keptTables.has(s.name) && toCsv([t.columns, ...t.rows]) === toCsv([w.table.columns, ...w.table.rows])) keptTables.add(s.name);
          else drop.push(s.id);
        }
        if (drop.length > 0) await removeSources(context, db, place, base.id, drop);
      }
      await insertRead(context, deps.gateway, db, place, baseId, read);
      for (const [i, t] of wanted.entries()) if (!keptTables.has(t.name)) await importTable(context, deps.gateway, db, place, baseId, t.name, t.csv, `definition.tables.${i}.csv`);
      if (!context.activity.recorded) context.activity.keep();
      return baseOut(db, place, await loadBase(db, place, baseId));
    },
  });

  const undoTargets: Record<string, RecordUndoTarget> = {
    [SOURCE_KIND]: {
      async lockVersion(db, place, id) {
        const row = await one<{ version: string }>(db, 'SELECT version::text FROM ai_knowledge_sources WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE', [place.subAccountId, place.accountId, id]);
        return row ? Number(row.version) : null;
      },
      async restore(db, place, id, state) {
        const removed = state === null || (state as { removed?: boolean }).removed === true;
        const said = (state as { refresh?: unknown } | null)?.refresh;
        const refresh = SiteRefresh.safeParse(said);
        const row = await one<SourceRow>(
          db,
          `UPDATE ai_knowledge_sources SET removed_at = CASE WHEN $4 THEN coalesce(removed_at, now()) ELSE NULL END,
                  site = CASE WHEN site IS NOT NULL AND $5::text IS NOT NULL THEN jsonb_set(site, '{refresh}', to_jsonb($5::text)) ELSE site END, version = version + 1
            WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *, version::text`,
          [place.subAccountId, place.accountId, id, removed, refresh.success ? refresh.data : null],
        );
        if (row?.site != null && refresh.success && !removed) await scheduleRefresh(db, row, row.site, (await databaseNow(db)).getTime());
        if (row !== undefined && removed) await cancelEvents(db, refreshKey(id));
        return { version: Number(row?.version ?? 1) };
      },
    },
    [BASE_KIND]: {
      async lockVersion(db, place, id) {
        const row = await one<{ version: string }>(db, 'SELECT version::text FROM ai_knowledge_bases WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE', [place.subAccountId, place.accountId, id]);
        return row ? Number(row.version) : null;
      },
      async restore(db, place, id, state) {
        const deleted = state === null || (state as { deleted?: boolean }).deleted === true;
        const name = (state as { name?: string } | null)?.name;
        const row = await one<{ version: string }>(
          db,
          `UPDATE ai_knowledge_bases SET deleted_at = CASE WHEN $4 THEN coalesce(deleted_at, now()) ELSE NULL END, name = coalesce($5, name), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text`,
          [place.subAccountId, place.accountId, id, deleted, name ?? null],
        );
        return { version: Number(row?.version ?? 1) };
      },
    },
    [PAGE_KIND]: {
      async lockVersion(db, place, id) {
        const row = await one<{ version: string }>(db, 'SELECT version::text FROM ai_knowledge_pages WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE', [place.subAccountId, place.accountId, id]);
        return row ? Number(row.version) : null;
      },
      async restore(db, place, id, state) {
        const s = (state ?? {}) as { excluded?: boolean };
        const row = await one<{ version: string }>(db, 'UPDATE ai_knowledge_pages SET excluded = coalesce($4, excluded), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text', [
          place.subAccountId,
          place.accountId,
          id,
          s.excluded ?? null,
        ]);
        return { version: Number(row?.version ?? 1) };
      },
    },
    [TABLE_KIND]: {
      async lockVersion(db, place, id) {
        const row = await one<{ version: string }>(db, 'SELECT version::text FROM ai_knowledge_tables WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE', [place.subAccountId, place.accountId, id]);
        return row ? Number(row.version) : null;
      },
      async restore(db, place, id, state) {
        const back = (state as { rows?: string[][] } | null)?.rows;
        const row = await one<{ version: string }>(db, 'UPDATE ai_knowledge_tables SET rows = coalesce($4::jsonb, rows), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text', [
          place.subAccountId,
          place.accountId,
          id,
          back ? JSON.stringify(back) : null,
        ]);
        return { version: Number(row?.version ?? 1) };
      },
    },
  };

  return { tools: [create, get, list, add, remove, search, remove_, exportBase, copyBase, crawlStart, crawlSchedule, refresh, pagesList, pagesUpdate, tablesImport, tablesUpdate, tablesExport], undoTargets };
}

