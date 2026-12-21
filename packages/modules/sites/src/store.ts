// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { ACCOUNT_PLAN_LIMIT, changed, dbOf, json, notFound, one, placeOf, refuseUndoPastAccountPlan, rows, type Place, type RecordUndoTarget } from '@mados/record-core';
import { ToolError, sameValue, type ToolContext } from '@mados/tools';
import type { ClientBase } from 'pg';
import type { Deps } from './deps.ts';
import { SITE_TYPES, type Files, type ProjectType } from './format.ts';

export const MODULE = 'sites';
export const PROJECT_KIND = 'sites-project';
export const LIVE_KIND = 'sites-project-live';
export const TRASH_DAYS = 30;
const DAY = 86_400_000;

export interface Publisher {
  kind: string;
  id: string;
  onBehalfOf: string | null;
}

export interface Live {
  version: number;
  buildId: string;
  publishedAt: string;
  publishedBy: Publisher;
  grantId: string | null;
  signals?: string[];
}

export interface Origin {
  kind: 'blank' | 'template' | 'import' | 'copy';
  template?: string;
  url?: string;
  from?: string;
}

export interface ProjectState {
  name: string;
  type: ProjectType;
  draftVersion: number;
  lastVersion: number;
  live: Live | null;
  origin: Origin;
  deletedAt: string | null;
  purgeAt: string | null;
}

export interface ProjectRow {
  id: string;
  name: string;
  type: ProjectType;
  draft_version: number;
  last_version: number;
  live: Live | null;
  site_key: string;
  origin: Origin;
  settings: Record<string, unknown>;
  row_version: string;
  live_version: string;
  created_at: Date;
  updated_at: Date;
  deleted_at: Date | null;
  purge_at: Date | null;
  files: Files;
  form_id: string | null;
  form_name: string | null;
  published: boolean;
  domain: string | null;
  saved_at: Date;
  saved_by_kind: string;
  saved_by_id: string;
  on_behalf_of: string | null;
}

const SELECT = `SELECT p.id, p.name, p.type, p.draft_version, p.last_version, p.live, p.site_key, p.origin, p.settings, p.version::text AS row_version, p.live_version::text AS live_version,
    p.created_at, p.updated_at, p.deleted_at, p.purge_at, v.files, v.saved_at, v.saved_by_kind, v.saved_by_id, v.on_behalf_of,
    f.id AS form_id, f.name AS form_name, p.deleted_at IS NULL AND (p.live IS NOT NULL OR (f.open AND f.live IS NOT NULL)) AS published,
    (SELECT CASE WHEN d.root_mode = 'redirect-to-www' THEN 'www.' || d.host ELSE d.host END FROM sites_domains d
      WHERE d.sub_account_id = p.sub_account_id AND d.account_id = p.account_id AND d.project_id = p.id AND d.status = 'verified' ORDER BY d.created_at LIMIT 1) AS domain
  FROM sites_projects p
  LEFT JOIN sites_forms f ON f.sub_account_id = p.sub_account_id AND f.account_id = p.account_id AND f.project_id = p.id
  JOIN sites_versions v ON v.sub_account_id = p.sub_account_id AND v.account_id = p.account_id AND v.project_id = p.id AND v.version = p.draft_version`;

const present = (at: string) => `p.purged_at IS NULL AND (p.purge_at IS NULL OR p.purge_at > ${at})`;

export interface LoadOptions {
  lock?: boolean;
  trash?: boolean;
}

export async function loadProject(db: ClientBase, place: Place, id: string, now: string, options: LoadOptions = {}): Promise<ProjectRow | null> {
  if (options.lock) await db.query('SELECT 1 FROM sites_projects WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE', [place.subAccountId, place.accountId, id]);
  const row = await one<ProjectRow>(
    db,
    `${SELECT} WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id = $3 AND ${present('$4::timestamptz')} ${options.trash ? '' : 'AND p.deleted_at IS NULL'}`,
    [place.subAccountId, place.accountId, id, now],
  );
  return row ?? null;
}

export async function requireProject(db: ClientBase, place: Place, id: string, now: string, options: LoadOptions = {}): Promise<ProjectRow> {
  const row = await loadProject(db, place, id, now, options);
  if (!row) throw notFound();
  return row;
}

export interface ListFilter {
  types: readonly ProjectType[] | null;
  published: boolean | null;
  search: string | null;
  trash: boolean;
}

