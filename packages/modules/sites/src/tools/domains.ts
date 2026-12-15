// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash, randomBytes } from 'node:crypto';
import { EXAMPLE_ID, Id, changed, dbOf, kept, notFound, one, placeOf, recordTool, rows, type Place, type RecordUndoTarget } from '@mados/record-core';
import { ToolError, uuidv7, type AnyTool, type ToolContext } from '@mados/tools';
import { DueEvent } from '@mados/engine';
import type { ClientBase, Pool } from 'pg';
import * as z from 'zod';
import { nowIso, type Deps } from '../deps.ts';
import { EdgeFailure, type EdgeProvider } from '@mados/edge';
import { refuse } from '../save.ts';
import { MODULE, requireProject } from '../store.ts';

export interface DomainDeps extends Deps {
  edge: EdgeProvider;
  edgeTarget: string;
  redirectAddress: string | null;
  dns: (type: 'TXT' | 'CNAME' | 'A', name: string) => Promise<string[]>;
  routing: DomainRouting;
  reserved: readonly string[];
  holder: HostHolder;
}

export type HostHolder = (claim: { host: string; served: string; except: string | null; accountId: string; userId: string | null }) => Promise<{ trashed: boolean; name: string | null } | null>;

export function hostHolderReader(migrator: Pool): HostHolder {
  return async ({ host, served, except, accountId, userId }) => {
    const { rows: found } = await migrator.query<{ trashed: boolean; name: string | null }>(
      `SELECT NOT tenancy.sub_account_live(d.account_id, d.sub_account_id) AS trashed,
              CASE WHEN NOT tenancy.sub_account_live(d.account_id, d.sub_account_id) AND d.account_id = $3::uuid AND EXISTS (
                SELECT 1 FROM users u WHERE u.account_id = d.account_id AND u.id = $4::uuid
                   AND (u.reach = 'all' OR EXISTS (SELECT 1 FROM user_reach r WHERE r.account_id = u.account_id AND r.user_id = u.id AND r.sub_account_id = d.sub_account_id)))
              THEN s.name END AS name
         FROM sites_domains d JOIN sub_accounts s ON s.id = d.sub_account_id AND s.account_id = d.account_id
        WHERE (d.status = 'verified' OR (d.status IN ('pending', 'suspended') AND d.certificate IS NOT NULL))
          AND (d.host = $1 OR (CASE WHEN d.root_mode = 'redirect-to-www' THEN 'www.' || d.host ELSE d.host END) = $2)
          AND d.id IS DISTINCT FROM $5::uuid
        LIMIT 1`,
      [host, served, accountId, userId, except],
    );
    return found[0] ?? null;
  };
}

export interface DomainRouting {
  set(host: string, mode: 'site' | 'redirect' | null): void;
}

export const DOMAIN_KIND = 'sites-domain';
const CHALLENGE_PREFIX = '_madops-challenge';
const FORMER_CHALLENGE = { prefix: '_mados-challenge', value: 'mados-verify=' };
const IN_USE = 'This domain is in use elsewhere, so it cannot be connected here.';

interface DomainRow {
  id: string;
  project_id: string | null;
  purpose: 'site' | 'portal';
  host: string;
  status: 'pending' | 'verified' | 'suspended' | 'removed';
  challenge: string;
  root_mode: 'flatten' | 'redirect-to-www' | null;
  certificate: 'pending' | 'issued' | null;
  suspended_reason: string | null;
  row_version: string;
}

export const RECHECK_TOOL = 'sites.domains.recheck';
const RECHECK_BATCH = 20;

const COLUMNS = 'id, project_id, purpose, host, status, challenge, root_mode, certificate, suspended_reason, version::text AS row_version';
const SELECT = `SELECT ${COLUMNS} FROM sites_domains`;

const Domain = z.object({
  id: Id,
  projectId: Id.nullable(),
  purpose: z.enum(['site', 'portal']),
  host: z.string(),
  status: z.enum(['pending', 'verified', 'suspended', 'removed']),
  records: z.array(z.object({ type: z.string(), host: z.string(), value: z.string() })),
  rootMode: z.enum(['flatten', 'redirect-to-www']).nullable(),
  notice: z.string().nullable(),
  certificate: z.enum(['pending', 'issued']).nullable(),
});