export async function listProjects(db: ClientBase, place: Place, now: string, filter: ListFilter, limit: number, offset: number): Promise<ProjectRow[]> {
  return rows<ProjectRow>(
    db,
    `SELECT * FROM (${SELECT} WHERE p.sub_account_id = $1 AND p.account_id = $2 AND ${present('$3::timestamptz')}
       AND (p.deleted_at IS NOT NULL) = $4
       AND ($5::text[] IS NULL OR p.type = ANY ($5::text[]))
       AND ($7::text IS NULL OR coalesce(f.name, p.name) ILIKE '%' || $7 || '%')) AS p
     WHERE $6::boolean IS NULL OR p.published = $6
     ORDER BY ${filter.trash ? 'p.deleted_at DESC' : 'p.updated_at DESC'}, p.id DESC LIMIT ${limit + 1} OFFSET ${offset}`,
    [place.subAccountId, place.accountId, now, filter.trash, filter.types, filter.published, filter.search],
  );
}

export function stateOf(row: ProjectRow): ProjectState {
  return {
    name: row.name,
    type: row.type,
    draftVersion: row.draft_version,
    lastVersion: row.last_version,
    live: row.live,
    origin: row.origin,
    deletedAt: row.deleted_at?.toISOString() ?? null,
    purgeAt: row.purge_at?.toISOString() ?? null,
  };
}

export const purgeAtFrom = (now: number) => new Date(now + TRASH_DAYS * DAY).toISOString();

export interface VersionRow {
  version: number;
  name: string;
  files: Files;
  note: string;
  changed: string[];
  restored_from: number | null;
  saved_by_kind: string;
  saved_by_id: string;
  on_behalf_of: string | null;
  saved_at: Date;
}

export async function versionsOf(db: ClientBase, place: Place, projectId: string, limit: number, offset: number): Promise<VersionRow[]> {
  return rows<VersionRow>(
    db,
    `SELECT version, name, '{}'::jsonb AS files, note, changed, restored_from, saved_by_kind, saved_by_id, on_behalf_of, saved_at FROM sites_versions
     WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND deleted_at IS NULL ORDER BY version DESC LIMIT ${limit + 1} OFFSET ${offset}`,
    [place.subAccountId, place.accountId, projectId],
  );
}

export async function versionOf(db: ClientBase, place: Place, projectId: string, version: number): Promise<VersionRow | null> {
  const found = await one<VersionRow>(
    db,
    `SELECT version, name, files, note, changed, restored_from, saved_by_kind, saved_by_id, on_behalf_of, saved_at FROM sites_versions
     WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND version = $4 AND deleted_at IS NULL`,
    [place.subAccountId, place.accountId, projectId, version],
  );
  return found ?? null;
}

export interface NewVersion {
  version: number;
  name: string;
  files: Files;
  note: string;
  changed: readonly string[];
  restoredFrom?: number | null;
  by: Publisher;
  at: string;
}

export async function checkStorage(db: ClientBase, place: Place, id: string, files: unknown, reserve: boolean): Promise<void> {
  const stored = await one<{ problem: string | null }>(db,
    'SELECT sites_storage_problem($1,$2,$3,sites_stored_bytes($4::jsonb),$5) AS problem',
    [place.subAccountId, place.accountId, id, JSON.stringify(files), reserve]);
  if (stored?.problem) throw new ToolError({ code: 'invalid_input', message: stored.problem, fields: [{ path: 'files', message: stored.problem }] });
}

export async function insertVersion(db: ClientBase, place: Place, projectId: string, v: NewVersion): Promise<void> {
  if (v.files['static.upload']) await checkStorage(db, place, projectId, v.files, true);
  await db.query(
    `INSERT INTO sites_versions (sub_account_id, account_id, project_id, version, name, files, note, changed, restored_from, saved_by_kind, saved_by_id, on_behalf_of, saved_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)`,
    [place.subAccountId, place.accountId, projectId, v.version, v.name, JSON.stringify(v.files), v.note, [...v.changed], v.restoredFrom ?? null, v.by.kind, v.by.id, v.by.onBehalfOf, v.at],
  );
}

export async function insertProject(db: ClientBase, place: Place, id: string, siteKey: string, state: ProjectState, now: string): Promise<void> {
  await db.query(
    `INSERT INTO sites_projects (sub_account_id, account_id, id, name, type, draft_version, last_version, live, site_key, origin, created_at, updated_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $11)`,
    [place.subAccountId, place.accountId, id, state.name, state.type, state.draftVersion, state.lastVersion, state.live === null ? null : JSON.stringify(state.live), siteKey, JSON.stringify(state.origin), now],
  );
}

type DraftState = Omit<ProjectState, 'live'>;

export function draftOf(state: ProjectState | DraftState): DraftState {
  const { name, type, draftVersion, lastVersion, origin, deletedAt, purgeAt } = state;
  return { name, type, draftVersion, lastVersion, origin, deletedAt, purgeAt };
}

export async function saveProject(db: ClientBase, place: Place, id: string, state: DraftState, now: string): Promise<number> {
  const row = await one<{ version: string }>(
    db,
    `UPDATE sites_projects SET name = $4, type = $5, draft_version = $6, last_version = greatest(last_version, $7, $6), origin = $8,
       deleted_at = $9, purge_at = $10, updated_at = greatest($11::timestamptz, updated_at + interval '1 millisecond'), version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version`,
    [place.subAccountId, place.accountId, id, state.name, state.type, state.draftVersion, state.lastVersion, JSON.stringify(state.origin), state.deletedAt, state.purgeAt, now],
  );
  if (!row) throw new Error(`sites project ${id} vanished during the call`);
  return Number(row.version);
}

export async function requireServing(db: ClientBase, key: string): Promise<void> {
  await db.query("SELECT pg_advisory_xact_lock(hashtextextended('sites-live:' || $1, 0))", [key]);
  const held = await one(db, 'SELECT 1 FROM sites_suspensions WHERE site_key = $1 AND suspended', [key]);
  if (held) throw new ToolError({ code: 'forbidden', message: 'An Operator has suspended this Site.' });
}

export async function publication(context: ToolContext, deps: Deps, row: ProjectRow, live: Live): Promise<void> {
  const { version, buildId, publishedBy, signals = [] } = live;
  const notify = !row.live || signals.some((signal) => !row.live?.signals?.includes(signal));
  let operatorSite = null;
  if (notify) {
    const place = placeOf(context.tenant);
    const domains = await rows<{ host: string }>(dbOf(context),
      `SELECT CASE WHEN root_mode = 'redirect-to-www' THEN 'www.' || host ELSE host END AS host FROM sites_domains
       WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND purpose = 'site' AND status = 'verified' ORDER BY host`,
      [place.subAccountId, place.accountId, row.id]);
    const address = [`${deps.sitesScheme}://${row.site_key}.${deps.sitesDomain}/`, ...domains.map((d) => `https://${d.host}/`)].join(', ');
    operatorSite = { address, publisher: { ...publishedBy }, signals, reason: row.live ? 'New review signal' : 'Site went live' };
  }
  context.activity.event({ type: 'sites.project.published', schemaVersion: 1, recordKind: PROJECT_KIND, recordId: row.id, data: { projectId: row.id, version, buildId, operatorSite } });
}

async function saveLive(db: ClientBase, place: Place, id: string, live: Live | null, now: string): Promise<number> {
  const row = await one<{ version: string }>(
    db,
    `UPDATE sites_projects SET live = $4, live_version = live_version + 1, updated_at = greatest($5::timestamptz, updated_at + interval '1 millisecond')
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING live_version::text AS version`,
    [place.subAccountId, place.accountId, id, live === null ? null : JSON.stringify(live), now],
  );
  if (!row) throw new Error(`sites project ${id} vanished during the call`);
  return Number(row.version);
}

export async function changeProject(context: ToolContext, db: ClientBase, place: Place, row: ProjectRow, next: ProjectState, now: string): Promise<ProjectRow> {
  const was = draftOf(stateOf(row));
  const draft = draftOf(next);
  if (!sameValue(was, draft)) {
    const version = await saveProject(db, place, row.id, draft, now);
    changed(context, PROJECT_KIND, row.id, { value: was, version: Number(row.row_version) }, { value: draft, version });
  }
  if (!sameValue(row.live, next.live)) {
    const version = await saveLive(db, place, row.id, next.live, now);
    changed(context, LIVE_KIND, row.id, { value: { live: row.live }, version: Number(row.live_version) }, { value: { live: next.live }, version });
  }
  const fresh = await loadProject(db, place, row.id, now, { trash: true });
  if (!fresh) throw new Error(`sites project ${row.id} vanished during the call`);
  return fresh;
}

export const SETTINGS_KIND = 'sites-project-settings';