const TWO_PART = new Set(['co.uk', 'org.uk', 'ac.uk', 'com.au', 'net.au', 'org.au', 'co.nz', 'co.jp', 'com.br', 'co.za', 'com.mx', 'co.in']);

export function isRoot(host: string): boolean {
  const labels = host.split('.');
  if (labels.length === 2) return true;
  return labels.length === 3 && TWO_PART.has(labels.slice(1).join('.'));
}

const HOST = /^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)+$/;

const servedHost = (row: Pick<DomainRow, 'host' | 'root_mode'>): string => (row.root_mode === 'redirect-to-www' ? `www.${row.host}` : row.host);
const boundAtEdge = (row: Pick<DomainRow, 'status' | 'certificate'>): boolean => row.status !== 'removed' && row.certificate !== null;

function normalHost(raw: string): string | null {
  const host = raw.trim().toLowerCase().replace(/^https?:\/\//, '').replace(/\/.*$/, '').replace(/\.$/, '');
  return HOST.test(host) && host.length <= 253 ? host : null;
}

const stateOf = (row: Pick<DomainRow, 'project_id' | 'purpose' | 'host' | 'status' | 'root_mode' | 'certificate' | 'suspended_reason'>) => ({
  projectId: row.project_id,
  purpose: row.purpose,
  host: row.host,
  status: row.status,
  rootMode: row.root_mode,
  certificate: row.certificate,
  suspendedReason: row.suspended_reason,
});

export const domainUndoTargets: Readonly<Record<string, RecordUndoTarget>> = {
  [DOMAIN_KIND]: {
    async lockVersion(db, place, id) {
      const row = await one<{ version: string }>(db, 'SELECT version::text AS version FROM sites_domains WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE', [place.subAccountId, place.accountId, id]);
      return row ? Number(row.version) : null;
    },
    async restore(db, place, id, state) {
      const s = state as { status: DomainRow['status']; certificate: DomainRow['certificate']; suspendedReason: string | null } | null;
      const row = await one<{ version: string }>(
        db,
        "UPDATE sites_domains SET status = $4, certificate = $5, suspended_reason = $6, deleted_at = CASE WHEN $4 = 'removed' THEN now() END, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
        [place.subAccountId, place.accountId, id, s?.status ?? 'removed', s?.certificate ?? null, s?.suspendedReason ?? null],
      );
      if (!row) throw new Error(`domain ${id} is gone`);
      return { version: Number(row.version) };
    },
  },
};

export function domainTools(deps: DomainDeps): AnyTool[] {
  const records = (row: Pick<DomainRow, 'host' | 'challenge' | 'root_mode'>) => {
    const out = [{ type: 'TXT', host: `${CHALLENGE_PREFIX}.${row.host}`, value: `madops-verify=${row.challenge}` }];
    const target = deps.edge.target?.() ?? deps.edgeTarget;
    const served = row.root_mode === 'redirect-to-www' ? `www.${row.host}` : row.host;
    if (row.root_mode === 'redirect-to-www') {
      if (deps.redirectAddress !== null) out.push({ type: 'A', host: row.host, value: deps.redirectAddress });
      out.push({ type: 'CNAME', host: served, value: target });
    }
    else out.push({ type: 'CNAME', host: served, value: target });
    const proof = deps.edge.proof?.(served);
    if (proof) out.push(proof);
    return out;
  };
  const out = (row: DomainRow): z.input<typeof Domain> => ({
    id: row.id,
    projectId: row.project_id,
    purpose: row.purpose,
    host: row.host,
    status: row.status,
    records: records(row),
    rootMode: row.root_mode,
    notice:
      row.root_mode === 'redirect-to-www'
        ? deps.redirectAddress !== null
          ? `Your DNS host cannot point the root domain ${row.host} straight at our edge, so visitors to ${row.host} will be redirected to www.${row.host}, which serves the site.`
          : `Your DNS host cannot point the root domain ${row.host} straight at our edge, so www.${row.host} serves the site: at your DNS host, forward ${row.host} to https://www.${row.host}.`
        : row.root_mode === 'flatten'
          ? `The root domain ${row.host} points straight at our edge through your DNS host's CNAME flattening.`
          : null,
    certificate: row.certificate,
  });
  const load = async (db: ClientBase, place: Place, id: string, lock = false): Promise<DomainRow> => {
    const row = await one<DomainRow>(db, `${SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 ${lock ? 'FOR UPDATE' : ''}`, [place.subAccountId, place.accountId, id]);
    if (!row) throw notFound();
    return row;
  };
  const save = async (context: ToolContext, db: ClientBase, place: Place, row: DomainRow, next: Partial<Pick<DomainRow, 'status' | 'certificate' | 'suspended_reason'>>): Promise<DomainRow> => {
    const updated = await one<DomainRow>(
      db,
      `UPDATE sites_domains SET status = $4, certificate = $5, suspended_reason = $6, updated_at = $7, deleted_at = CASE WHEN $4 = 'removed' THEN $7::timestamptz END, version = version + 1
       WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING ${COLUMNS}`,
      [place.subAccountId, place.accountId, row.id, next.status ?? row.status, next.certificate === undefined ? row.certificate : next.certificate, next.suspended_reason === undefined ? row.suspended_reason : next.suspended_reason, nowIso(deps)],
    );
    if (!updated) throw new Error(`domain ${row.id} vanished during the call`);
    changed(context, DOMAIN_KIND, row.id, { value: stateOf(row), version: Number(row.row_version) }, { value: stateOf(updated), version: Number(updated.row_version) });
    return updated;
  };
  const manage = { module: MODULE, action: 'manage-settings' } as const;
  const refuseHeld = async (context: ToolContext, place: Place, claim: { host: string; served: string; except: string | null }, path: string): Promise<void> => {
    const { principal } = context.tenant;
    const holder = await deps.holder({ ...claim, accountId: place.accountId, userId: principal.kind === 'user' ? principal.id : null });
    if (holder === null) return;
    if (!holder.trashed || holder.name === null) refuse([{ path, message: IN_USE }]);
    refuse([{ path, message: `${holder.name}, a Sub-account in the trash, still holds this domain, so it cannot be connected here until ${holder.name} is purged, or restored and the domain removed there.` }]);
  };
  const retirePortalHost = async (db: ClientBase, row: DomainRow): Promise<void> => {
    if (row.purpose === 'portal') await db.query('SELECT public.sites_portal_host_retire($1)', [row.id]);
  };
  const edgeCall = async <T>(work: () => Promise<T>): Promise<T> => {
    try {
      return await work();
    } catch (error) {
      if (error instanceof EdgeFailure) refuse([{ path: 'id', message: error.message }]);
      throw error;
    }
  };

  const add = recordTool({
    name: 'sites.domains.add',
    title: 'Connect a custom domain',
    description:
      "Connects a domain or subdomain to a project, or (purpose: 'portal', no project) to the Client Portal as its own domain such as members.example.com, and answers the records to add at its DNS host: a TXT record proving ownership and a CNAME to our edge. A root domain (example.com) points straight at the edge where the DNS host can flatten a CNAME (flatten: true); otherwise its address record points at the redirect service, which sends visitors to www, and the notice says so (a portal's domain must be flattened or a subdomain). Nothing is bound until sites.domains.verify. A domain another Sub-account has verified is refused; when its holder is in the trash, which still holds it until its purge, the refusal says so. Another Sub-account's claim that was never verified holds nothing: whichever claim verifies first holds the domain.",
    input: z.object({
      projectId: Id.optional(),
      host: z.string().max(253).regex(/^[A-Za-z0-9]([A-Za-z0-9-]{0,61}[A-Za-z0-9])?(\.[A-Za-z0-9]([A-Za-z0-9-]{0,61}[A-Za-z0-9])?)+\.?$/, 'Write a domain name such as www.example.com.'),
      flatten: z.boolean().optional(),
      purpose: z.enum(['site', 'portal']).optional(),
    }),
    output: Domain,
    tables: ['sites_domains'],
    actionClass: 'reversible',
    permission: manage,
    examples: [{ projectId: EXAMPLE_ID, host: 'www.acmehome.example' }, { purpose: 'portal', host: 'members.acmehome.example' }],
    handler: async (input, context) => {
      const db = dbOf(context);
      const place = placeOf(context.tenant);
      const purpose = input.purpose ?? 'site';
      if (purpose === 'site' && input.projectId === undefined) refuse([{ path: 'projectId', message: 'Choose the project the domain serves, or connect it to the Client portal (purpose portal).' }]);
      if (purpose === 'portal' && input.projectId !== undefined) refuse([{ path: 'projectId', message: "A Client portal's domain serves no project: leave the project out." }]);
      const project = input.projectId === undefined ? null : await requireProject(db, place, input.projectId, nowIso(deps));
      const host = normalHost(input.host);
      if (host === null) refuse([{ path: 'host', message: `"${input.host}" is not a domain name such as www.example.com.` }]);
      if (deps.reserved.some((domain) => host === domain || host.endsWith(`.${domain}`))) refuse([{ path: 'host', message: 'This domain is one of ours, so it cannot be connected to a site.' }]);
      if (await one<{ found: number }>(db, 'SELECT 1 AS found FROM identity.host_brand($1)', [host])) refuse([{ path: 'host', message: 'This domain is in use elsewhere, so it cannot be connected here.' }]);
      const rootMode = isRoot(host) ? (input.flatten === true ? 'flatten' : 'redirect-to-www') : null;
      if (purpose === 'portal' && rootMode === 'redirect-to-www') {
        refuse([{ path: 'host', message: `The Client portal answers on ${host} itself: use a subdomain such as members.${host}, or a root your DNS host flattens (flatten: true).` }]);
      }
      const served = servedHost({ host, root_mode: rootMode });
      const mine = await one<DomainRow>(
        db,
        `${SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND status IN ('pending', 'verified', 'suspended') AND (host = $3 OR (CASE WHEN root_mode = 'redirect-to-www' THEN 'www.' || host ELSE host END) = $4) ORDER BY host = $3 DESC LIMIT 1`,
        [place.subAccountId, place.accountId, host, served],
      );
      if (mine) {
        if (mine.host === host && mine.purpose === purpose && mine.project_id === (project?.id ?? null)) {
          if (mine.status !== 'verified' && mine.certificate === null) await refuseHeld(context, place, { host, served: servedHost(mine), except: mine.id }, 'host');
          return kept(context, out(mine));
        }
        if (mine.host === host && mine.purpose === 'portal') refuse([{ path: 'host', message: `${host} is already this Sub-account's Client portal domain: remove it there first.` }]);
        if (mine.host === host) refuse([{ path: 'host', message: `${host} is already connected to another of this Sub-account's projects: remove it there first.` }]);
        refuse([{ path: 'host', message: `${host} would serve on ${served}, which ${mine.host} already serves on in this Sub-account: remove ${mine.host} first.` }]);
      }
      await refuseHeld(context, place, { host, served, except: null }, 'host');
      const id = uuidv7();
      const challenge = createHash('sha256').update(randomBytes(32)).digest('hex').slice(0, 32);
      await db.query('SAVEPOINT sites_domain_claim');
      try {
        await db.query(
          `INSERT INTO sites_domains (sub_account_id, account_id, id, project_id, purpose, host, status, challenge, root_mode, created_at, updated_at) VALUES ($1, $2, $3, $4, $9, $5, 'pending', $6, $7, $8, $8)`,
          [place.subAccountId, place.accountId, id, project?.id ?? null, host, challenge, rootMode, nowIso(deps), purpose],
        );
        await db.query('RELEASE SAVEPOINT sites_domain_claim');
      } catch (error) {
        await db.query('ROLLBACK TO SAVEPOINT sites_domain_claim');
        if ((error as { code?: string }).code !== '23505') throw error;
        refuse([{ path: 'host', message: IN_USE }]);
      }
      const row = await load(db, place, id);
      changed(context, DOMAIN_KIND, id, null, { value: stateOf(row), version: 1 });
      return out(row);
    },
  });

  const verify = recordTool({
    name: 'sites.domains.verify',
    title: 'Verify a custom domain',
    description: "Checks the records sites.domains.add showed at the DNS host and, when they are there, binds the host at the edge, which issues its certificate, and serves the project on it (a Client Portal's domain: the portal's sign-in and Members' pages, within a minute). A missing record is named; nothing is bound until every record is there.",
    input: z.object({ id: Id }),
    output: Domain,
    tables: ['sites_domains'],
    actionClass: 'irreversible',
    undo: { none: 'Remove the domain with sites.domains.remove.' },
    permission: manage,
    examples: [{ id: EXAMPLE_ID }],
    handler: async (input, context) => {
      const db = dbOf(context);
      const place = placeOf(context.tenant);
      const row = await load(db, place, input.id, true);
      if (row.status === 'removed') throw notFound();
      if (row.status === 'verified' && row.certificate === 'issued') return kept(context, out(row));
      if (row.status === 'suspended') refuse([{ path: 'id', message: `${row.host} is suspended after an abuse report; Needs attention says why.` }]);
      return out(await proveAndServe(context, db, place, row));
    },
  });

  async function proveAndServe(context: ToolContext, db: ClientBase, place: Place, row: DomainRow): Promise<DomainRow> {
      const missing: string[] = [];
      for (const record of row.status === 'verified' ? [] : records(row)) {
        const norm = (v: string) => v.trim().toLowerCase().replace(/\.$/, '');
        const seen = async (host: string, value: string) => (await deps.dns(record.type as 'TXT' | 'CNAME' | 'A', host)).some((found) => norm(found) === norm(value));
        const challenge = record.type === 'TXT' && record.host === `${CHALLENGE_PREFIX}.${row.host}`;
        const present = (await seen(record.host, record.value)) || (challenge && (await seen(`${FORMER_CHALLENGE.prefix}.${row.host}`, `${FORMER_CHALLENGE.value}${row.challenge}`)));
        if (!present) missing.push(`the ${record.type} record at ${record.host} (${record.value})`);
      }
      if (missing.length > 0) refuse([{ path: 'id', message: `${row.host} is not verified yet: add ${missing.join(' and ')} at your DNS host, then verify again.` }]);
      const site = servedHost(row);
      for (const key of [...new Set([row.host, site])].sort()) await db.query(`SELECT pg_advisory_xact_lock(hashtextextended('sites-domain:' || $1, 0))`, [key]);
      await refuseHeld(context, place, { host: row.host, served: site, except: row.id }, 'id');
      const bound = await edgeCall(() => deps.edge.bind(site));
      if (row.purpose === 'site') {
        deps.routing.set(site, 'site');
        if (row.root_mode === 'redirect-to-www') deps.routing.set(row.host, 'redirect');
      }
      context.activity.event({ type: 'sites.domain.verified', schemaVersion: 1, data: { domainId: row.id, host: row.host, projectId: row.project_id, purpose: row.purpose } });
      return save(context, db, place, row, { status: 'verified', certificate: bound.certificate });
  }

  const recheck = recordTool({
    name: RECHECK_TOOL,
    title: 'Check held domains again',
    description: `For the platform's timers only: checks again, at their DNS host, this Sub-account's domains a restore held (up to ${RECHECK_BATCH} a run, the longest unchecked first), and serves each whose records are there again, as sites.domains.verify does; one whose records are not there yet is checked again on the next run.`,
    input: DueEvent,
    output: z.object({ served: z.number().int().nonnegative(), waiting: z.number().int().nonnegative() }),
    tables: ['sites_domains'],
    actionClass: 'irreversible',
    undo: { none: 'Remove the domain with sites.domains.remove.' },
    permission: manage,
    principals: ['system'],
    examples: [{ eventId: EXAMPLE_ID, type: 'sites.domains-recheck', recordKind: null, recordId: null, data: {}, activityId: null, occurredAt: '2027-02-04T00:00:00.000Z' }],
    handler: async (_input, context) => {
      const db = dbOf(context);
      const place = placeOf(context.tenant);
      const held = await rows<DomainRow>(
        db,
        `${SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND status = 'pending' AND held_since IS NOT NULL
          ORDER BY rechecked_at NULLS FIRST, id LIMIT ${RECHECK_BATCH} FOR UPDATE SKIP LOCKED`,
        [place.subAccountId, place.accountId],
      );
      let served = 0;
      for (const row of held) {
        try {
          await proveAndServe(context, db, place, row);
          await db.query('UPDATE sites_domains SET held_since = NULL, rechecked_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND id = $3', [place.subAccountId, place.accountId, row.id]);
          served++;
        } catch (error) {
          if (!(error instanceof ToolError) || error.body.code !== 'invalid_input') throw error;
          await db.query('UPDATE sites_domains SET rechecked_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND id = $3', [place.subAccountId, place.accountId, row.id]);
        }
      }
      const result = { served, waiting: held.length - served };
      return served === 0 ? kept(context, result) : result;
    },
  });

  const remove = recordTool({
    name: 'sites.domains.remove',
    title: 'Remove a custom domain',
    description: 'Disconnects a domain: the site and any sign-in on it stop answering on it together, and it can be connected again elsewhere.',
    input: z.object({ id: Id }),
    output: Domain,
    tables: ['sites_domains'],
    actionClass: 'irreversible',
    undo: { none: 'Connect the domain again with sites.domains.add.' },
    endsAccess: { journaled: 'sites.domain.removed' },
    permission: manage,
    examples: [{ id: EXAMPLE_ID }],
    handler: async (input, context) => {
      const db = dbOf(context);
      const place = placeOf(context.tenant);
      const row = await load(db, place, input.id, true);
      if (row.status === 'removed') return kept(context, out(row));
      const site = servedHost(row);
      if (boundAtEdge(row)) {
        await edgeCall(() => deps.edge.unbind(site));
        deps.routing.set(site, null);
        deps.routing.set(row.host, null);
      }
      context.activity.event({ type: 'sites.domain.removed', schemaVersion: 1, data: { domainId: row.id, host: row.host, hosts: [...new Set([row.host, site])] } });
      const removed = await save(context, db, place, row, { status: 'removed', certificate: null });
      await retirePortalHost(db, removed);
      return out(removed);
    },
  });

  const suspend = recordTool({
    name: 'sites.domains.suspend',
    title: 'Suspend a hostname',
    description: "Operators only: suspends one hostname after an abuse report, such as phishing: it stops serving at once while every other hostname keeps working, and Needs attention tells the Sub-account why. The Operator works in the Sub-account with the customer's approval to change it; no User suspends a hostname.",
    input: z.object({ host: z.string().min(1).max(253).optional(), id: Id.optional(), reason: z.string().trim().min(1).max(1000) }),
    output: Domain,
    tables: ['sites_domains'],
    actionClass: 'irreversible',
    undo: { none: 'An Operator lifts a suspension once the report is resolved.' },
    endsAccess: { journaled: 'sites.domain.suspended' },
    principals: ['operator'],
    permission: { module: MODULE, action: 'edit' },
    examples: [{ host: 'www.acmehome.example', reason: 'Phishing report' }, { id: EXAMPLE_ID, reason: 'Phishing report' }],
    handler: async (input, context) => {
      const db = dbOf(context);
      const place = placeOf(context.tenant);
      const host = input.host === undefined ? null : normalHost(input.host);
      if (input.host === undefined && input.id === undefined) refuse([{ path: 'host', message: 'Name the hostname to suspend.' }]);
      const row =
        input.id !== undefined
          ? await one<DomainRow>(db, `${SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND status <> 'removed' FOR UPDATE`, [place.subAccountId, place.accountId, input.id])
          : host === null
            ? undefined
            : await one<DomainRow>(db, `${SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND (host = $3 OR (root_mode = 'redirect-to-www' AND 'www.' || host = $3)) AND status IN ('verified', 'suspended', 'pending') FOR UPDATE`, [place.subAccountId, place.accountId, host]);
      if (!row) throw notFound();
      if (row.status === 'suspended') return kept(context, out(row));
      const site = servedHost(row);
      if (boundAtEdge(row)) {
        await edgeCall(() => deps.edge.suspend(site, true));
        deps.routing.set(site, null);
        deps.routing.set(row.host, null);
      }
      context.activity.event({
        type: 'sites.domain.suspended',
        schemaVersion: 1,
        data: {
          domainId: row.id,
          host: row.host,
          reason: input.reason,
          attention: {
            key: `site-domain-suspended:${row.id}`,
            kind: 'site-domain',
            title: `${row.host} is suspended`,
            detail: `We suspended ${row.host} after an abuse report: ${input.reason}. It no longer serves your site; your other domains keep working.`,
            fix: { label: 'Contact support to review the report and lift the suspension', tool: null, input: null, url: null },
            about: { kind: DOMAIN_KIND, id: row.id },
            right: { module: MODULE, action: 'manage-settings' },
          },
        },
      });
      const suspended = await save(context, db, place, row, { status: 'suspended', suspended_reason: input.reason });
      await retirePortalHost(db, suspended);
      return out(suspended);
    },
  });

  const get = recordTool({
    name: 'sites.domains.get',
    title: 'Read a custom domain',
    description: 'A custom domain: its project, status (pending, verified or suspended; a removed one reads as missing), the records to add at its DNS host, how a root domain is served, and its certificate.',
    input: z.object({ id: Id }),
    output: Domain,
    tables: [],
    actionClass: 'read',
    permission: { module: MODULE, action: 'view' },
    examples: [{ id: EXAMPLE_ID }],
    handler: async (input, context) => {
      const row = await load(dbOf(context), placeOf(context.tenant), input.id);
      if (row.status === 'removed') throw notFound();
      return out(row);
    },
  });

  const list = recordTool({
    name: 'sites.domains.list',
    title: 'List custom domains',
    description: "The Sub-account's custom domains, or one project's, or those of one purpose (a site's, or the Client Portal's own), oldest first: each with its project, purpose, status (pending, verified or suspended), the records to add at its DNS host and its certificate. Removed ones are not listed.",
    input: z.object({ projectId: Id.optional(), purpose: z.enum(['site', 'portal']).optional() }),
    output: z.object({ domains: z.array(Domain) }),
    tables: [],
    actionClass: 'read',
    permission: { module: MODULE, action: 'view' },
    examples: [{}, { projectId: EXAMPLE_ID }],
    handler: async (input, context) => {
      const place = placeOf(context.tenant);
      const found = await rows<DomainRow>(
        dbOf(context),
        `${SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND status <> 'removed' AND ($3::uuid IS NULL OR project_id = $3) AND ($4::text IS NULL OR purpose = $4) ORDER BY created_at, id LIMIT 500`,
        [place.subAccountId, place.accountId, input.projectId ?? null, input.purpose ?? null],
      );
      return { domains: found.map(out) };
    },
  });

  return [add, verify, remove, suspend, get, list, recheck];
}

export interface PortalDomain {
  accountId: string;
  brandId: string;
  host: string;
  subAccountId: string;
}

export function sitesPortalDomains(migrator: Pool): () => Promise<PortalDomain[]> {
  return async () => {
    const { rows } = await migrator.query<{ account_id: string; brand_id: string; host: string; sub_account_id: string }>(
      `SELECT d.account_id, s.brand_id, d.host, d.sub_account_id FROM sites_domains d
         JOIN sub_accounts s ON s.id = d.sub_account_id AND s.account_id = d.account_id
        WHERE d.purpose = 'portal' AND d.status = 'verified' AND s.deleted_at IS NULL`,
    );
    return rows.map((r) => ({ accountId: r.account_id, brandId: r.brand_id, host: r.host, subAccountId: r.sub_account_id }));
  };
}