export async function setSettings(context: ToolContext, db: ClientBase, place: Place, row: ProjectRow, settings: Record<string, unknown>, now: string): Promise<void> {
  const saved = await one<{ version: string }>(
    db,
    `UPDATE sites_projects SET settings = $4, updated_at = greatest($5::timestamptz, updated_at + interval '1 millisecond'), version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version`,
    [place.subAccountId, place.accountId, row.id, JSON.stringify(settings), now],
  );
  changed(context, SETTINGS_KIND, row.id, { value: row.settings, version: Number(row.row_version) }, { value: settings, version: Number(saved?.version ?? 0) });
}

export function undoTargets(deps: Deps): Readonly<Record<string, RecordUndoTarget>> {
  const { now } = deps;
  return {
    [PROJECT_KIND]: {
      includes: [ACCOUNT_PLAN_LIMIT],
      async afterUndo(context, place, items) {
        const fromTrash = items.filter((i) => typeof i.was === 'object' && i.was !== null && (i.was as { deletedAt?: unknown }).deletedAt != null).map((i) => i.recordId);
        if (fromTrash.length === 0) return;
        const db = dbOf(context);
        const live = (ids: readonly string[] | null) =>
          one<{ n: number }>(
            db,
            'SELECT count(*)::int AS n FROM sites_projects WHERE sub_account_id = $1 AND account_id = $2 AND type = ANY ($3::text[]) AND deleted_at IS NULL AND ($4::uuid[] IS NULL OR id = ANY ($4::uuid[]))',
            [place.subAccountId, place.accountId, [...SITE_TYPES], ids === null ? null : [...ids]],
          ).then((r) => r?.n ?? 0);
        await refuseUndoPastAccountPlan(context, place, 'sites', await live(fromTrash), () => live(null));
      },
      async lockVersion(db, place, id) {
        const at = new Date(now()).toISOString();
        const row = await loadProject(db, place, id, at, { lock: true, trash: true });
        return row ? Number(row.row_version) : null;
      },
      async restore(db, place, id, state) {
        const at = new Date(now()).toISOString();
        const row = await loadProject(db, place, id, at, { lock: true, trash: true });
        if (!row) throw new Error(`sites project ${id} is gone`);
        const next: DraftState =
          state === null ? { ...draftOf(stateOf(row)), deletedAt: row.deleted_at?.toISOString() ?? at, purgeAt: row.purge_at?.toISOString() ?? purgeAtFrom(now()) } : draftOf(state as DraftState);
        await db.query(
          `UPDATE sites_versions SET deleted_at = CASE WHEN version > $4 THEN coalesce(deleted_at, $5::timestamptz) ELSE NULL END
           WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND (version > $4 OR version = $4)`,
          [place.subAccountId, place.accountId, id, next.draftVersion, at],
        );
        const version = await saveProject(db, place, id, next, at);
        if (state !== null || row.live === null) return { version };
        const liveVersion = await saveLive(db, place, id, null, at);
        return {
          version,
          alsoChanged: [{ recordKind: LIVE_KIND, recordId: id, before: json({ live: row.live }), after: { live: null }, versionBefore: Number(row.live_version), versionAfter: liveVersion }],
        };
      },
    },
    [LIVE_KIND]: {
      async lockVersion(db, place, id) {
        const at = new Date(now()).toISOString();
        const row = await loadProject(db, place, id, at, { lock: true, trash: true });
        return row ? Number(row.live_version) : null;
      },
      async restore(db, place, id, state, _was, context) {
        const at = new Date(now()).toISOString();
        const live = state === null ? null : ((state as { live?: Live | null }).live ?? null);
        if (live) {
          const row = await requireProject(db, place, id, at, { trash: true, lock: true });
          await requireServing(db, row.site_key);
          if (context) await publication(context, deps, row, live);
        }
        return { version: await saveLive(db, place, id, live, at) };
      },
    },
    [SETTINGS_KIND]: {
      async lockVersion(db, place, id) {
        const row = await one<{ version: string }>(db, 'SELECT version::text AS version FROM sites_projects WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE', [place.subAccountId, place.accountId, id]);
        return row ? Number(row.version) : null;
      },
      async restore(db, place, id, state) {
        const row = await one<{ version: string }>(db, 'UPDATE sites_projects SET settings = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version', [place.subAccountId, place.accountId, id, JSON.stringify(state ?? {})]);
        if (!row) throw new Error(`sites project ${id} is gone`);
        return { version: Number(row.version) };
      },
    },
  };
}
