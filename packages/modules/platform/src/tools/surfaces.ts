// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { KINDS, accountRoleAllows, actingUser, filterEnv, hiddenAnywhere, hiddenFieldMatches, liveKinds, phoneQuery, recheckRecords, recordNames, resolveKind, roleOf, searchAttributes, type FilterEnv, type Place } from '@mados/record-core';
import { quoted, searchIndex, type IndexQuery, type SearchIndexOptions } from '@mados/search';
import { allows, type Role } from '@mados/roles';
import { createHmac, randomBytes } from 'node:crypto';
import { ToolError, cliManifest, hiddenFrom, internalTool, kept, mayCall, notAGuess, notByAPerson, proofSecret, readClaims, searchTools, signClaims, unknownTool, type AnyTool, type CliManifest, type PrincipalKind, type ToolContext } from '@mados/tools';
import { CALLBACK_PATH, SignInRefusal, inEmailDomains, normalEmailDomain, signInEndpoints, type PasswordService } from '@mados/identity';
import { appendAction } from '@mados/outbox';
import type { ClientBase, Pool } from 'pg';
import * as z from 'zod';
import { connectSteps } from '../connect-steps.ts';
import { SESSIONS_ENDED, resetEntryId, resetEvent, resetLine, type ResetTenant } from '../reset-entries.ts';
import { brandKeySet, signForBrand } from '../script-keys.ts';
import { EMAIL_CONFIRM_AGAIN, EMAIL_CONFIRM_LINK, EMAIL_CONFIRM_REQUESTED, EMAIL_UNCONFIRMED, EMAIL_UNCONFIRMED_KIND, MFA_PROOF, PASSKEY_CHALLENGE_ADDRESS, emailUnconfirmed, PASSWORD_UNCHOSEN, signInMarked, RESET_ADDRESS, RESET_EMAIL, SIGN_IN_ADDRESS, SIGN_IN_EMAIL, emailAttemptKey, offersWholeAccount, signInNeeds, signInUser, staffRealm } from '../sign-in.ts';
import { create, deleteOnMigrator, find, findHere, list, save, type PlatformObject } from '../store.ts';
import {
  EXAMPLE_ID,
  Id,
  Instant,
  PASSWORD_RESET,
  PEOPLE,
  Scope,
  dbOf,
  derivedId,
  forbidden,
  hash,
  invalid,
  isHttps,
  notFound,
  secret,
  omit,
  one,
  platformTool,
  requestHost,
  requireOwner,
  requireUser,
  roleHere,
  same,
} from '../util.ts';

interface Factor {
  what: 'factor';
  method: 'authenticator' | 'passkey';
  host?: string;
  passkeyId?: string;
}

function passkeyIdOf(registration: unknown): string | null {
  const id = registration !== null && typeof registration === 'object' && 'passkeyId' in registration ? (registration as { passkeyId?: unknown }).passkeyId : undefined;
  return typeof id === 'string' && id !== '' ? id : null;
}


const SCRIPT = 'script';
const SCRIPT_SOURCE = 'script-source';
const sourceIdOf = (scriptId: string, version: number): string => derivedId(SCRIPT_SOURCE, scriptId, String(version));
const MAX_SOURCE = 1024 * 1024;
const Slot = z.object({ slot: z.string(), label: z.string() });
interface VersionData {
  version: number;
  status: 'draft' | 'waiting-approval' | 'running' | 'replaced' | 'rolled-back';
  hosts: string[];
  scopes: string[];
  slots: { slot: string; label: string }[];
  sizeBytes: number;
  sourceHash: string;
  approvedBy?: string;
  approvedAt?: string;
}
interface Switches {
  on: boolean;
  brandIds: string[] | null;
  subAccounts: { all: true } | { only: string[] } | { except: string[] };
  views: 'sub-account' | 'account' | 'both';
}
interface ScriptData {
  name: string;
  running: number | null;
  versions: VersionData[];
  switches: Switches;
}
const ScriptVersion = z.object({
  version: z.number().int().min(1),
  status: z.enum(['draft', 'waiting-approval', 'running', 'replaced', 'rolled-back']),
  hosts: z.array(z.string()),
  scopes: z.array(Scope),
  slots: z.array(Slot),
  sizeBytes: z.number().int(),
});
const SubAccounts = z.union([z.object({ all: z.literal(true) }), z.object({ only: z.array(Id) }), z.object({ except: z.array(Id) })]);
const Script = z.object({
  id: Id,
  name: z.string(),
  running: z.number().int().nullable(),
  versions: z.array(ScriptVersion),
  switches: z.object({ on: z.boolean(), brandIds: z.array(Id).nullable(), subAccounts: SubAccounts, views: z.enum(['sub-account', 'account', 'both']) }),
});
const scriptOut = (s: PlatformObject<ScriptData>) => ({
  id: s.id,
  name: s.data.name,
  running: s.data.running,
  versions: s.data.versions.map((v) => omit(v, 'sourceHash')),
  switches: s.data.switches,
});
const ScriptSource = {
  source: z.string(),
  hosts: z.array(z.string()).default([]),
  scopes: z.array(Scope).default([]),
  slots: z.array(Slot).default([]),
};

function checkSource(input: { source: string; hosts: string[] }): void {
  if (Buffer.byteLength(input.source, 'utf8') > MAX_SOURCE) throw invalid('source', 'A script may be at most 1 MB.');
  if (input.hosts.length > 20) throw invalid('hosts', 'A script may list at most 20 hosts.');
}

function accountOnly(context: ToolContext): void {
  if (context.tenant.subAccountId !== null) throw forbidden("Scripts belong to the Account; a Sub-account's own staff cannot change them.");
}

export function hostOf(value: string): string {
  return value.trim().toLowerCase().replace(/^[a-z][a-z0-9+.-]*:\/\//, '').replace(/[/?#].*$/, '').replace(/:\d+$/, '').replace(/\.$/, '');
}

export async function blockedHosts(migrator: Pool, hosts: readonly string[]): Promise<Map<string, string>> {
  const wanted = [...new Set(hosts.map(hostOf))].filter((h) => h !== '');
  if (wanted.length === 0) return new Map();
  const { rows } = await migrator.query<{ host: string; blocked: string }>(
    `SELECT h AS host, b.host AS blocked FROM unnest($1::text[]) h
       JOIN public.platform_script_host_blocks b ON h = b.host OR right(h, length(b.host) + 1) = '.' || b.host`,
    [wanted],
  );
  return new Map(rows.map((r) => [r.host, r.blocked]));
}

function blockedIn(s: ScriptData, blocked: ReadonlyMap<string, string>): string[] {
  const version = s.versions.find((v) => v.version === s.running);
  return [...new Set((version?.hosts ?? []).map(hostOf).flatMap((h) => { const b = blocked.get(h); return b === undefined ? [] : [b]; }))];
}

function runsIn(s: ScriptData, subAccountId: string | null, brandId: string | null, allOn: boolean, blocked: ReadonlyMap<string, string> = new Map()): boolean {
  if (!allOn || !s.switches.on || s.running === null) return false;
  if (blockedIn(s, blocked).length > 0) return false;
  if (s.switches.brandIds !== null && (brandId === null || !s.switches.brandIds.includes(brandId))) return false;
  if (subAccountId === null) return s.switches.views !== 'sub-account';
  if (s.switches.views === 'account') return false;
  const where = s.switches.subAccounts;
  if ('all' in where) return true;
  if ('only' in where) return where.only.includes(subAccountId);
  return !where.except.includes(subAccountId);
}

const ALL_SCRIPTS = 'scripts-all';

async function approverOf(context: ToolContext): Promise<string | null> {
  if (context.tenant.principal.kind !== 'user' || notByAPerson(context)) return null;
  const role = await roleHere(context);
  return role?.builtIn === 'owner' || role?.builtIn === 'admin' ? context.tenant.principal.id : null;
}

function approvedReach(s: ScriptData | null): { hosts: readonly string[]; scopes: readonly string[] } {
  const versions = s?.versions ?? [];
  const approved = versions
    .filter((v) => v.approvedAt !== undefined)
    .sort((a, b) => (a.approvedAt ?? '').localeCompare(b.approvedAt ?? '') || a.version - b.version)
    .at(-1);
  if (approved) return approved;
  const before = s !== null && s.running !== null ? versions.find((v) => v.version === s.running) : undefined;
  return before ?? { hosts: [], scopes: [] };
}

function mayRun(s: ScriptData | null, version: VersionData, approver: string | null, approves: boolean, at: number): { run: true; version: VersionData } | { run: false } {
  if (version.approvedAt !== undefined) return { run: true, version };
  const reach = approvedReach(s);
  const within = version.hosts.every((h) => reach.hosts.includes(h)) && version.scopes.every((x) => reach.scopes.includes(x));
  if (approver !== null && (within || approves)) return { run: true, version: { ...version, approvedBy: approver, approvedAt: new Date(at).toISOString() } };
  return within ? { run: true, version } : { run: false };
}

const Loose = z.object({ id: Id.optional() }).loose();

function later(name: string, title: string, description: string, input: z.ZodObject, actionClass: 'reversible' | 'irreversible' | 'read', example: Record<string, unknown>, permission: { module: string; action: 'view' | 'create' | 'edit' | 'manage-settings' | 'publish' }): AnyTool {
  const kind = `later-${name.split('.').slice(0, -1).join('-').replace(/[^a-z0-9-]/g, '-')}`;
  return platformTool({
    name,
    title,
    description,
    input,
    output: Loose,
    tables: actionClass === 'read' ? [] : ['platform_objects'],
    actionClass,
    permission,
    examples: [example],
    handler: async (raw, context) => {
      const values: Record<string, unknown> = raw;
      if (actionClass === 'read') {
        if (typeof values['id'] === 'string') {
          const found = await findHere(context, kind, values['id']);
          if (!found) throw notFound();
          return { id: found.id, ...found.data };
        }
        return { items: (await list(dbOf(context), kind)).map((o) => ({ id: o.id, ...o.data })), stage: 'later' };
      }
      if (typeof values['id'] === 'string') {
        const found = await findHere(context, kind, values['id'], { lock: true });
        if (!found) throw notFound();
        const saved = await save(context, found, { ...found.data, ...values, removed: name.endsWith('.remove') ? true : (found.data['removed'] ?? false) });
        return saved === found ? kept(context, { id: saved.id, ...saved.data }) : { id: saved.id, ...saved.data };
      }
      const made = await create(context, { kind, data: { tool: name, ...values, status: 'received' } });
      return { id: made.id, ...made.data };
    },
  });
}

export interface SurfaceOptions {
  signupHosts: readonly string[];
  installHost?: string | null;
  mcpHost?: string | null;
  catalog: () => readonly AnyTool[];
  scriptKey: string;
  linkKey?: string | Buffer;
  now: () => number;
  search?: SearchIndexOptions;
  migrator: Pool;
  passwords?: PasswordService;
  frameUrl: (brandId: string, hosts: readonly string[]) => string;
}

function closest(name: string, names: readonly string[]): string[] {
  const distance = (a: string, b: string) => {
    let previous = Array.from({ length: b.length + 1 }, (_, i) => i);
    for (let i = 1; i <= a.length; i++) {
      const current = [i];
      for (let j = 1; j <= b.length; j++) current[j] = Math.min((previous[j] ?? 0) + 1, (current[j - 1] ?? 0) + 1, (previous[j - 1] ?? 0) + (a[i - 1] === b[j - 1] ? 0 : 1));
      previous = current;
    }
    return previous[b.length] ?? 0;
  };
  return [...names].sort((a, b) => distance(name, a) - distance(name, b)).slice(0, 3);
}

async function placeBrand(context: ToolContext): Promise<string | null> {
  if (context.tenant.subAccountId === null && context.tenant.brandId !== undefined) return context.tenant.brandId;
  return (await brandOf(context))?.id ?? null;
}

function brandOf(context: ToolContext): Promise<{ id: string; name: string } | undefined> {
  const db = dbOf(context);
  return context.tenant.subAccountId === null
    ? one<{ id: string; name: string }>(db, 'SELECT id, name FROM brands WHERE account_id = tenancy.account_id() ORDER BY is_default DESC, created_at LIMIT 1')
    : one<{ id: string; name: string }>(db, 'SELECT b.id, b.name FROM sub_accounts s JOIN brands b ON b.account_id = s.account_id AND b.id = s.brand_id WHERE s.id = $1', [context.tenant.subAccountId]);
}

export function surfaceTools(options: SurfaceOptions): AnyTool[] {
  const signedIn = async (accountId: string, userId: string, now: number): Promise<void> => {
    await options.migrator.query('UPDATE users SET signed_in_at = $3 WHERE account_id = $1 AND id = $2', [accountId, userId, new Date(now)]);
  };

  const scriptCreate = platformTool({
    name: 'scripts.create',
    title: 'Add an Account script',
    description: "Adds JavaScript the Account runs in the app for its staff, in a sandboxed frame, through the extension message API, acting with the viewing User's rights and adding items only to named slots. Its first version runs at once when an Owner or Admin adds it, or when it names no outside hosts or scopes; otherwise it waits for an Owner's or Admin's approval. Scripts belong to the Account.",
    input: z.object({ name: z.string().trim().min(1), ...ScriptSource }),
    output: Script,
    tables: ['platform_objects'],
    actionClass: 'reversible',
    scope: 'account',
    permission: { module: 'settings', action: 'manage-settings' },
    examples: [{ name: 'help', source: "madops.slots.add('menu-link', { label: 'Help' })", slots: [{ slot: 'menu-link', label: 'Help' }] }],
    handler: async (input, context) => {
      accountOnly(context);
      checkSource(input);
      const asked: VersionData = { version: 1, status: 'running', hosts: input.hosts, scopes: input.scopes, slots: input.slots, sizeBytes: Buffer.byteLength(input.source, 'utf8'), sourceHash: hash(input.source) };
      const may = mayRun(null, asked, await approverOf(context), true, context.now());
      const version: VersionData = may.run ? may.version : { ...asked, status: 'waiting-approval' };
      const made = await create<ScriptData>(context, {
        kind: SCRIPT,
        subAccountId: null,
        data: { name: input.name, running: may.run ? 1 : null, versions: [version], switches: { on: true, brandIds: null, subAccounts: { all: true }, views: 'both' } },
      });
      await keepSource(context, made.id, 1, input.source);
      return scriptOut(made);
    },
  });

  async function keepSource(context: ToolContext, scriptId: string, version: number, source: string): Promise<void> {
    await create(context, { kind: SCRIPT_SOURCE, id: sourceIdOf(scriptId, version), subAccountId: null, data: { scriptId, version, source } });
  }

  async function ownScript(context: ToolContext, id: string): Promise<PlatformObject<ScriptData>> {
    accountOnly(context);
    const s = await findHere<ScriptData>(context, SCRIPT, id, { lock: true });
    if (!s) throw notFound();
    return s;
  }

  const scriptPublish = platformTool({
    name: 'scripts.publish',
    title: 'Publish an Account script version',
    description: 'Saves an unchanging new version of a script and runs it, unless it adds hosts or scopes: then it waits for an Owner or Admin, and the running version keeps running. A draft is saved without running.',
    input: z.object({ id: Id, ...ScriptSource, draft: z.boolean().optional() }),
    output: Script,
    tables: ['platform_objects'],
    actionClass: 'reversible',
    scope: 'account',
    permission: { module: 'settings', action: 'manage-settings' },
    examples: [{ id: EXAMPLE_ID, source: "madops.slots.add('menu-link', { label: 'Help' })" }],
    handler: async (input, context) => {
      const s = await ownScript(context, input.id);
      checkSource(input);
      const number = s.data.versions.map((v) => v.version).reduce((m, v) => Math.max(m, v), -Infinity) + 1;
      const asked: VersionData = { version: number, status: 'running', hosts: input.hosts, scopes: input.scopes, slots: input.slots, sizeBytes: Buffer.byteLength(input.source, 'utf8'), sourceHash: hash(input.source) };
      const may = input.draft === true ? null : mayRun(s.data, asked, await approverOf(context), s.data.running === null, context.now());
      const status: VersionData['status'] = may === null ? 'draft' : may.run ? 'running' : 'waiting-approval';
      const versions = s.data.versions.map((v) => (status === 'running' && v.status === 'running' ? { ...v, status: 'replaced' as const } : v));
      versions.push(may?.run === true ? may.version : { ...asked, status });
      const saved = await save(context, s, { ...s.data, versions, running: status === 'running' ? number : s.data.running });
      await keepSource(context, s.id, number, input.source);
      return scriptOut(saved);
    },
  });

  const scriptRollback = platformTool({
    name: 'scripts.rollback',
    title: 'Roll back an Account script',
    description: "Runs another version of a script: an earlier one again, or a draft or one waiting for approval. One going beyond the hosts and scopes an Owner or Admin approved last runs only when an Owner or Admin rolls back to it, which approves it; for anyone else it waits for that approval.",
    input: z.object({ id: Id, version: z.number().int().min(1) }),
    output: Script,
    tables: ['platform_objects'],
    actionClass: 'reversible',
    scope: 'account',
    permission: { module: 'settings', action: 'manage-settings' },
    examples: [{ id: EXAMPLE_ID, version: 1 }],
    handler: async (input, context) => {
      const s = await ownScript(context, input.id);
      const target = s.data.versions.find((v) => v.version === input.version);
      if (!target) throw invalid('version', `The script has no version ${input.version}.`);
      if (s.data.running === input.version) return kept(context, scriptOut(s));
      const may = mayRun(s.data, target, await approverOf(context), true, context.now());
      if (!may.run) {
        if (target.status === 'waiting-approval') return kept(context, scriptOut(s));
        const versions = s.data.versions.map((v) => (v.version === input.version ? { ...v, status: 'waiting-approval' as const } : v));
        return scriptOut(await save(context, s, { ...s.data, versions }));
      }
      const versions = s.data.versions.map((v) => (v.version === input.version ? { ...may.version, status: 'running' as const } : v.version === s.data.running ? { ...v, status: 'rolled-back' as const } : v));
      return scriptOut(await save(context, s, { ...s.data, versions, running: input.version }));
    },
  });

  const scriptSwitches = platformTool({
    name: 'scripts.switches.set',
    title: 'Choose where Account scripts run',
    description: "Sets one script's switches (on, Brands, Sub-accounts, views), or turns every script on or off at once when no script is named.",
    input: z.object({ id: Id.optional(), on: z.boolean().optional(), brandIds: z.array(Id).nullable().optional(), subAccounts: SubAccounts.optional(), views: z.enum(['sub-account', 'account', 'both']).optional() }),
    output: z.object({ scripts: z.array(Script), allOn: z.boolean() }),
    tables: ['platform_objects'],
    actionClass: 'reversible',
    scope: 'account',
    permission: { module: 'settings', action: 'manage-settings' },
    examples: [{ on: false }, { on: true }, { on: false }],
    handler: async (input, context) => {
      accountOnly(context);
      const db = dbOf(context);
      if (input.id === undefined) {
        if (input.on === undefined) throw invalid('on', 'Say whether every script runs (on) or stops (off).');
        const id = derivedId(ALL_SCRIPTS, context.tenant.accountId);
        const found = await find<{ on: boolean }>(db, ALL_SCRIPTS, id, { lock: true, deleted: true });
        if (!found) {
          if (input.on) context.activity.keep();
          else await create(context, { kind: ALL_SCRIPTS, id, subAccountId: null, data: { on: false } });
        } else {
          const current = found.deletedAt === null ? found.data.on : true;
          if (current === input.on) context.activity.keep();
          else await save(context, found, { on: input.on }, { deleted: false });
        }
      } else {
        const s = await ownScript(context, input.id);
        const next: Switches = {
          on: input.on ?? s.data.switches.on,
          brandIds: input.brandIds === undefined ? s.data.switches.brandIds : input.brandIds,
          subAccounts: input.subAccounts ?? s.data.switches.subAccounts,
          views: input.views ?? s.data.switches.views,
        };
        const saved = await save(context, s, { ...s.data, switches: next });
        if (saved === s) context.activity.keep();
      }
      const allOn = await allScriptsOn(context);
      return { scripts: (await list<ScriptData>(db, SCRIPT)).map(scriptOut), allOn };
    },
  });

  async function allScriptsOn(context: ToolContext): Promise<boolean> {
    const found = await list<{ on: boolean }>(dbOf(context), ALL_SCRIPTS);
    return found[0]?.data.on ?? true;
  }

  const scriptList = platformTool({
    name: 'scripts.list',
    title: 'List Account scripts',
    description: 'In a Sub-account: the Account scripts and whether each runs there, with their hosts and scopes. From Account scope: every script. A script that loads a host on our blocklist runs nowhere, and names it (blockedHosts).',
    input: z.object({}),
    output: z.object({ scripts: z.array(Script.extend({ runsHere: z.boolean(), blockedHosts: z.array(z.string()), setBy: z.literal('account') })), allOn: z.boolean() }),
    tables: [],
    actionClass: 'read',
    permission: { module: 'contacts', action: 'view' },
    examples: [{}],
    handler: async (_input, context) => {
      const allOn = await allScriptsOn(context);
      const found = await list<ScriptData>(dbOf(context), SCRIPT);
      const blocked = await blockedHosts(options.migrator, found.flatMap((s) => s.data.versions.find((v) => v.version === s.data.running)?.hosts ?? []));
      const brandId = await placeBrand(context);
      const scripts = found.map((s) => ({ ...scriptOut(s), runsHere: runsIn(s.data, context.tenant.subAccountId, brandId, allOn, blocked), blockedHosts: blockedIn(s.data, blocked), setBy: 'account' as const }));
      return { scripts, allOn };
    },
  });

  async function mayChangeScripts(context: ToolContext): Promise<boolean> {
    if (context.tenant.subAccountId === null) return (await context.mayDo?.('settings', 'manage-settings')) === true;
    if (context.tenant.principal.kind !== 'user' || notByAPerson(context)) return false;
    return accountRoleAllows(dbOf(context), context.tenant, 'settings', 'manage-settings');
  }

  async function runningScript(context: ToolContext, id: string) {
    const s = await find<ScriptData>(dbOf(context), SCRIPT, id);
    const here = context.tenant.subAccountId;
    const blocked = s ? await blockedHosts(options.migrator, s.data.versions.find((v) => v.version === s.data.running)?.hosts ?? []) : new Map<string, string>();
    if (!s || (s.subAccountId !== null && s.subAccountId !== here) || !runsIn(s.data, here, await placeBrand(context), await allScriptsOn(context), blocked)) throw notFound();
    const version = s.data.versions.find((v) => v.version === s.data.running);
    if (!version) throw notFound();
    return { s, version };
  }

  const scriptSource = platformTool({
    name: 'scripts.source.get',
    title: "Read an Account script's code",
    description:
      "The code of an Account script where the call is, for the app's sandboxed frame to run: its running version there, with the hosts, scopes and slots that version declares, and the address of the frame it runs in (`frame`, on the Brand's own host under the scripts domain, never the app's). A User who may change the Account's settings may also read another version by its number (a draft they preview in their own tab). A script that does not run here answers not found.",
    input: z.object({ id: Id, version: z.coerce.number().int().min(1).optional() }),
    output: z.object({ id: Id, version: z.number().int(), source: z.string(), hosts: z.array(z.string()), scopes: z.array(Scope), slots: z.array(Slot), frame: z.string() }),
    tables: [],
    actionClass: 'read',
    principals: PEOPLE,
    permission: { module: 'contacts', action: 'view' },
    examples: [{ id: EXAMPLE_ID }],
    handler: async (input, context) => {
      const db = dbOf(context);
      let found: { s: PlatformObject<ScriptData>; version: VersionData };
      const runningHere = await runningScript(context, input.id).catch((error: unknown) => {
        if (error instanceof ToolError && error.body.code === 'not_found') return null;
        throw error;
      });
      if (input.version === undefined || runningHere?.version.version === input.version) {
        if (runningHere === null) throw notFound();
        found = runningHere;
      } else {
        if (context.tenant.subAccountId !== null && runningHere === null) throw notFound();
        if (!(await mayChangeScripts(context))) throw notFound();
        const s = await find<ScriptData>(db, SCRIPT, input.id);
        const version = s?.data.versions.find((v) => v.version === input.version);
        if (!s || s.subAccountId !== null || !version) throw notFound();
        found = { s, version };
      }
      const kept = await find<{ source: string }>(db, SCRIPT_SOURCE, sourceIdOf(found.s.id, found.version.version));
      if (!kept) throw notFound();
      const { version } = found;
      const brandId = context.tenant.brandId ?? (await brandOf(context))?.id;
      if (brandId === undefined) throw notFound();
      return { id: found.s.id, version: version.version, source: kept.data.source, hosts: version.hosts, scopes: version.scopes, slots: version.slots, frame: options.frameUrl(brandId, version.hosts) };
    },
  });

  const scriptCall = platformTool({
    name: 'scripts.tools.call',
    calls: 'any',
    title: 'Call a tool from an Account script',
    description:
      "Calls a tool from a running Account script as the viewing User, within the script's approved scopes. Its effect is the called tool's. The script acts for the User as an agent does: a sensitive action, or a call deleting more than 20 items, waits for the User's approval (approval_required, filed in Approvals as made through the script), and runs once when called again with that approval.",
    input: z.object({ scriptId: Id, name: z.string(), input: z.unknown() }),
    forCode: (input) => `script:${input.scriptId}`,
    output: z.object({ result: z.unknown() }).loose(),
    tables: ['platform_objects'],
    actionClass: 'reversible',
    principals: PEOPLE,
    permission: { module: 'contacts', action: 'view' },
    examples: [{ scriptId: EXAMPLE_ID, name: 'contacts.list', input: {} }],
    handler: async (input, context) => {
      const { version } = await runningScript(context, input.scriptId);
      const tool = options.catalog().find((t) => t.name === input.name);
      if (!tool) throw forbidden(`The script may not call ${input.name}: it is outside the script's approved scopes.`);
      const result = await context.tools.call(input.name, input.input, { codeScopes: version.scopes, asOwnAction: true });
      if (!result.ok) throw new ToolError(result.error);
      if (tool.actionClass === 'read') context.activity.event({ type: 'scripts.tool.called', schemaVersion: 1, data: { scriptId: input.scriptId, tool: input.name } });
      return { result: result.data };
    },
  });

  const scriptIdentity = platformTool({
    name: 'scripts.identity.assert',
    notShownOnce: ['token'] ,
    title: 'Name the User to a script host',
    description: 'Issues a short-lived signed token naming the viewing User, for one host the script lists, so its own service knows who is using it.',
    input: z.object({ scriptId: Id, host: z.string() }),
    output: z.object({ token: z.string(), expiresAt: Instant }),
    tables: ['platform_objects'],
    answersCredential: "a signed assertion of who the caller is, for a script's own service",
    ownCodeCredential: (input) => `script:${input.scriptId}`,
    actionClass: 'irreversible',
    principals: PEOPLE,
    permission: { module: 'contacts', action: 'view' },
    examples: [{ scriptId: EXAMPLE_ID, host: 'chat.harbor.example' }],
    handler: async (input, context) => {
      const { s, version } = await runningScript(context, input.scriptId);
      if (!version.hosts.includes(input.host)) throw invalid('host', `The script does not list ${input.host}.`);
      const issuedAt = context.now();
      const expiresAt = issuedAt + 60_000;
      const pseudonym = createHmac('sha256', options.scriptKey).update(`script-user:${context.tenant.accountId}:${requireUser(context.tenant)}`).digest('hex').slice(0, 32);
      const brand = await brandOf(context);
      if (!brand) throw new ToolError({ code: 'internal', message: 'This place has no Brand to sign for.' });
      const token = await signForBrand(options.scriptKey, brand.id, { sub: pseudonym, aud: input.host, script: s.id, subAccount: context.tenant.subAccountId, brand: brand.id }, { issuedAt, expiresAt });
      context.activity.event({ type: 'scripts.identity.asserted', schemaVersion: 1, data: { scriptId: s.id, host: input.host } });
      return { token, expiresAt: new Date(expiresAt).toISOString() };
    },
  });

  const operatorOnly = (context: ToolContext) => {
    if (context.tenant.principal.kind !== 'operator') throw forbidden('Only our own support staff (Operators) keep the blocklist of script hosts.');
  };

  const blockedHostSet = platformTool({
    name: 'scripts.blocked-hosts.set',
    title: 'Block a script host',
    description:
      "Operators only: puts a host on our blocklist of script hosts (blocked true, with the reason), or takes it off. No Account script that loads it, or a subdomain of it, runs anywhere, and each Account using one sees it in Needs attention. Customers never change the list.",
    input: z.object({ host: z.string().trim().min(1).max(300), blocked: z.boolean(), reason: z.string().trim().min(1).max(500).optional() }),
    output: z.object({ host: z.string(), blocked: z.boolean() }),
    tables: ['platform_script_host_blocks'],
    actionClass: 'irreversible',
    undo: { none: 'Set it again the other way: blocking or letting a host back is its own change.' },
    permission: { module: 'operations', action: 'manage-settings' },
    principals: ['operator', 'user'],
    examples: [{ host: 'cdn.bad.example', blocked: true, reason: 'Serves malware' }],
    handler: async (input, context) => {
      operatorOnly(context);
      const host = hostOf(input.host);
      if (!/^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)+$/.test(host)) throw invalid('host', `${input.host} is not a host name, such as cdn.example.com.`);
      if (input.blocked && input.reason === undefined) throw invalid('reason', 'Say why the host is blocked; Accounts that use it see the reason.');
      const changed = input.blocked
        ? await options.migrator.query(
            `INSERT INTO public.platform_script_host_blocks (host, reason, blocked_by) VALUES ($1, $2, $3)
             ON CONFLICT (host) DO UPDATE SET reason = excluded.reason, blocked_by = excluded.blocked_by
              WHERE public.platform_script_host_blocks.reason IS DISTINCT FROM excluded.reason`,
            [host, input.reason ?? '', context.tenant.principal.id],
          )
        : await options.migrator.query('DELETE FROM public.platform_script_host_blocks WHERE host = $1', [host]);
      const out = { host, blocked: input.blocked };
      if ((changed.rowCount ?? 0) === 0) return kept(context, out);
      context.activity.event({ type: input.blocked ? 'scripts.host.blocked' : 'scripts.host.unblocked', schemaVersion: 1, data: { host } });
      return out;
    },
  });

  const blockedHostList = platformTool({
    name: 'scripts.blocked-hosts.list',
    title: 'List blocked script hosts',
    description: 'Operators only: our blocklist of script hosts, with why and when each was blocked.',
    input: z.object({}),
    output: z.object({ hosts: z.array(z.object({ host: z.string(), reason: z.string(), blockedAt: Instant })) }),
    tables: [],
    actionClass: 'read',
    permission: { module: 'operations', action: 'view' },
    principals: ['operator', 'user'],
    examples: [{}],
    handler: async (_input, context) => {
      operatorOnly(context);
      const { rows } = await options.migrator.query<{ host: string; reason: string; blocked_at: Date }>('SELECT host, reason, blocked_at FROM public.platform_script_host_blocks ORDER BY host');
      return { hosts: rows.map((r) => ({ host: r.host, reason: r.reason, blockedAt: r.blocked_at.toISOString() })) };
    },
  });

  const JsonWebKey = z.object({ kty: z.string(), crv: z.string(), x: z.string(), kid: z.string(), alg: z.string(), use: z.string() });

  const scriptIdentityKeys = platformTool({
    name: 'scripts.identity.keys',
    title: "Read a Brand's script signing keys",
    description:
      "The public keys a Brand's script identity tokens are signed with, as a JSON Web Key Set: the Account's own server checks a token (EdDSA, its key named by kid, its issuer brand:<id>) against them, with no shared secret. Public on the Brand's host; from a session, the place's Brand or the one named.",
    input: z.object({ brandId: Id.optional() }),
    output: z.object({ brandId: Id, keys: z.array(JsonWebKey) }),
    tables: [],
    actionClass: 'read',
    principals: ['visitor', ...PEOPLE],
    permission: { module: 'contacts', action: 'view' },
    visitor: { host: true, token: () => null },
    examples: [{}],
    handler: async (input, context) => {
      const visitor = context.tenant.principal.kind === 'visitor';
      const wanted = visitor ? (context.tenant.brandId ?? null) : (input.brandId ?? (await brandOf(context))?.id ?? null);
      if (wanted === null || (visitor && input.brandId !== undefined && input.brandId !== wanted)) throw notFound();
      const brand = await one<{ id: string }>(options.migrator as unknown as ClientBase, 'SELECT id FROM brands WHERE account_id = $1 AND id = $2', [context.tenant.accountId, wanted]);
      if (!brand) throw notFound();
      const set = await brandKeySet(options.scriptKey, brand.id);
      return { brandId: brand.id, keys: set.keys.map((k) => ({ kty: String(k.kty), crv: String(k.crv), x: String(k.x), kid: String(k.kid), alg: String(k.alg), use: String(k.use) })) };
    },
  });

  const SIGN_IN = 'sign-in';
  const mfaEnrol = platformTool({
    name: 'auth.mfa.enrol',
    title: 'Enrol two-factor or a passkey',
    description:
      "Enrols an authenticator app or a passkey for your own sign-in, with recovery codes shown once. The app's secret and the recovery codes are the sign-in service's, which checks them; each recovery code signs in once in place of the app's code. With a second factor already set up, proof is a code from it (the app's code or a recovery code), which replacing it needs.",
    input: z.object({ method: z.enum(['authenticator', 'passkey']), proof: proofSecret(z.string().max(100)).optional(), passkey: notAGuess(z.unknown()).optional() }),
    output: z.object({ method: z.enum(['authenticator', 'passkey']), secret: z.string().nullable(), recoveryCodes: z.array(z.string()), host: z.string() }),
    shownOnce: ['secret', 'recoveryCodes'],
    changesSignIn: 'the second factors you sign in with',
    tables: ['platform_objects'],
    actionClass: 'irreversible',
    undo: { none: 'Remove the factor with auth.mfa.remove, which asks for your password or a code first.' },
    principals: PEOPLE,
    permission: { module: 'contacts', action: 'view' },
    attemptLimits: [MFA_PROOF],
    examples: [{ method: 'authenticator' }],
    handler: async (input, context) => {
      const me = requireUser(context.tenant);
      const at = await signInHostOf(context, me);
      if (options.passwords === undefined || at === null) throw invalid('method', 'Two-factor needs the sign-in service, which is not connected here.');
      const existing = await one(
        options.migrator as unknown as ClientBase,
        "SELECT 1 FROM platform_objects WHERE account_id = $1 AND kind = 'sign-in' AND deleted_at IS NULL AND user_id = $2 AND data->>'what' = 'factor' LIMIT 1",
        [context.tenant.accountId, me],
      );
      if (existing !== undefined) {
        const code = input.proof?.trim() ?? '';
        if (code === '') throw invalid('proof', 'Enter a code from your authenticator app, or a recovery code, to replace your second factor.');
        await context.attempts.count(MFA_PROOF, me);
        const verdict = await options.passwords.checkSecondFactor(at.host, at.email, code);
        if (verdict === 'paused') throw new ToolError({ code: 'quota_exceeded', message: 'Too many wrong codes: try again in a few minutes.' });
        if (verdict !== 'passed') throw invalid('proof', 'The code is wrong.');
        await context.attempts.passed(MFA_PROOF, me);
      }
      if (input.method === 'passkey') {
        if (input.passkey === undefined) throw invalid('passkey', "Make the passkey with this device's authenticator first.");
        if (!(await options.passwords.addPasskey(at.host, at.email, input.passkey))) throw invalid('passkey', 'The passkey did not verify; make it again on this page.');
      }
      const value = input.method === 'authenticator' ? (await options.passwords.addAuthenticator(at.host, at.email)).secret : null;
      const codes = (await options.passwords.addRecoveryCodes(at.host, at.email)).codes;
      if (input.method === 'authenticator') for (const old of (await factorsOf(context, me)).filter((f) => f.data.method === 'authenticator')) await save(context, old, old.data, { deleted: true });
      const passkeyId = input.method === 'passkey' ? passkeyIdOf(input.passkey) : null;
      await create(context, { kind: SIGN_IN, subAccountId: null, userId: me, data: { what: 'factor', method: input.method, ...(input.method === 'passkey' ? { host: at.host, ...(passkeyId === null ? {} : { passkeyId }) } : {}) } });
      if (input.method === 'passkey') await deleteOnMigrator(context, options.migrator, EMAIL_UNCONFIRMED_KIND, "o.user_id IS NULL AND o.data->>'what' = $3 AND o.data->>'userId' = $4", [PASSWORD_UNCHOSEN, me]);
      const brand = await brandOf(context);
      return { method: input.method, secret: value, recoveryCodes: codes, host: brand?.name ?? '' };
    },
  });

  const passkeyOptions = platformTool({
    name: 'auth.mfa.passkey-options',
    title: 'Start adding a passkey',
    description:
      "Registration options for a new passkey for your own sign-in on this Brand host: the browser's authenticator makes the passkey from them, and auth.mfa.enrol takes { passkeyId, credential } as its passkey. A passkey works only on the host it was made on.",
    input: z.object({}),
    output: z.object({ passkeyId: z.string(), options: z.unknown() }),
    changesSignIn: 'the passkeys you sign in with',
    tables: [],
    actionClass: 'read',
    principals: PEOPLE,
    permission: { module: 'contacts', action: 'view' },
    examples: [{}],
    handler: async (_input, context) => {
      const me = requireUser(context.tenant);
      const at = await signInHostOf(context, me);
      const started = options.passwords?.startPasskey === undefined || at === null ? null : await options.passwords.startPasskey(at.host, at.email);
      if (started === null) throw invalid('method', 'Passkeys need the sign-in service, which is not connected here.');
      return started;
    },
  });

  async function factorsOf(context: ToolContext, userId: string): Promise<PlatformObject<Factor>[]> {
    return list<Factor>(dbOf(context), SIGN_IN, `o.user_id = $2 AND o.sub_account_id IS NULL AND o.data->>'what' = 'factor'`, [userId]);
  }

  function shownFactors(factors: readonly PlatformObject<Factor>[]): PlatformObject<Factor>[] {
    const app = factors.filter((f) => f.data.method === 'authenticator').at(-1);
    return factors.filter((f) => f.data.method === 'passkey' || f === app);
  }

  async function mfaRequired(accountId: string): Promise<boolean> {
    const row = await one(
      options.migrator as unknown as ClientBase,
      "SELECT 1 FROM platform_objects WHERE account_id = $1 AND kind = 'sign-in' AND deleted_at IS NULL AND user_id IS NULL AND data->>'what' = 'mfa-required' AND data->>'required' = 'true' LIMIT 1",
      [accountId],
    );
    return row !== undefined;
  }

  const FactorOut = z.object({ id: Id, method: z.enum(['authenticator', 'passkey']), addedAt: Instant, host: z.string().nullable() });
  const factorOut = (f: PlatformObject<Factor>) => ({ id: f.id, method: f.data.method, addedAt: f.createdAt, host: f.data.method === 'passkey' ? (f.data.host ?? null) : null });

  const mfaList = platformTool({
    name: 'auth.mfa.list',
    title: 'List your two-factor methods',
    description:
      "Your own second factors: your authenticator app and each passkey (with the Brand host it works on), when each was added, and whether the Account requires two-factor. Never a secret or a recovery code.",
    input: z.object({}),
    output: z.object({ factors: z.array(FactorOut), required: z.boolean() }),
    tables: [],
    actionClass: 'read',
    principals: PEOPLE,
    permission: { module: 'contacts', action: 'view' },
    examples: [{}],
    handler: async (_input, context) => {
      const me = requireUser(context.tenant);
      return { factors: shownFactors(await factorsOf(context, me)).map(factorOut), required: await mfaRequired(context.tenant.accountId) };
    },
  });

  const mfaRemove = platformTool({
    name: 'auth.mfa.remove',
    title: 'Remove a two-factor method',
    description:
      "Removes one of your own second factors (auth.mfa.list's id): your authenticator app, or a passkey. Proof first: your password, or a code from your authenticator app or a recovery code. Your last factor cannot go while the Account requires two-factor; with it, your recovery codes go too.",
    input: z.object({ id: Id, password: proofSecret(z.string().max(1000)).optional(), code: proofSecret(z.string().max(100)).optional() }),
    output: z.object({ id: Id, method: z.enum(['authenticator', 'passkey']), remaining: z.number().int() }),
    changesSignIn: 'the second factors you sign in with',
    tables: ['platform_objects'],
    actionClass: 'irreversible',
    undo: { none: 'Add the factor again with auth.mfa.enrol.' },
    principals: PEOPLE,
    permission: { module: 'contacts', action: 'view' },
    accountShared: ['id'],
    attemptLimits: [MFA_PROOF],
    examples: [{ id: EXAMPLE_ID, password: 'example-password' }],
    handler: async (input, context) => {
      const me = requireUser(context.tenant);
      const mine = await factorsOf(context, me);
      const target = shownFactors(mine).find((f) => f.id === input.id);
      if (target === undefined) throw notFound();
      const service = options.passwords;
      const at = await signInHostOf(context, me);
      if (service?.removeAuthenticator === undefined || service.removePasskeys === undefined || service.removeRecoveryCodes === undefined || at === null) {
        throw invalid('id', 'Removing a factor needs the sign-in service, which is not connected here.');
      }
      const passkeyId = target.data.method === 'passkey' ? (target.data.passkeyId ?? null) : null;
      const going = target.data.method === 'authenticator' ? mine.filter((f) => f.data.method === 'authenticator') : passkeyId !== null ? [target] : mine.filter((f) => f.data.method === 'passkey' && f.data.passkeyId === undefined);
      const left = mine.filter((f) => !going.includes(f));
      if (left.length === 0 && (await mfaRequired(context.tenant.accountId))) {
        throw invalid('id', 'Your Account requires two-factor, so your last method cannot go: add another one first.');
      }
      const password = input.password ?? '';
      const code = input.code?.trim() ?? '';
      if (password === '' && code === '') throw invalid('password', 'Enter your password, or a code from your authenticator app or a recovery code, to remove this.');
      await context.attempts.count(MFA_PROOF, me);
      if (code !== '') {
        const verdict = await service.checkSecondFactor(at.host, at.email, code);
        if (verdict === 'paused') throw new ToolError({ code: 'quota_exceeded', message: 'Too many wrong codes: try again in a few minutes.' });
        if (verdict !== 'passed') throw invalid('code', 'The code is wrong.');
      } else if (!(await service.checkPassword(at.host, at.email, password))) {
        throw invalid('password', 'The password is wrong.');
      }
      await context.attempts.passed(MFA_PROOF, me);
      for (const row of going) await save(context, row, row.data, { deleted: true });
      const remaining = shownFactors(left).length;
      context.activity.event({ type: 'auth.mfa.removed', schemaVersion: 1, data: { userId: me, factorId: target.id, method: target.data.method, remaining } });
      if (target.data.method === 'authenticator') await service.removeAuthenticator(at.host, at.email);
      else await service.removePasskeys(at.host, at.email, passkeyId !== null ? { passkeyId } : { keep: left.flatMap((f) => (f.data.passkeyId === undefined ? [] : [f.data.passkeyId])) });
      if (left.length === 0) await service.removeRecoveryCodes(at.host, at.email);
      return { id: target.id, method: target.data.method, remaining };
    },
  });

  async function signInHostOf(context: ToolContext, userId: string): Promise<{ host: string; email: string } | null> {
    const brand = await brandOf(context);
    const { rows } = await options.migrator.query<{ email: string; host: string | null }>(
      `SELECT u.email::text AS email,
              coalesce($3::text, (SELECT h.host FROM identity.hosts h WHERE h.account_id = u.account_id AND h.brand_id = $4::uuid AND h.kind = 'app' AND h.removed_at IS NULL ORDER BY h.created_at LIMIT 1)) AS host
         FROM users u WHERE u.account_id = $1 AND u.id = $2`,
      [context.tenant.accountId, userId, await requestHost(context), brand?.id ?? null],
    );
    const row = rows[0];
    return row === undefined || row.host === null ? null : { host: row.host, email: row.email };
  }

  async function accountSetting(context: ToolContext, what: string, data: Record<string, unknown>, none: Record<string, unknown>) {
    const db = dbOf(context);
    const existing = (await list<Record<string, unknown>>(db, SIGN_IN, `o.data->>'what' = $2 AND o.user_id IS NULL`, [what]))[0];
    if (!existing) {
      if (same(data, none)) {
        context.activity.keep();
        return null;
      }
      return create(context, { kind: SIGN_IN, subAccountId: null, data: { what, ...data } });
    }
    const saved = await save(context, existing, { ...existing.data, ...data });
    if (saved === existing) context.activity.keep();
    return saved;
  }

  const mfaRequire = platformTool({
    name: 'auth.mfa.require',
    title: 'Require two-factor',
    description: 'Requires every User of the Account to sign in with a second factor. Owners only.',
    input: z.object({ required: z.boolean() }),
    output: z.object({ required: z.boolean() }),
    scope: 'account',
    tables: ['platform_objects'],
    actionClass: 'reversible',
    sensitive: { kind: 'keys-permissions-payments' },
    permission: { module: 'settings', action: 'manage-settings' },
    examples: [{ required: true }, { required: false }],
    owner: true,
    handler: async (input, context) => {
      await requireOwner(context);
      await accountSetting(context, 'mfa-required', { required: input.required }, { required: false });
      return { required: input.required };
    },
  });

  const PROVIDER_NAMES = { google: 'Google', microsoft: 'Microsoft', apple: 'Apple' } as const;

  async function brandAppHost(accountId: string, brandId: string): Promise<string | null> {
    const row = await one<{ host: string }>(options.migrator as unknown as ClientBase, "SELECT host FROM identity.hosts WHERE account_id = $1 AND brand_id = $2 AND kind = 'app' AND removed_at IS NULL ORDER BY created_at, host LIMIT 1", [accountId, brandId]);
    return row?.host ?? null;
  }

  const SsoOut = z.object({ id: Id, brandId: Id, issuer: z.string(), enforced: z.boolean(), emailDomains: z.array(z.string()) });
  type SsoData = { what: string; brandId: string; issuer: string; enforced: boolean; emailDomains: string[] };
  const ssoOut = (o: PlatformObject<SsoData>) => ({ id: o.id, brandId: o.data.brandId, issuer: o.data.issuer, enforced: o.data.enforced, emailDomains: o.data.emailDomains });
  const ssoConnect = platformTool({
    name: 'auth.sso.connect',
    title: 'Connect a company identity provider',
    description: "Connects a Brand's company identity provider (OpenID Connect) for single sign-on, for the email domains named (at least one): only people with an email in them sign in through it. Owners only.",
    input: z.object({ brandId: Id, issuer: z.url(), clientId: z.string(), clientSecret: z.string(), emailDomains: z.array(z.string()).default([]) }),
    output: SsoOut,
    tables: ['platform_objects'],
    actionClass: 'reversible',
    scope: 'account',
    sensitive: { kind: 'keys-permissions-payments' },
    permission: { module: 'settings', action: 'manage-settings' },
    examples: [{ brandId: EXAMPLE_ID, issuer: 'https://login.example.com', clientId: 'mados', clientSecret: 'secret-value', emailDomains: ['example.com'] }],
    owner: true,
    handler: async (input, context) => {
      await requireOwner(context);
      if (!(await one(dbOf(context), 'SELECT 1 FROM brands WHERE account_id = tenancy.account_id() AND id = $1', [input.brandId]))) throw notFound();
      if (!isHttps(input.issuer)) throw invalid('issuer', 'The provider must be reached over https.');
      const emailDomains = [...new Set(input.emailDomains.map(normalEmailDomain).filter((d) => d !== ''))];
      if (emailDomains.length === 0) throw invalid('emailDomains', 'Name the email domains whose people may sign in through this connection (at least one, such as your own work email\'s domain).');
      const host = await brandAppHost(context.tenant.accountId, input.brandId);
      if (options.passwords === undefined || host === null) throw invalid('brandId', 'Single sign-on needs the sign-in service on one of the Brand\'s app hosts, which is not set up here.');
      let idp: { id: string };
      try {
        idp = await options.passwords.addIdentityProvider(host, { issuer: input.issuer, clientId: input.clientId, clientSecret: input.clientSecret });
      } catch (error) {
        if (error instanceof SignInRefusal) throw invalid('issuer', `The identity provider could not be added: ${error.message}`);
        throw error;
      }
      const made = await create(context, { kind: SIGN_IN, subAccountId: null, data: { what: 'sso', brandId: input.brandId, issuer: input.issuer, clientId: input.clientId, idpId: idp.id, enforced: false, emailDomains } });
      return { id: made.id, brandId: input.brandId, issuer: input.issuer, enforced: false, emailDomains };
    },
  });

  const ssoEnforce = platformTool({
    name: 'auth.sso.enforce',
    title: 'Require single sign-on',
    description: "Requires Users of the connection's email domains to sign in through the company identity provider. Owners only.",
    input: z.object({ id: Id, enforced: z.boolean() }),
    output: SsoOut,
    tables: ['platform_objects'],
    actionClass: 'reversible',
    scope: 'account',
    sensitive: { kind: 'keys-permissions-payments' },
    permission: { module: 'settings', action: 'manage-settings' },
    examples: [{ id: EXAMPLE_ID, enforced: true }],
    owner: true,
    handler: async (input, context) => {
      await requireOwner(context);
      const found = await findHere<SsoData>(context, SIGN_IN, input.id, { lock: true });
      if (!found || found.data.what !== 'sso') throw notFound();
      const saved = await save(context, found, { ...found.data, enforced: input.enforced });
      if (saved === found) context.activity.keep();
      return ssoOut(saved);
    },
  });

  const ssoList = platformTool({
    name: 'auth.sso.list',
    title: 'List company identity providers',
    description: "The company identity providers connected for single sign-on, oldest first, optionally one Brand's: each one's issuer, the email domains it signs in and whether it is required. Client secrets are never shown again.",
    input: z.object({ brandId: Id.optional() }),
    output: z.object({ connections: z.array(SsoOut) }),
    tables: [],
    actionClass: 'read',
    scope: 'account',
    permission: { module: 'settings', action: 'manage-settings' },
    examples: [{}],
    handler: async (input, context) => {
      const found = (await list<SsoData>(dbOf(context), SIGN_IN, "o.data->>'what' = 'sso' AND o.user_id IS NULL")).filter((o) => input.brandId === undefined || o.data.brandId === input.brandId);
      return { connections: found.map(ssoOut) };
    },
  });

  const socialLink = platformTool({
    name: 'auth.social.link',
    title: 'Link a social sign-in',
    description: 'Links your Google, Microsoft or Apple sign-in to your User, where the Brand offers it.',
    input: z.object({ provider: z.enum(['google', 'microsoft', 'apple']), code: z.string() }),
    output: z.object({ provider: z.string(), linked: z.boolean() }),
    changesSignIn: 'the outside sign-ins you sign in with',
    tables: ['platform_objects'],
    actionClass: 'reversible',
    principals: PEOPLE,
    permission: { module: 'contacts', action: 'view' },
    examples: [{ provider: 'google', code: 'code-from-google' }],
    handler: async (input, context) => {
      const me = requireUser(context.tenant);
      if (input.code.trim() === '') throw invalid('code', 'The sign-in code is missing.');
      const at = await signInHostOf(context, me);
      if (options.passwords === undefined || at === null) throw invalid('provider', 'Social sign-in needs the sign-in service, which is not connected here.');
      if (!(await options.passwords.linkExternal(at.host, at.email, input.provider, input.code))) throw invalid('code', `${PROVIDER_NAMES[input.provider]} did not accept the sign-in code; sign in with it again.`);
      await create(context, { kind: SIGN_IN, subAccountId: null, userId: me, data: { what: 'social', provider: input.provider } });
      return { provider: input.provider, linked: true };
    },
  });

  const SIGN_IN_PAUSED = 'auth.sign-in.paused';
  interface Attempt {
    host: string;
    email: string;
    n: number;
    address: string | null;
  }
  async function countSignIn(context: ToolContext, host: string, email: string): Promise<Attempt> {
    const address = context.clientAddress ?? null;
    if (address !== null) await context.attempts.count(SIGN_IN_ADDRESS, address);
    const counted = await context.attempts.count(SIGN_IN_EMAIL, emailAttemptKey(host, email));
    return { host, email, n: 'n' in counted ? counted.n : 0, address };
  }
  async function signInPassed(context: ToolContext, attempt: Attempt): Promise<void> {
    await context.attempts.passed(SIGN_IN_EMAIL, emailAttemptKey(attempt.host, attempt.email));
    if (attempt.address !== null) await context.attempts.passed(SIGN_IN_ADDRESS, attempt.address);
  }
  async function signInFailed(context: ToolContext, attempt: Attempt, brandId: string): Promise<void> {
    if (attempt.n !== SIGN_IN_EMAIL.rule.pauseAfter) return;
    const { tenant } = context;
    await context.attempts.tellOnce(SIGN_IN_EMAIL, emailAttemptKey(attempt.host, attempt.email), async (db) => {
      await appendAction(db, tenant, {
        action: 'auth.sessions.create',
        actionClass: 'irreversible',
        lines: [],
        events: [{ type: SIGN_IN_PAUSED, schemaVersion: 1, subAccountId: tenant.subAccountId, data: { emailHash: hash(attempt.email), host: attempt.host, brandId, minutes: SIGN_IN_EMAIL.rule.pauseMs / 60_000 } }],
      });
    });
  }

  type AuthRequestFor =
    | { kind: 'first-party'; clientId: string; redirectHost: string | null }
    | { kind: 'mcp'; clientId: string; redirectHost: string | null; shown?: { clientId: string; name: string; redirectHost: string | null; domain: string | null }; frontRequest?: string };
  async function authRequestFor(host: string, accountId: string, authRequest: string): Promise<AuthRequestFor | null> {
    const waiting = options.passwords?.authRequest ? await options.passwords.authRequest(host, authRequest) : null;
    if (waiting === null) return null;
    const redirectHost = waiting.redirectUri !== undefined && URL.canParse(waiting.redirectUri) ? new URL(waiting.redirectUri).host : null;
    const here = await one<{ surface: string }>(options.migrator as unknown as ClientBase, 'SELECT surface FROM identity.host_client($1, $2)', [host, waiting.clientId]);
    if (here?.surface === 'web' || here?.surface === 'cli' || here?.surface === 'app') return { kind: 'first-party', clientId: waiting.clientId, redirectHost };
    if (here !== undefined) return null;
    const elsewhere = await one(options.migrator as unknown as ClientBase, 'SELECT 1 FROM identity.clients WHERE account_id = $1 AND client_id = $2 LIMIT 1', [accountId, waiting.clientId]);
    if (elsewhere !== undefined) return null;
    const brokered = await one<{ client_id: string; name: string; redirect_uris: string[]; registered: boolean; front_client_id: string | null }>(
      options.migrator as unknown as ClientBase,
      'SELECT client_id, name, redirect_uris, registered, front_client_id FROM identity.mcp_clients WHERE account_id = $1 AND host = $2 AND service_client_id = $3',
      [accountId, host, waiting.clientId],
    );
    const asked =
      brokered === undefined
        ? undefined
        : await one<{ redirect_uri: string; client_state: string | null }>(
            options.migrator as unknown as ClientBase,
            'SELECT redirect_uri, client_state FROM identity.mcp_sign_ins WHERE auth_request = $1 AND host = $2 AND client_id = $3',
            [authRequest, host, brokered.client_id],
          );
    if (brokered?.front_client_id != null) {
      const front = await one<{ id: string; client_id: string; redirect_uri: string }>(
        options.migrator as unknown as ClientBase,
        `SELECT id, client_id, redirect_uri FROM identity.front_requests
          WHERE id = $1 AND host = $2 AND account_id = $3 AND client_id = $4 AND grant_id IS NULL AND code_sha256 IS NULL AND created_at > now() - interval '30 minutes'`,
        [asked?.client_state ?? '', host, accountId, brokered.front_client_id],
      );
      if (front === undefined) return null;
      return {
        kind: 'mcp',
        clientId: waiting.clientId,
        redirectHost,
        shown: {
          clientId: front.client_id,
          name: brokered.name,
          redirectHost: URL.canParse(front.redirect_uri) ? new URL(front.redirect_uri).host || null : null,
          domain: URL.canParse(front.client_id) && front.client_id.startsWith('https://') ? new URL(front.client_id).host : null,
        },
        frontRequest: front.id,
      };
    }
    const first = asked?.redirect_uri ?? brokered?.redirect_uris[0];
    return {
      kind: 'mcp',
      clientId: waiting.clientId,
      redirectHost,
      ...(brokered === undefined
        ? {}
        : {
            shown: {
              clientId: brokered.client_id,
              name: brokered.name,
              redirectHost: first !== undefined && URL.canParse(first) ? new URL(first).host : null,
              domain: !brokered.registered && URL.canParse(brokered.client_id) ? new URL(brokered.client_id).host : null,
            },
          }),
    };
  }

  const requestsGet = platformTool({
    name: 'auth.requests.get',
    title: 'Read what a sign-in is for',
    description:
      "What the sign-in page's auth request (the sign-in service's, on this host) is for: this host's own app, CLI or an App (first party), or an assistant connecting over MCP, with the address it returns to. An MCP client registered itself, so it is not verified by us.",
    input: z.object({ authRequest: z.string().min(1).max(200) }),
    output: z.object({
      kind: z.enum(['first-party', 'mcp']),
      clientId: z.string(),
      clientName: z.string().nullable(),
      clientDomain: z.string().nullable(),
      redirectHost: z.string().nullable(),
      verified: z.boolean(),
    }),
    tables: [],
    actionClass: 'read',
    principals: ['visitor', 'user'],
    permission: { module: 'contacts', action: 'view' },
    visitor: { host: true, token: () => null },
    examples: [{ authRequest: 'V2_0123456789' }],
    handler: async (input, context) => {
      const host = await requestHost(context);
      const found = host === null ? null : await authRequestFor(host, context.tenant.accountId, input.authRequest);
      if (found === null) throw notFound();
      const shown = found.kind === 'mcp' ? found.shown : undefined;
      return {
        kind: found.kind,
        clientId: shown?.clientId ?? found.clientId,
        clientName: shown?.name ?? null,
        clientDomain: shown?.domain ?? null,
        redirectHost: shown?.redirectHost ?? found.redirectHost,
        verified: found.kind === 'first-party',
      };
    },
  });

  async function connectTicket(at: { accountId: string; brandId: string }, host: string, userId: string, authRequest: string): Promise<string> {
    const ticket = secret('pct');
    await options.migrator.query(
      "INSERT INTO identity.connect_tickets (account_id, ticket_sha256, user_id, brand_id, host, auth_request, expires_at) VALUES ($1, $2, $3, $4, $5, $6, now() + interval '10 minutes')",
      [at.accountId, hash(ticket), userId, at.brandId, host, authRequest],
    );
    return ticket;
  }

  const sessionsCreate = platformTool({
    name: 'auth.sessions.create',
    title: 'Sign in to a Brand',
    description:
      "Signs in on a Brand's host with a password, a code or a passkey, or through an outside sign-in (external: the company identity provider's connection id, or google, microsoft or apple, with the code it gave). A wrong password, a User not allowed on this Brand and a removed User all get the same reply. An outside sign-in makes no User: a person must be invited first. Given the sign-in page's authRequest (the sign-in service's, for this host's own app or CLI), a finished sign-in answers callbackUrl, where the browser goes next.",
    input: z.object({
      email: z.string().optional(),
      password: proofSecret(z.string()).optional(),
      code: proofSecret(z.string()).optional(),
      passkey: notAGuess(z.unknown()).optional(),
      external: z.object({ provider: z.string().min(1).max(100), code: notAGuess(z.string().min(1).max(4000)) }).optional(),
      authRequest: z.string().min(1).max(200).optional(),
      handover: proofSecret(z.string().min(1).max(200)).optional(),
      setUp: z.literal('authenticator').optional(),
    }),
    output: z.object({
      userId: Id,
      subAccountIds: z.array(Id),
      needs: z.enum(['nothing', 'second-factor', 'set-up-second-factor', 'identity-provider', 'consent']),
      callbackUrl: z.string().optional(),
      connectTicket: z.string().optional(),
      secret: z.string().optional(),
      recoveryCodes: z.array(z.string()).optional(),
      subAccounts: z.array(z.object({ id: Id, name: z.string() })).optional(),
      accountScope: z.boolean().optional(),
      accountKind: z.enum(['agency', 'single-business']).optional(),
    }),
    shownOnce: ['callbackUrl', 'connectTicket', 'secret', 'recoveryCodes'],
    tables: ['platform_objects'],
    actionClass: 'irreversible',
    principals: ['visitor', 'user'],
    permission: { module: 'contacts', action: 'view' },
    visitor: { host: true, token: () => null },
    attemptLimits: [SIGN_IN_EMAIL, SIGN_IN_ADDRESS],
    examples: [{ email: 'sam@example.com', password: 'correct horse battery staple' }],
    handler: async (input, context) => {
      const wrong = new ToolError({ code: 'unauthenticated', message: 'The email or password is wrong.' });
      const host = await requestHost(context);
      const brandId = context.tenant.brandId ?? null;
      const service = options.passwords;
      if (host === null || brandId === null || service === undefined) throw wrong;
      const at = { accountId: context.tenant.accountId, brandId };
      const refuse = async (error: ToolError): Promise<never> => {
        await service.refuse?.(host);
        throw error;
      };
      const requestFor = input.authRequest === undefined ? null : await authRequestFor(host, at.accountId, input.authRequest);
      if (input.authRequest !== undefined && requestFor === null) return refuse(wrong);
      if (await staffRealm(options.migrator, at.accountId)) {
        if (requestFor?.kind === 'mcp') throw new ToolError({ code: 'unauthenticated', message: 'Our Operators connect no assistants.' });
        if (input.external !== undefined || input.passkey === undefined || input.password !== undefined) {
          throw new ToolError({ code: 'unauthenticated', message: 'Sign in here with your passkey.' });
        }
      }
      let user: Awaited<ReturnType<typeof signInUser>>;
      let needs: Awaited<ReturnType<typeof signInNeeds>> | 'consent';
      let setUp: { secret: string; recoveryCodes: string[] } | null = null;
      let handedOver = false;
      if (input.handover !== undefined) {
        const gone = new ToolError({ code: 'unauthenticated', message: 'This sign-in link was used or has expired. Sign in with your password.' });
        if (requestFor === null) throw gone;
        const taken = await one<{ user_id: string }>(
          options.migrator as unknown as ClientBase,
          `UPDATE identity.handover_tickets c SET used_at = now()
            WHERE c.account_id = $1 AND c.ticket_sha256 = $2 AND c.host = $3 AND c.brand_id = $4 AND c.used_at IS NULL AND c.expires_at > now()
              AND EXISTS (SELECT 1 FROM identity.hosts h WHERE h.account_id = c.account_id AND h.brand_id = c.brand_id AND h.host = c.host AND h.removed_at IS NULL)
              -- Never once the Owner's sessions were ended after it was given (a password reset).
              AND NOT EXISTS (SELECT 1 FROM public.users u WHERE u.account_id = c.account_id AND u.id = c.user_id AND u.sessions_ended_at >= c.created_at)
            RETURNING c.user_id`,
          [at.accountId, hash(input.handover), host, brandId],
        );
        const found = taken ? await signInUser(options.migrator, at, { userId: taken.user_id }) : null;
        if (found === null || (await emailUnconfirmed(options.migrator, at.accountId, found.id))) throw gone;
        user = found;
        needs = await signInNeeds(options.migrator, at, user);
        if (needs !== 'nothing') throw new ToolError({ code: 'unauthenticated', message: 'Sign in with your password to finish: this account asks for more than this sign-in link can give.' });
        handedOver = true;
      } else if (input.external !== undefined) {
        const social = (['google', 'microsoft', 'apple'] as const).find((p) => p === input.external?.provider);
        let provider: string | null = social ?? null;
        let company = false;
        let domains: string[] = [];
        if (social === undefined) {
          const sso = await one<{ idp: string | null; domains: unknown }>(
            options.migrator as unknown as ClientBase,
            "SELECT data->>'idpId' AS idp, data->'emailDomains' AS domains FROM platform_objects WHERE account_id = $1 AND kind = 'sign-in' AND deleted_at IS NULL AND data->>'what' = 'sso' AND data->>'brandId' = $2::text AND id::text = $3",
            [at.accountId, brandId, input.external.provider],
          );
          provider = sso?.idp ?? null;
          const listed = sso?.domains;
          domains = Array.isArray(listed) ? listed.filter((d): d is string => typeof d === 'string') : [];
          company = true;
        }
        const signedIn = provider === null ? null : await service.signInExternally(host, provider, input.external.code);
        if (signedIn === null || (company && !inEmailDomains(signedIn.email, domains))) throw new ToolError({ code: 'unauthenticated', message: 'The sign-in did not go through; try again.' });
        user = await signInUser(options.migrator, at, { email: signedIn.email });
        if (user === null) throw new ToolError({ code: 'unauthenticated', message: 'You have no User here yet. Ask whoever runs this account to invite you, then sign in again.' });
        needs = await signInNeeds(options.migrator, at, user);
        if (company) needs = 'nothing';
      } else if (input.passkey !== undefined && input.password === undefined) {
        if (input.email === undefined) throw wrong;
        const noPasskey = new ToolError({ code: 'unauthenticated', message: 'The passkey did not work here.' });
        const email = input.email.trim().toLowerCase();
        const attempt = await countSignIn(context, host, email);
        const found = await signInUser(options.migrator, at, { email });
        if (found === null || !(await service.checkPasskey(host, email, input.passkey))) {
          await signInFailed(context, attempt, brandId);
          if (found === null) return refuse(noPasskey);
          throw noPasskey;
        }
        await signInPassed(context, attempt);
        user = found;
        needs = await signInNeeds(options.migrator, at, user);
        if (needs === 'second-factor' || needs === 'set-up-second-factor') needs = 'nothing';
      } else {
        if (input.email === undefined || input.password === undefined) throw wrong;
        const email = input.email.trim().toLowerCase();
        const attempt = await countSignIn(context, host, email);
        const found = await signInUser(options.migrator, at, { email });
        if (found === null) {
          await signInFailed(context, attempt, brandId);
          return refuse(wrong);
        }
        if (!(await service.checkPassword(host, email, input.password))) {
          await signInFailed(context, attempt, brandId);
          throw wrong;
        }
        await signInPassed(context, attempt);
        user = found;
        needs = await signInNeeds(options.migrator, at, user);
        if ((needs === 'second-factor' || needs === 'set-up-second-factor') && input.code !== undefined) {
          const verdict = await service.checkSecondFactor(host, email, input.code);
          if (verdict === 'paused') throw new ToolError({ code: 'quota_exceeded', message: 'Too many wrong codes: sign-in attempts are paused for a while. Try again later.' });
          if (verdict !== 'passed') throw new ToolError({ code: 'unauthenticated', message: 'The code is wrong.' });
          if (needs === 'set-up-second-factor') {
            if (context.enterSignedInUser === undefined) throw new ToolError({ code: 'internal', message: 'Signing in for the rest of the call is not available here.' });
            await context.enterSignedInUser(hash(await connectTicket(at, host, user.id, input.authRequest ?? 'direct-sign-in')));
            await create(context, { kind: SIGN_IN, subAccountId: null, userId: user.id, data: { what: 'factor', method: 'authenticator' } });
          }
          needs = 'nothing';
        } else if (needs === 'set-up-second-factor' && input.setUp === 'authenticator') {
          setUp = { secret: (await service.addAuthenticator(host, email)).secret, recoveryCodes: (await service.addRecoveryCodes(host, email)).codes };
        }
      }
      let callbackUrl: string | undefined;
      let ticket: string | undefined;
      let reached: { id: string; name: string }[] | undefined;
      let wholeAccount: boolean | undefined;
      let accountKind: 'agency' | 'single-business' | undefined;
      if (input.authRequest !== undefined && needs === 'nothing' && requestFor?.kind === 'mcp') {
        ticket = await connectTicket(at, host, user.id, input.authRequest);
        needs = 'consent';
        const { rows } = await options.migrator.query<{ id: string; name: string }>(
          'SELECT id, name FROM sub_accounts WHERE account_id = $1 AND id = ANY($2::uuid[]) AND deleted_at IS NULL ORDER BY lower(name), id',
          [at.accountId, user.subAccountIds],
        );
        reached = rows;
        wholeAccount = await offersWholeAccount(options.migrator, at.accountId, user.id);
        accountKind = (await one<{ kind: 'agency' | 'single-business' }>(options.migrator as unknown as ClientBase, 'SELECT kind FROM accounts WHERE id = $1', [at.accountId]))?.kind ?? 'agency';
      } else if (input.authRequest !== undefined && needs === 'nothing') {
        const finished = handedOver
          ? ((await service.finishSignInVouched?.(host, input.authRequest, user.email)) ?? null)
          : service.finishSignIn
            ? await service.finishSignIn(host, input.authRequest, user.email)
            : null;
        if (finished === null) throw new ToolError({ code: 'unauthenticated', message: 'This sign-in page has expired; open it again from the app.' });
        callbackUrl = finished.callbackUrl;
        await signedIn(at.accountId, user.id, context.now());
      }
      context.activity.event({ type: 'auth.signed-in', schemaVersion: 1, data: { userId: user.id, brandId, host, needs } });
      return {
        userId: user.id,
        subAccountIds: user.subAccountIds,
        needs,
        ...(callbackUrl === undefined ? {} : { callbackUrl }),
        ...(ticket === undefined ? {} : { connectTicket: ticket }),
        ...(setUp === null ? {} : setUp),
        ...(reached === undefined ? {} : { subAccounts: reached }),
        ...(wholeAccount === undefined ? {} : { accountScope: wholeAccount }),
        ...(accountKind === undefined ? {} : { accountKind }),
      };
    },
  });

  const connectApprove = platformTool({
    name: 'auth.connect.approve',
    title: 'Connect an assistant',
    description:
      "Approves an assistant connecting over MCP, from the consent step of the sign-in page: with the sign-in's connect ticket (once, within ten minutes), it gives the assistant's client a Grant as the User who signed in (grants.create: which Sub-accounts, or accountScope for the whole Account, Sub-accounts made later included; read and draft or full access; a spending cap; never wider than their own rights), then finishes the sign-in service's request, answering where the browser goes next. No Grant, no token.",
    input: z.object({
      ticket: z.string().min(1).max(200),
      subAccountIds: z.array(Id).optional(),
      accountScope: z.boolean().optional(),
      access: z.enum(['read-draft', 'full']).optional(),
      spendingCap: z.object({ amountMicros: z.number().int().min(0), currency: z.string().length(3) }).optional(),
    }),
    output: z.object({ grantId: Id, callbackUrl: z.string() }),
    shownOnce: ['callbackUrl'],
    tables: ['platform_objects'],
    actionClass: 'irreversible',
    principals: ['visitor'],
    permission: { module: 'contacts', action: 'view' },
    visitor: { host: true, token: () => null },
    calls: ['grants.create'],
    examples: [{ ticket: 'pct_ticket-from-the-sign-in', access: 'read-draft' }],
    handler: async (input, context) => {
      const host = await requestHost(context);
      const service = options.passwords;
      if (host === null || context.enterSignedInUser === undefined || service?.finishSignInVouched === undefined) throw notFound();
      const { userId, authRequest } = await context.enterSignedInUser(hash(input.ticket));
      const waiting = await authRequestFor(host, context.tenant.accountId, authRequest);
      const gone = new ToolError({ code: 'not_found', message: 'This sign-in has ended. Connect the assistant again from where you started.' });
      if (waiting?.kind !== 'mcp') throw gone;
      const only = input.accountScope !== true && input.subAccountIds?.length === 1 ? input.subAccountIds[0] : undefined;
      if (only === undefined && (input.accountScope === true || (input.subAccountIds?.length ?? 0) > 1)) {
        const may = context.checkFor === undefined ? null : await context.checkFor({ tool: 'grants.create' });
        if (may?.outcome !== 'allow') {
          throw new ToolError({
            code: 'forbidden',
            message:
              input.accountScope === true
                ? 'Your Role does not cover the whole Account, so you cannot give an assistant all of it. Choose the Sub-accounts it may use instead.'
                : 'Your Roles are each in one Sub-account, so an assistant can be given one Sub-account at a time. Choose one.',
          });
        }
      }
      const made = await context.tools.call(
        'grants.create',
        {
          clientId: waiting.clientId,
          ...(input.subAccountIds === undefined ? {} : { subAccountIds: input.subAccountIds }),
          ...(input.accountScope === undefined ? {} : { accountScope: input.accountScope }),
          ...(input.access === undefined ? {} : { access: input.access }),
          ...(input.spendingCap === undefined ? {} : { spendingCap: input.spendingCap }),
        },
        only === undefined ? {} : { subAccountId: only },
      );
      if (!made.ok) throw new ToolError(made.error);
      if (waiting.frontRequest !== undefined) {
        const { rowCount } = await options.migrator.query('UPDATE identity.front_requests SET user_id = $2, grant_id = $3 WHERE id = $1 AND grant_id IS NULL', [
          waiting.frontRequest,
          userId,
          (made.data as { id: string }).id,
        ]);
        if (!rowCount) throw gone;
      }
      const user = await one<{ email: string }>(options.migrator as unknown as ClientBase, 'SELECT email::text AS email FROM users WHERE account_id = $1 AND id = $2', [context.tenant.accountId, userId]);
      const finished = user === undefined ? null : await service.finishSignInVouched(host, authRequest, user.email);
      if (finished === null) throw gone;
      await signedIn(context.tenant.accountId, userId, context.now());
      return { grantId: (made.data as { id: string }).id, callbackUrl: finished.callbackUrl };
    },
  });

  const signInGet = platformTool({
    name: 'auth.sign-in.get',
    title: 'Read how to sign in on this host',
    description:
      "How the app and the CLI sign in on this Brand host, and Members on a Client Portal host: the sign-in service's issuer, its authorization and token endpoints, this host's own public client ids (the web app's and the CLI's on an app host, the portal's on a portal host) and the path the sign-in service sends the browser back to on this host. They start the authorization code flow with PKCE there; the sign-in page finishes it through auth.sessions.create (memberships.auth.sign-in for a Member).",
    input: z.object({}),
    output: z.object({
      issuer: z.string(),
      authorizationEndpoint: z.string(),
      tokenEndpoint: z.string(),
      clients: z.object({ web: z.string().nullable(), cli: z.string().nullable(), portal: z.string().nullable() }),
      redirectPath: z.string(),
      outside: z.object({ social: z.array(z.enum(['google', 'microsoft', 'apple'])), companies: z.array(z.object({ id: Id, issuerHost: z.string() })) }),
      passkeyOnly: z.boolean(),
      publicSignup: z.boolean(),
      signBack: z.object({ host: z.string(), providers: z.array(z.enum(['google', 'apple'])) }).nullable(),
      connectHost: z.string().nullable(),
    }),
    tables: [],
    actionClass: 'read',
    principals: ['visitor', 'user'],
    permission: { module: 'contacts', action: 'view' },
    visitor: { host: true, portalHost: true, token: () => null },
    examples: [{}],
    handler: async (_input, context) => {
      const host = await requestHost(context);
      if (host === null) throw notFound();
      const { rows } = await options.migrator.query<{ surface: string; client_id: string; kind: string }>(
        `SELECT c.surface, c.client_id, h.kind FROM identity.clients c JOIN identity.hosts h ON h.account_id = c.account_id AND h.brand_id = c.brand_id AND h.host = c.host
          WHERE c.host = $1 AND c.account_id = $2 AND c.surface IN ('web', 'cli', 'portal') AND h.removed_at IS NULL`,
        [host, context.tenant.accountId],
      );
      const client = (surface: string) => rows.find((r) => r.surface === surface)?.client_id ?? null;
      const endpoints = signInEndpoints(host);
      const portal = rows.some((r) => r.kind === 'portal');
      const staff = !portal && (await staffRealm(options.migrator, context.tenant.accountId));
      const signBack = portal || options.installHost == null ? [] : await signBackProviders().catch(() => []);
      return {
        issuer: endpoints.issuer,
        authorizationEndpoint: endpoints.authorization,
        tokenEndpoint: endpoints.token,
        clients: { web: client('web'), cli: client('cli'), portal: client('portal') },
        redirectPath: CALLBACK_PATH,
        outside:
          staff || portal
            ? { social: [], companies: [] }
            : { social: options.passwords?.socialProviders ? await options.passwords.socialProviders(host) : [], companies: await companyConnections(context.tenant.accountId, context.tenant.brandId ?? null) },
        passkeyOnly: staff,
        publicSignup: staff && client('web') !== null && options.signupHosts.includes(host),
        signBack: signBack.length === 0 || options.installHost == null ? null : { host: options.installHost, providers: signBack },
        connectHost: options.mcpHost ?? null,
      };
    },
  });

  async function companyConnections(accountId: string, brandId: string | null): Promise<{ id: string; issuerHost: string }[]> {
    if (brandId === null) return [];
    const { rows } = await options.migrator.query<{ id: string; issuer: string | null }>(
      "SELECT id::text AS id, data->>'issuer' AS issuer FROM platform_objects WHERE account_id = $1 AND kind = 'sign-in' AND deleted_at IS NULL AND data->>'what' = 'sso' AND data->>'brandId' = $2::text ORDER BY created_at, id",
      [accountId, brandId],
    );
    return rows.map((r) => ({ id: r.id, issuerHost: r.issuer !== null && URL.canParse(r.issuer) ? new URL(r.issuer).host : '' }));
  }

  async function outsideProvider(accountId: string, brandId: string, provider: string): Promise<string | null> {
    const social = (['google', 'microsoft', 'apple'] as const).find((p) => p === provider);
    if (social !== undefined) return social;
    if (!/^[0-9a-f-]{36}$/i.test(provider)) return null;
    const sso = await one<{ idp: string | null }>(
      options.migrator as unknown as ClientBase,
      "SELECT data->>'idpId' AS idp FROM platform_objects WHERE account_id = $1 AND kind = 'sign-in' AND deleted_at IS NULL AND data->>'what' = 'sso' AND data->>'brandId' = $2::text AND id::text = $3",
      [accountId, brandId, provider],
    );
    return sso?.idp ?? null;
  }

  const externalStart = platformTool({
    name: 'auth.external.start',
    title: 'Start an outside sign-in',
    description:
      "Starts signing in with an outside provider on this Brand host (google, microsoft or apple, or a company connection's id from auth.sign-in.get): where to send the browser. The provider sends it back to this host's /sign-in/external page with the sign-in service's answer, which auth.sessions.create takes as its external code.",
    input: z.object({ provider: z.string().min(1).max(100), authRequest: z.string().min(1).max(200) }),
    output: z.object({ url: z.string() }),
    tables: [],
    actionClass: 'read',
    principals: ['visitor', 'user'],
    permission: { module: 'contacts', action: 'view' },
    visitor: { host: true, token: () => null },
    examples: [{ provider: 'google', authRequest: 'V2_0123456789' }],
    handler: async (input, context) => {
      const host = await requestHost(context);
      const brandId = context.tenant.brandId ?? null;
      const service = options.passwords;
      const unavailable = invalid('provider', 'This way of signing in is not offered here.');
      if (host === null || brandId === null || service?.startExternal === undefined) throw unavailable;
      if ((await authRequestFor(host, context.tenant.accountId, input.authRequest)) === null) throw notFound();
      const provider = await outsideProvider(context.tenant.accountId, brandId, input.provider);
      if (provider === null) throw unavailable;
      const back = (failed: boolean) => {
        const url = new URL(`https://${host}/sign-in/external`);
        url.searchParams.set('authRequest', input.authRequest);
        url.searchParams.set('provider', input.provider);
        if (failed) url.searchParams.set('failed', '1');
        return url.toString();
      };
      const started = await service.startExternal(host, provider, { success: back(false), failure: back(true) });
      if (started === null) throw unavailable;
      return { url: started.url };
    },
  });

  const passkeyChallenge = platformTool({
    name: 'auth.passkey.challenge',
    title: 'Start a passkey sign-in',
    description:
      "A WebAuthn challenge for signing in with a passkey on this Brand host: the browser's authenticator signs it, and auth.sessions.create takes { session, credential } as its passkey. The answer looks the same whether or not anyone with that email has a passkey here.",
    input: z.object({ email: z.string().min(1).max(320) }),
    output: z.object({ session: z.string(), options: z.unknown() }),
    tables: ['tool_attempts'],
    actionClass: 'irreversible',
    principals: ['visitor', 'user'],
    permission: { module: 'contacts', action: 'view' },
    visitor: { host: true, token: () => null },
    attemptLimits: [PASSKEY_CHALLENGE_ADDRESS],
    examples: [{ email: 'sam@example.com' }],
    handler: async (input, context) => {
      context.activity.keep();
      const host = await requestHost(context);
      const brandId = context.tenant.brandId ?? null;
      const service = options.passwords;
      if (host === null || brandId === null || service?.startPasskeyCheck === undefined) throw invalid('email', 'Passkeys are not offered here.');
      const address = context.clientAddress ?? null;
      if (address !== null) await context.attempts.count(PASSKEY_CHALLENGE_ADDRESS, address);
      const email = input.email.trim().toLowerCase();
      const found = await signInUser(options.migrator, { accountId: context.tenant.accountId, brandId }, { email });
      const started = found === null ? null : await service.startPasskeyCheck(host, email);
      if (started !== null) return started;
      return {
        session: `${randomBytes(90).toString('base64url')}.${randomBytes(32).toString('base64url')}`,
        options: { publicKey: { challenge: randomBytes(32).toString('base64url'), rpId: host.replace(/:\d+$/, ''), allowCredentials: [], userVerification: 'preferred', timeout: 60000 } },
      };
    },
  });

  const passwordReset = platformTool({
    name: 'auth.password-reset.request',
    title: 'Ask for a password reset email',
    description: 'Asks for a password reset email. The answer is the same for a known and an unknown address.',
    input: z.object({ email: z.string() }),
    output: z.object({ requested: z.literal(true) }),
    tables: ['platform_objects'],
    actionClass: 'irreversible',
    principals: ['visitor', 'user'],
    permission: { module: 'contacts', action: 'view' },
    visitor: { host: true, token: () => null },
    attemptLimits: [RESET_EMAIL, RESET_ADDRESS],
    examples: [{ email: 'sam@example.com' }],
    handler: async (input, context) => {
      const host = await requestHost(context);
      const email = input.email.trim().toLowerCase();
      const address = context.clientAddress ?? null;
      const held = async (limit: typeof RESET_EMAIL, key: string) => 'held' in (await context.attempts.count(limit, key));
      if ((await staffRealm(options.migrator, context.tenant.accountId)) || (address !== null && (await held(RESET_ADDRESS, address))) || (await held(RESET_EMAIL, emailAttemptKey(host ?? '', email)))) {
        context.activity.keep();
        return { requested: true as const };
      }
      context.activity.event({
        type: 'auth.password-reset.requested',
        schemaVersion: 1,
        data: { emailHash: hash(email), host, brandId: context.tenant.brandId ?? null },
      });
      return { requested: true as const };
    },
  });

  const passwordResetOpen = platformTool({
    name: 'auth.password-reset.open',
    title: 'Open a password reset link',
    description: "Opens the link a password reset email gave: it works for an hour, and only on the Brand's host it was asked for on. Setting the new password is the sign-in service's.",
    input: z.object({ token: z.string().min(1).max(2000) }),
    output: z.object({ expiresAt: Instant }),
    tables: [],
    actionClass: 'read',
    principals: ['visitor', 'user'],
    permission: { module: 'contacts', action: 'view' },
    visitor: { host: true, token: () => null },
    examples: [{ token: 'token-from-the-email' }],
    handler: async (input, context) => {
      const link = await resetLink(context, input.token);
      if (link === null) throw notFound();
      return { expiresAt: new Date(link.expiresAt).toISOString() };
    },
  });

  async function resetLink(context: ToolContext, token: string): Promise<{ host: string; brandId: string; user: NonNullable<Awaited<ReturnType<typeof signInUser>>>; expiresAt: number } | null> {
    const read = options.linkKey === undefined ? null : readClaims(options.linkKey, token);
    const claims = (read?.claims ?? {}) as { k?: unknown; u?: unknown; v?: unknown; h?: unknown; b?: unknown; x?: unknown };
    const host = await requestHost(context);
    const brandId = context.tenant.brandId ?? null;
    if (claims.k !== PASSWORD_RESET || host === null || brandId === null || claims.h !== host || claims.b !== brandId || typeof claims.x !== 'number' || claims.x < options.now()) return null;
    if (typeof claims.u !== 'string' || typeof claims.v !== 'number') return null;
    if (await staffRealm(options.migrator, context.tenant.accountId)) return null;
    const user = await signInUser(options.migrator, { accountId: context.tenant.accountId, brandId }, { userId: claims.u });
    if (user === null || user.permissionVersion !== claims.v) return null;
    return { host, brandId, user, expiresAt: claims.x };
  }

  const passwordResetComplete = platformTool({
    name: 'auth.password-reset.complete',
    title: 'Choose a new password',
    description:
      "Sets a new password with the link a password reset email gave, on the Brand's host it was asked for on, within its hour. The link works once; every other session of the User ends, and they sign in again with the new password.",
    input: z.object({ token: z.string().min(1).max(2000), password: notAGuess(z.string().min(1).max(1000)) }),
    output: z.object({ reset: z.literal(true) }),
    tables: ['users', 'platform_reset_entries', 'platform_objects'],
    stands: { kind: SESSIONS_ENDED, keeps: ['users', 'platform_reset_entries'] },
    actionClass: 'irreversible',
    principals: ['visitor', 'user'],
    permission: { module: 'contacts', action: 'view' },
    visitor: { host: true, token: () => null },
    attemptLimits: [SIGN_IN_EMAIL],
    examples: [{ token: 'token-from-the-email', password: 'correct horse battery staple' }],
    handler: async (input, context) => {
      const gone = new ToolError({ code: 'not_found', message: 'This link does not work any more. Ask for a new one from the sign-in page.' });
      const link = await resetLink(context, input.token);
      const service = options.passwords;
      if (link === null || service === undefined) throw gone;
      const endedAt = new Date(context.now());
      let entryId: string;
      const client = await options.migrator.connect();
      try {
        await client.query('BEGIN');
        const held = await client.query('SELECT 1 FROM users WHERE account_id = $1 AND id = $2 AND permission_version = $3 AND deactivated_at IS NULL FOR UPDATE', [
          context.tenant.accountId,
          link.user.id,
          link.user.permissionVersion,
        ]);
        if (held.rowCount !== 1) throw gone;
        try {
          await service.addPerson(link.host, link.user.email, input.password);
        } catch (error) {
          if (error instanceof SignInRefusal) throw invalid('password', error.message);
          throw error;
        }
        const moved = await client.query<{ version: string }>(
          'UPDATE users SET permission_version = permission_version + 1, sessions_ended_at = $3 WHERE account_id = $1 AND id = $2 RETURNING permission_version::text AS version',
          [context.tenant.accountId, link.user.id, endedAt],
        );
        entryId = resetEntryId(link.user.id, Number(moved.rows[0]?.version ?? link.user.permissionVersion + 1));
        const tenant: ResetTenant = { subAccountId: context.tenant.subAccountId, principal: context.tenant.principal, ...(context.tenant.brandId === undefined ? {} : { brandId: context.tenant.brandId }) };
        await client.query('INSERT INTO platform_reset_entries (account_id, id, user_id, ended_at, tenant, brand_id, host) VALUES ($1, $2, $3, $4, $5::jsonb, $6, $7)', [
          context.tenant.accountId,
          entryId,
          link.user.id,
          endedAt,
          JSON.stringify(tenant),
          link.brandId,
          link.host,
        ]);
        await client.query('COMMIT');
      } catch (error) {
        await client.query('ROLLBACK').catch(() => undefined);
        throw error;
      } finally {
        client.release();
      }
      await deleteOnMigrator(context, options.migrator, EMAIL_UNCONFIRMED_KIND, "o.user_id IS NULL AND o.data->>'what' = $3 AND o.data->>'userId' = $4", [PASSWORD_UNCHOSEN, link.user.id]);
      await service.endSessions?.(link.host, link.user.email);
      await context.attempts.passed(SIGN_IN_EMAIL, emailAttemptKey(link.host, link.user.email));
      context.activity.standing(resetLine(link.user.id, endedAt), entryId, [resetEvent(link.user.id, link.brandId, link.host)]);
      return { reset: true as const };
    },
  });

  const docs = platformTool({
    name: 'api.docs.get',
    title: 'Read the REST API docs',
    description: "The REST API's docs under your Brand: its name and host, never ours.",
    input: z.object({ version: z.string().optional() }),
    output: z.object({ brandName: z.string(), host: z.string(), version: z.string(), openapi: z.record(z.string(), z.unknown()) }),
    tables: [],
    actionClass: 'read',
    permission: { module: 'contacts', action: 'view' },
    callerOwn: true,
    examples: [{}],
    handler: async (input, context) => {
      const brand = await brandOf(context);
      const documented = await callableOf(context);
      const host = (await requestHost(context)) ?? '';
      const paths: Record<string, unknown> = {};
      const branded = (text: string) => text.replace(/mados/gi, brand?.name ?? '');
      for (const tool of documented) {
        paths[`/v1/${tool.name.replace(/\./g, '/')}`] = { [tool.actionClass === 'read' ? 'get' : 'post']: { summary: branded(tool.title), description: branded(tool.description) } };
      }
      const version = input.version ?? '2026-11-01';
      const scopes: Record<string, string> = {};
      for (const tool of documented) scopes[`${tool.permission.module}.${tool.permission.action}`] ??= `${tool.permission.action.replace(/-/g, ' ')} in ${tool.permission.module.replace(/-/g, ' ')}`;
      const signIn = signInEndpoints(host);
      const securitySchemes = {
        oauth2: {
          type: 'oauth2',
          description:
            "An App's sign-in: the authorization code flow (PKCE's S256 when the app sends a challenge) at this Brand's sign-in service, with the developer app's client id and secret. The access token is a JWT naming that client; it acts as the App installed here, within the scopes approved at install and its installer's Role and reach. Ask for offline_access to get a refresh token.",
          flows: { authorizationCode: { authorizationUrl: signIn.authorization, tokenUrl: signIn.token, refreshUrl: signIn.token, scopes: Object.fromEntries(Object.entries(scopes).sort(([a], [b]) => a.localeCompare(b))) } },
        },
        openIdConnect: { type: 'openIdConnect', openIdConnectUrl: signIn.discovery, description: "This Brand's sign-in service." },
        bearer: { type: 'http', scheme: 'bearer', description: "A key's secret, an App's credential, or a JWT from this Brand's sign-in service." },
      };
      return { brandName: brand?.name ?? '', host, version, openapi: { openapi: '3.1.0', info: { title: `${brand?.name ?? ''} API`, version }, paths, components: { securitySchemes } } };
    },
  });

  const ConnectApp = z.object({
    id: z.enum(['claude', 'claude-code', 'chatgpt', 'cursor', 'vscode', 'codex', 'gemini-cli']),
    name: z.string(),
    steps: z.array(z.string()),
    command: z.string().optional(),
    config: z.object({ file: z.string(), text: z.string() }).optional(),
  });
  const connectGet = platformTool({
    name: 'grants.connect.get',
    title: 'Read how to connect an AI app',
    description:
      "How to connect an AI app (Claude, Claude Code, ChatGPT, Cursor, VS Code, Codex, Gemini CLI) to this Brand's MCP address: the address, the lean address beside it for an app that works better with a list of tools, the name to give the connection, and each app's steps, command or settings text, in the Brand's name. Signing in there makes a Grant.",
    input: z.object({}),
    output: z.object({
      brandName: z.string(),
      address: z.string().describe("The MCP address every app's steps use: Code Mode, two tools (search and execute) that run a model's code against every action."),
      leanAddress: z.string().describe('The same address offering a list of tools (the core actions and three that search and run the rest), for an app that works better with one: the same sign-in.'),
      key: z.string(),
      signIn: z.string(),
      apps: z.array(ConnectApp),
    }),
    tables: [],
    actionClass: 'read',
    permission: { module: 'contacts', action: 'view' },
    callerOwn: true,
    examples: [{}],
    handler: async (_input, context) => {
      const { brandId } = context.tenant;
      const brand = brandId === undefined ? await brandOf(context) : await one<{ id: string; name: string }>(dbOf(context), 'SELECT id, name FROM brands WHERE id = $1', [brandId]);
      const brandName = brand?.name ?? '';
      return { brandName, ...connectSteps(brandName, (await requestHost(context)) ?? '') };
    },
  });

  const findable = (kind: PrincipalKind): AnyTool[] => options.catalog().filter((tool) => !hiddenFrom(tool, kind));

  async function callableOf(context: ToolContext): Promise<AnyTool[]> {
    const tools = findable(context.tenant.principal.kind).filter((tool) => !internalTool(tool));
    const may = (await context.callable?.(tools.map((tool) => tool.name))) ?? new Set<string>();
    return tools.filter((tool) => may.has(tool.name));
  }

  const manifests = new WeakMap<readonly AnyTool[], Map<PrincipalKind, CliManifest>>();
  function manifestFor(kind: PrincipalKind): CliManifest {
    const catalog = options.catalog();
    let byKind = manifests.get(catalog);
    if (byKind === undefined) manifests.set(catalog, (byKind = new Map<PrincipalKind, CliManifest>()));
    let made = byKind.get(kind);
    if (made === undefined) byKind.set(kind, (made = cliManifest({ tools: findable(kind).filter((tool) => mayCall(tool, kind)) })));
    return made;
  }

  const CliFlag = z.object({
    name: z.string(),
    property: z.string(),
    type: z.enum(['string', 'number', 'integer', 'boolean', 'json']),
    multiple: z.boolean(),
    required: z.boolean(),
    description: z.string().optional(),
    choices: z.array(z.string()).optional(),
  });
  const CliCommand = z.object({ tool: z.string(), words: z.array(z.string()), title: z.string(), description: z.string(), changes: z.boolean(), flags: z.array(CliFlag) });

  const cliManifestGet = platformTool({
    name: 'cli.manifest.get',
    title: "Read the CLI's commands",
    description: 'Every command the command-line tool offers you, one per action you may call, with its flags: the CLI reads it to know its commands.',
    input: z.object({}),
    output: z.object({ commands: z.array(CliCommand) }),
    tables: [],
    actionClass: 'read',
    permission: { module: 'contacts', action: 'view' },
    callerOwn: true,
    examples: [{}],
    handler: async (_input, context) => {
      const may = new Set((await callableOf(context)).map((tool) => tool.name));
      return { commands: manifestFor(context.tenant.principal.kind).commands.filter((command) => may.has(command.tool)) };
    },
  });

  const toolsSearch = platformTool({
    name: 'tools.search',
    title: 'Find tools',
    description: 'Finds the actions an assistant can take by words, best first.',
    input: z.object({ query: z.string().min(1), limit: z.coerce.number().int().optional() }),
    output: z.object({ tools: z.array(z.object({ name: z.string(), title: z.string(), description: z.string() })) }),
    tables: [],
    actionClass: 'read',
    permission: { module: 'contacts', action: 'view' },
    callerOwn: true,
    examples: [{ query: 'follow a Contact' }],
    handler: async (input, context) => ({ tools: searchTools(await callableOf(context), input.query, input.limit ?? 10).map((tool) => ({ name: tool.name, title: tool.title, description: tool.description })) }),
  });

  async function namedTool(name: string, context: ToolContext): Promise<AnyTool> {
    const tool = findable(context.tenant.principal.kind).find((t) => t.name === name);
    if (!tool) throw unknownTool(name, closest(name, (await callableOf(context)).map((t) => t.name)));
    return tool;
  }

  const toolsDescribe = platformTool({
    name: 'tools.describe',
    title: 'Describe a tool',
    description: 'Describes one action: what it does, and the shapes of its input and output.',
    input: z.object({ name: z.string() }),
    output: z.object({ name: z.string(), description: z.string(), input: z.unknown(), output: z.unknown() }),
    tables: [],
    actionClass: 'read',
    permission: { module: 'contacts', action: 'view' },
    callerOwn: true,
    examples: [{ name: 'roles.list' }],
    handler: async (input, context) => {
      const tool = await namedTool(input.name, context);
      return { name: tool.name, description: tool.description, input: z.toJSONSchema(tool.input, { unrepresentable: 'any' }), output: z.toJSONSchema(tool.output, { unrepresentable: 'any' }) };
    },
  });

  const toolsCall = platformTool({
    name: 'tools.call',
    title: 'Call a tool by name',
    description: "Calls any action by name, as you, with every check a direct call gets; your Grant must cover it. Its effect is the called tool's.",
    input: z.object({ name: z.string(), input: z.unknown() }),
    output: z.object({ result: z.unknown() }).loose(),
    tables: ['platform_objects'],
    actionClass: 'reversible',
    permission: { module: 'contacts', action: 'view' },
    calls: 'any',
    examples: [{ name: 'roles.list', input: {} }],
    handler: async (input, context) => {
      const tool = await namedTool(input.name, context);
      const result = await context.tools.call(tool.name, input.input ?? {}, { asOwnAction: true });
      if (!result.ok) throw new ToolError(result.error);
      if (tool.actionClass === 'read') context.activity.event({ type: 'tools.called', schemaVersion: 1, data: { tool: tool.name } });
      return { result: result.data };
    },
    answerReplay: async (saved, context, input) => {
      const tool = await namedTool(input.name, context);
      if (tool.callerOwn !== true && context.mayDo && !(await context.mayDo(tool.permission.module, tool.permission.action))) throw new ToolError({ code: 'forbidden', message: `You may no longer call ${tool.name}.` });
      return saved;
    },
  });

  const manifest = platformTool({
    name: 'web.manifest.get',
    title: "Read the installable web app's manifest",
    description: "The manifest that lets the web app be installed on a computer, in the Brand's name with its icon, opening in its own window.",
    input: z.object({}),
    output: z.object({ name: z.string(), short_name: z.string(), icons: z.array(z.object({ src: z.string(), sizes: z.string(), type: z.string() })).min(1), display: z.string(), start_url: z.string() }),
    tables: [],
    actionClass: 'read',
    principals: ['user', 'visitor', 'connected-assistant', 'in-app-assistant', 'app'],
    permission: { module: 'contacts', action: 'view' },
    visitor: { host: true, token: () => null },
    examples: [{}],
    handler: async (_input, context) => {
      const brand = await brandOf(context);
      const name = brand?.name ?? '';
      return { name, short_name: name.slice(0, 12), icons: [{ src: '/brand/icon-512.png', sizes: '512x512', type: 'image/png' }], display: 'standalone', start_url: '/' };
    },
  });

  const search = platformTool({
    name: 'search.query',
    title: 'Search Records',
    description:
      'Searches live Records of every kind from the search box, by name, email, phone and other fields you may see, forgiving a typo, best first. At Account scope it searches every Sub-account you reach, by your Role in each.',
    input: z.object({ q: z.string(), kinds: z.preprocess((v) => (typeof v === 'string' ? v.split(',').filter(Boolean) : v), z.array(z.string())).optional() }),
    output: z.object({ hits: z.array(z.object({ kind: z.string(), id: Id, name: z.string(), snippet: z.string().nullable() })) }),
    tables: [],
    actionClass: 'read',
    scope: 'either',
    permission: { module: 'contacts', action: 'view' },
    examples: [{ q: 'ada' }],
    handler: async (input, context) => {
      const q = input.q.trim();
      if (q === '') throw invalid('q', 'Type something to search for.');
      if (!options.search) throw new Error('search.query needs the text index (createPlatform search), which this composition does not give');
      const index = options.search;
      const db = dbOf(context);
      const readers: { place: Place; role: Role; reader: ToolContext }[] = [];
      if (context.tenant.subAccountId !== null) {
        const role = await roleHere(context);
        if (role !== null) readers.push({ place: { subAccountId: context.tenant.subAccountId, accountId: context.tenant.accountId }, role, reader: context });
      } else {
        const userId = actingUser(context.tenant);
        const reach = userId === null ? [] : (await db.query<{ id: string }>('SELECT unnest(tenancy.sub_account_ids())::text AS id')).rows;
        for (const { id } of reach) {
          const place = { subAccountId: id, accountId: context.tenant.accountId };
          const role = userId === null ? null : await roleOf(db, place, userId);
          if (role !== null) readers.push({ place, role, reader: { ...context, visibility: await context.visibilityIn(id) } });
        }
      }
      const envs = new Map<string, FilterEnv>();
      const inPostgres: { sub: string; kind: string; id: string }[] = [];
      const groups = new Map<string, { subs: string[]; query: Omit<IndexQuery, 'filter'>; free: string[]; assigned: string[]; viewer: string | null }>();
      for (const { place, role, reader } of readers) {
        const live = await liveKinds(db, place);
        const kinds = [...Object.keys(KINDS), ...[...live.keys()].filter((kind) => !(kind in KINDS))].filter((kind) => (live.get(kind) ?? 0) > 0 && (!input.kinds || input.kinds.includes(kind)));
        const attributes = new Set<string>();
        const free: string[] = [];
        const assigned: string[] = [];
        const hidden = new Set(await hiddenAnywhere(db, place));
        for (const kind of kinds) {
          const spec = await resolveKind(db, place, kind);
          if (!allows(role, spec.module, 'view') || reader.visibility.modulesOff?.includes(spec.module) === true) continue;
          const env = await filterEnv(db, place, kind, reader, { linked: false });
          if (env.sight?.none === true || (reader.visibility.onlyAssigned && reader.visibility.viewerId === null)) continue;
          envs.set(`${place.subAccountId}/${kind}`, env);
          for (const attribute of searchAttributes(env)) attributes.add(attribute);
          if (hidden.size > 0) for (const id of await hiddenFieldMatches(db, env, q, hidden, 20)) inPostgres.push({ sub: place.subAccountId, kind, id });
          (reader.visibility.onlyAssigned && env.sight?.owned === undefined && env.sight?.where === undefined ? assigned : free).push(kind);
        }
        if (free.length + assigned.length === 0 || attributes.size === 0) continue;
        const viewer = assigned.length > 0 ? reader.visibility.viewerId : null;
        const query = { q: phoneQuery(q) ?? q, attributesToSearchOn: [...attributes].sort() };
        const key = JSON.stringify({ query, free, assigned, viewer });
        const group = groups.get(key) ?? { subs: [], query, free, assigned, viewer };
        group.subs.push(place.subAccountId);
        groups.set(key, group);
      }
      const list = (values: readonly string[]) => `[${values.map(quoted).join(', ')}]`;
      const queries = [...groups.values()].map(({ subs, query, free, assigned, viewer }) => {
        const kinds = [...(free.length ? [`kind IN ${list(free)}`] : []), ...(assigned.length && viewer !== null ? [`(kind IN ${list(assigned)} AND seers = ${quoted(viewer)})`] : [])];
        return { ...query, filter: `sub IN ${list(subs)} AND (${kinds.join(' OR ')})` };
      });
      const indexed = await searchIndex<{ id: string; kind: string; sub: string }>(index, 'records', queries, 50, ['id', 'kind', 'sub']);
      const found = [...indexed, ...inPostgres.filter((hit) => !indexed.some((other) => other.id === hit.id))];
      const byGroup = new Map<string, string[]>();
      for (const hit of found) byGroup.set(`${hit.sub}/${hit.kind}`, [...(byGroup.get(`${hit.sub}/${hit.kind}`) ?? []), hit.id]);
      const shown = new Set<string>();
      for (const [key, ids] of byGroup) {
        const env = envs.get(key);
        const reader = readers.find((r) => r.place.subAccountId === key.split('/')[0]);
        if (!env || !reader) continue;
        for (const id of await recheckRecords(db, env, reader.reader.visibility, q, ids)) shown.add(id);
      }
      const hits = found.filter((hit) => shown.has(hit.id)).slice(0, 20);
      const names = new Map<string, string>();
      for (const sub of new Set(hits.map((hit) => hit.sub))) {
        const sight = readers.find((r) => r.place.subAccountId === sub)?.reader.visibility;
        if (sight === undefined) continue;
        for (const [id, name] of await recordNames(db, sub, hits.filter((hit) => hit.sub === sub).map((hit) => hit.id), sight)) names.set(id, name);
      }
      return { hits: hits.map((hit) => ({ kind: hit.kind, id: hit.id, name: names.get(hit.id) ?? '', snippet: null })) };
    },
  });

  const laterTools = [
    later('auth.device.sign-in', 'Sign in to the team app', 'Signs the team app on a phone in with a one-time code.', z.object({ code: z.string() }), 'irreversible', { code: '123456' }, { module: 'contacts', action: 'view' }),
    later('auth.device.sign-out', 'Sign out of the team app', 'Signs the team app on this phone out.', z.object({}), 'irreversible', {}, { module: 'contacts', action: 'view' }),
    later('mobile.working-set.manifest', 'Read the offline working set', "The Records the team app keeps offline for you.", z.object({}), 'read', {}, { module: 'contacts', action: 'view' }),
    later('notifications.push.register', 'Register a phone for push', 'Registers a phone to get your Notifications by push.', z.object({ token: z.string(), platform: z.enum(['ios', 'android']) }), 'reversible', { token: 'push-token', platform: 'ios' }, { module: 'contacts', action: 'view' }),
    later('mobile.links.resolve', 'Resolve a link into the team app', 'Answers which screen of the team app a link opens.', z.object({ url: z.string() }), 'read', { url: 'https://app.harbor.example/contacts' }, { module: 'contacts', action: 'view' }),
    later('branded-apps.configure', 'Configure a branded team app', "Sets a Brand's own team app: its name, icon and colours.", z.object({}).loose(), 'reversible', { name: 'Harbor' }, { module: 'brands', action: 'manage-settings' }),
    later('branded-apps.build', 'Build a branded team app', "Builds and publishes a Brand's own team app.", z.object({}).loose(), 'reversible', {}, { module: 'brands', action: 'publish' }),
  ];

  const WELCOME_PAGE = '/agency?welcome=1';

  const emailConfirmationGet = platformTool({
    name: 'auth.email-confirmation.get',
    title: 'Check your email is confirmed',
    description: 'Whether your own email still needs confirming: a one-page sign-up with a typed email is confirmed from the link we emailed it, and until then no password reset is sent to it.',
    input: z.object({}),
    output: z.object({ unconfirmed: z.boolean(), email: z.string() }),
    tables: [],
    actionClass: 'read',
    principals: PEOPLE,
    permission: { module: 'contacts', action: 'view' },
    callerOwn: true,
    examples: [{}],
    handler: async (_input, context) => {
      const me = requireUser(context.tenant);
      const user = await one<{ email: string }>(options.migrator as unknown as ClientBase, 'SELECT email FROM users WHERE account_id = $1 AND id = $2', [context.tenant.accountId, me]);
      return { unconfirmed: await emailUnconfirmed(options.migrator, context.tenant.accountId, me), email: user?.email ?? '' };
    },
  });

  const emailConfirmationSend = platformTool({
    name: 'auth.email-confirmation.send',
    title: 'Send the confirmation email again',
    description: 'Sends the link that confirms your own email again, while it still needs confirming; at most 5 an hour.',
    input: z.object({}),
    output: z.object({ sent: z.boolean() }),
    tables: ['activity_log'],
    actionClass: 'irreversible',
    undo: { none: 'An email that went cannot be called back.' },
    principals: PEOPLE,
    permission: { module: 'contacts', action: 'view' },
    attemptLimits: [EMAIL_CONFIRM_AGAIN],
    examples: [{}],
    handler: async (_input, context) => {
      const me = requireUser(context.tenant);
      if (!(await emailUnconfirmed(options.migrator, context.tenant.accountId, me))) return kept(context, { sent: false });
      await context.attempts.count(EMAIL_CONFIRM_AGAIN, me);
      const at = await signInHostOf(context, me);
      const brandId = context.tenant.brandId ?? (await brandOf(context))?.id;
      if (at === null || brandId === undefined) return kept(context, { sent: false });
      context.activity.event({ type: EMAIL_CONFIRM_REQUESTED, schemaVersion: 1, data: { userId: me, host: at.host, brandId } });
      return { sent: true };
    },
  });

  const emailConfirmationComplete = platformTool({
    name: 'auth.email-confirmation.complete',
    title: 'Confirm your email',
    description:
      "Opens the link that confirms a one-page sign-up's typed email, on the Brand's host it was sent for, within its year: the email is confirmed, so password resets go to it from now on. Signed in, only as the User it was sent to (anyone else is refused). Signed out, it works only while that User has neither chosen a password nor added a passkey: then it also answers next, where they land signed in once, within ten minutes (the welcome page, which asks them for one); after that it asks them to sign in first. Opened again once confirmed, it answers the same.",
    input: z.object({ token: z.string().min(1).max(2000) }),
    output: z.object({ confirmed: z.literal(true), email: z.string(), next: z.string().optional() }),
    shownOnce: ['next'],
    tables: ['platform_objects'],
    actionClass: 'irreversible',
    undo: { none: 'A confirmed email stays confirmed.' },
    principals: ['visitor', 'user'],
    permission: { module: 'contacts', action: 'view' },
    visitor: { host: true, token: () => null },
    examples: [{ token: 'token-from-the-email' }],
    handler: async (input, context) => {
      const me = context.tenant.principal.kind === 'user' ? requireUser(context.tenant) : null;
      const gone = new ToolError({ code: 'not_found', message: 'This link does not work any more. Send a new one from the banner.' });
      const read = options.linkKey === undefined ? null : readClaims(options.linkKey, input.token);
      const claims = (read?.claims ?? {}) as { k?: unknown; u?: unknown; b?: unknown; h?: unknown; x?: unknown };
      const host = await requestHost(context);
      const brandId = context.tenant.brandId ?? null;
      if (claims.k !== EMAIL_CONFIRM_LINK || typeof claims.u !== 'string' || host === null || claims.h !== host || claims.b !== brandId || typeof claims.x !== 'number' || claims.x < options.now()) throw gone;
      const user = brandId === null ? null : await signInUser(options.migrator, { accountId: context.tenant.accountId, brandId }, { userId: claims.u });
      if (user === null) throw gone;
      if (me !== null && user.id !== me) throw new ToolError({ code: 'forbidden', message: "This link confirms another person's email. Sign out, then sign in as them to confirm it." });
      const signsIn = me === null;
      if (signsIn && !(await signInMarked(options.migrator, context.tenant.accountId, user.id, PASSWORD_UNCHOSEN))) {
        throw new ToolError({ code: 'unauthenticated', message: 'Sign in to confirm your email.' });
      }
      const done = await deleteOnMigrator(context, options.migrator, EMAIL_UNCONFIRMED_KIND, "o.user_id IS NULL AND o.data->>'what' = $3 AND o.data->>'userId' = $4", [EMAIL_UNCONFIRMED, user.id]);
      if (!signsIn) {
        if (done === 0) context.activity.keep();
        return { confirmed: true as const, email: user.email };
      }
      if (done === 0) context.activity.keep();
      const code = `pho_${randomBytes(32).toString('base64url')}`;
      await options.migrator.query(
        `INSERT INTO identity.handover_tickets (account_id, ticket_sha256, user_id, brand_id, host, expires_at)
         SELECT u.account_id, $3, u.id, $4, lower($5), now() + interval '10 minutes'
           FROM public.users u WHERE u.account_id = $1 AND u.id = $2 AND u.deactivated_at IS NULL`,
        [context.tenant.accountId, user.id, hash(code), claims.b, host],
      );
      return { confirmed: true as const, email: user.email, next: `https://${host}/sign-in?handover=${encodeURIComponent(code)}&next=${encodeURIComponent(WELCOME_PAGE)}` };
    },
  });

  const firstPasswordGet = platformTool({
    name: 'auth.first-password.get',
    title: 'Check whether you have chosen a password',
    description: 'Whether you still have to choose your password: a one-page sign-up signs its Owner in with none chosen, and they choose one once here (auth.first-password.set) or add a passkey to sign in with.',
    input: z.object({}),
    output: z.object({ toChoose: z.boolean() }),
    tables: [],
    actionClass: 'read',
    principals: PEOPLE,
    permission: { module: 'contacts', action: 'view' },
    callerOwn: true,
    examples: [{}],
    handler: async (_input, context) => ({ toChoose: await signInMarked(options.migrator, context.tenant.accountId, requireUser(context.tenant), PASSWORD_UNCHOSEN) }),
  });

  const firstPasswordSet = platformTool({
    name: 'auth.first-password.set',
    title: 'Choose your password',
    description:
      "Sets your password for signing in on this Brand's host, once, when a one-page sign-up made you with none chosen (auth.first-password.get answers toChoose). Once chosen, or set from a reset link, it is refused (the same password again changes nothing): changing a password takes a reset from the sign-in page.",
    input: z.object({ password: notAGuess(z.string().min(1).max(1000)) }),
    output: z.object({ chosen: z.literal(true) }),
    changesSignIn: 'the password you sign in with',
    tables: ['platform_objects'],
    actionClass: 'irreversible',
    undo: { none: "A password set at the sign-in service is not taken back; a reset from the sign-in page changes it." },
    principals: PEOPLE,
    permission: { module: 'contacts', action: 'view' },
    examples: [{ password: 'correct horse battery staple' }],
    handler: async (input, context) => {
      const me = requireUser(context.tenant);
      const done = new ToolError({ code: 'forbidden', message: 'Your password is chosen already. To change it, sign out and use Forgot password on the sign-in page.' });
      const at = await signInHostOf(context, me);
      const service = options.passwords;
      if (!(await signInMarked(options.migrator, context.tenant.accountId, me, PASSWORD_UNCHOSEN))) {
        if (at !== null && service !== undefined && (await service.checkPassword(at.host, at.email, input.password))) return kept(context, { chosen: true as const });
        throw done;
      }
      if (at === null || service === undefined) throw new ToolError({ code: 'forbidden', message: 'Your password cannot be set from here. Use Forgot password on the sign-in page once your email is confirmed.' });
      try {
        await service.addPerson(at.host, at.email, input.password);
      } catch (error) {
        if (error instanceof SignInRefusal) throw invalid('password', error.message);
        throw error;
      }
      await deleteOnMigrator(context, options.migrator, EMAIL_UNCONFIRMED_KIND, "o.user_id IS NULL AND o.data->>'what' = $3 AND o.data->>'userId' = $4", [PASSWORD_UNCHOSEN, me]);
      return { chosen: true as const };
    },
  });

  const SIGNUP_IDENTITY = 'signup-identity';
  const onSignupHost = async (context: ToolContext): Promise<string> => {
    const host = await requestHost(context);
    if (host === null || !options.signupHosts.includes(host)) throw new ToolError({ code: 'unauthenticated', message: "Sign-up isn't open here." });
    return host;
  };
  const visitorSession = (context: ToolContext): string => /^host:.+:([0-9a-f]{32})$/.exec(context.tenant.principal.id)?.[1] ?? '';
  const Social = z.enum(['google', 'microsoft', 'apple']);

  const signupIdentityProviders = platformTool({
    name: 'auth.signup-identity.providers',
    title: 'List the outside sign-ins a sign-up offers',
    description: "On our neutral host's sign-up page: which outside sign-ins (google, microsoft, apple) fill in a sign-up's name and email, those the host's sign-in service holds a client at.",
    input: z.object({}),
    output: z.object({ providers: z.array(Social) }),
    tables: [],
    actionClass: 'read',
    principals: ['visitor'],
    permission: { module: 'contacts', action: 'view' },
    visitor: { host: true, token: () => null },
    examples: [{}],
    handler: async (_input, context) => {
      const host = await onSignupHost(context);
      const service = options.passwords;
      if (service?.startExternal === undefined || service.identifyExternally === undefined || service.socialProviders === undefined) return { providers: [] };
      return { providers: await service.socialProviders(host) };
    },
  });

  const signupIdentityStart = platformTool({
    name: 'auth.signup-identity.start',
    title: 'Sign up with an outside sign-in',
    description: "On our neutral host's sign-up page: where to send the browser to sign up with Google, Microsoft or Apple. The provider sends it back to this host's /sign-up page with the sign-in service's answer (id and token), which auth.signup-identity.read takes as its code.",
    input: z.object({ provider: Social }),
    output: z.object({ url: z.string() }),
    tables: [],
    actionClass: 'read',
    principals: ['visitor'],
    permission: { module: 'contacts', action: 'view' },
    visitor: { host: true, token: () => null },
    examples: [{ provider: 'google' }],
    handler: async (input, context) => {
      const host = await onSignupHost(context);
      const service = options.passwords;
      const unavailable = invalid('provider', 'This way of signing up is not offered here.');
      if (service?.startExternal === undefined) throw unavailable;
      const back = (failed: boolean) => `https://${host}/sign-up?identity=${input.provider}${failed ? '&failed=1' : ''}`;
      const started = await service.startExternal(host, input.provider, { success: back(false), failure: back(true) });
      if (started === null) throw unavailable;
      return { url: started.url };
    },
  });

  const signupIdentityRead = platformTool({
    name: 'auth.signup-identity.read',
    title: 'Read an outside sign-in for a sign-up',
    description:
      "On our neutral host's sign-up page, back from Google, Microsoft or Apple: the person's name and email, and whether the provider vouches the email is theirs (verified). With verified, proof is our signed proof of it for this page's visitor session, for half an hour, which accounts.signup.create takes as identity: the email is then confirmed already. The sign-in service exchanges the provider's code itself.",
    input: z.object({ provider: Social, code: notAGuess(z.string().min(1).max(4000)) }),
    output: z.object({ name: z.string().nullable(), email: z.string(), verified: z.boolean(), proof: z.string().nullable() }),
    shownOnce: ['proof'],
    tables: ['activity_log'],
    actionClass: 'irreversible',
    undo: { none: 'Reading an outside sign-in changes nothing.' },
    principals: ['visitor'],
    permission: { module: 'contacts', action: 'view' },
    visitor: { host: true, token: () => null },
    examples: [{ provider: 'google', code: 'intent-id:intent-token' }],
    handler: async (input, context) => {
      const host = await onSignupHost(context);
      context.activity.keep();
      const service = options.passwords;
      const failed = new ToolError({ code: 'unauthenticated', message: 'The sign-in did not go through; try again, or type your name and email.' });
      if (service?.identifyExternally === undefined || options.linkKey === undefined) throw failed;
      const found = await service.identifyExternally(host, input.provider, input.code);
      if (found === null) throw failed;
      const proof = found.verified ? signClaims(options.linkKey, { k: SIGNUP_IDENTITY, e: found.email, h: host, s: visitorSession(context), x: options.now() + 30 * 60_000, p: input.provider }) : null;
      return { name: found.name, email: found.email, verified: found.verified, proof };
    },
  });

  const signupIdentityCheck = platformTool({
    name: 'auth.signup-identity.check',
    title: "Check a sign-up's outside sign-in",
    description: "Part of accounts.signup.create: the email an outside sign-in's proof (auth.signup-identity.read's) vouches for, made for this host and visitor session within the last half hour; anything else is refused at identity.",
    input: z.object({ proof: notAGuess(z.string().min(1).max(4000)) }),
    output: z.object({ email: z.string(), provider: Social.nullable() }),
    tables: [],
    actionClass: 'read',
    principals: ['visitor'],
    permission: { module: 'contacts', action: 'view' },
    nestedIn: ['accounts.signup.create'],
    examples: [{ proof: 'proof-from-auth.signup-identity.read' }],
    handler: async (input, context) => {
      const host = await requestHost(context);
      const read = options.linkKey === undefined ? null : readClaims(options.linkKey, input.proof);
      const claims = (read?.claims ?? {}) as { k?: unknown; e?: unknown; h?: unknown; s?: unknown; x?: unknown; p?: unknown };
      if (claims.k !== SIGNUP_IDENTITY || typeof claims.e !== 'string' || claims.h !== host || claims.s !== visitorSession(context) || typeof claims.x !== 'number' || claims.x < options.now()) {
        throw invalid('identity', 'Your Google or Microsoft sign-in has expired. Sign in with it again, or type your email.');
      }
      const provider = Social.safeParse(claims.p);
      return { email: claims.e, provider: provider.success ? provider.data : null };
    },
  });


  const SIGN_BACK = 'sign-back';
  const SignBack = z.enum(['google', 'apple']);
  const onInstallHost = async (context: ToolContext): Promise<string> => {
    const host = await requestHost(context);
    if (host === null || options.installHost == null || host !== options.installHost) throw new ToolError({ code: 'unauthenticated', message: 'Signing in with Google is not offered here.' });
    return host;
  };
  const signBackProviders = async (): Promise<z.infer<typeof SignBack>[]> => {
    const service = options.passwords;
    if (options.installHost == null || service?.socialProviders === undefined || service.startExternal === undefined || service.identifyExternally === undefined) return [];
    return (await service.socialProviders(options.installHost)).filter((p): p is z.infer<typeof SignBack> => p === 'google' || p === 'apple');
  };
  const handOver = async (place: { accountId: string; userId: string; brandId: string; host: string }): Promise<string> => {
    const code = secret('pho');
    await options.migrator.query(
      `INSERT INTO identity.handover_tickets (account_id, ticket_sha256, user_id, brand_id, host, expires_at)
       SELECT u.account_id, $3, u.id, $4, lower($5), now() + interval '10 minutes'
         FROM public.users u WHERE u.account_id = $1 AND u.id = $2 AND u.deactivated_at IS NULL`,
      [place.accountId, place.userId, hash(code), place.brandId, place.host],
    );
    return `https://${place.host}/sign-in?handover=${encodeURIComponent(code)}`;
  };

  const signBackProvidersTool = platformTool({
    name: 'auth.sign-back.providers',
    title: 'List the outside sign-ins that sign back in',
    description: "On the install's own host: the outside sign-ins (google, apple) that sign someone back in to their Brand's host by an email the provider vouches for (auth.sign-back.start).",
    input: z.object({}),
    output: z.object({ providers: z.array(SignBack) }),
    tables: [],
    actionClass: 'read',
    principals: ['visitor'],
    permission: { module: 'contacts', action: 'view' },
    visitor: { host: true, token: () => null },
    examples: [{}],
    handler: async (_input, context) => {
      await onInstallHost(context);
      return { providers: await signBackProviders() };
    },
  });

  const signBackStart = platformTool({
    name: 'auth.sign-back.start',
    title: 'Sign back in with an outside sign-in',
    description:
      "On the install's own host: where to send the browser to sign back in with Google or Apple. The provider sends it back to this host's /sign-in/social page with the sign-in service's answer (id and token), which auth.sign-back.read takes as its code. from is the Brand host the person started on, if any: a hint, kept for read.",
    input: z.object({ provider: SignBack, from: z.string().min(1).max(253).optional() }),
    output: z.object({ url: z.string() }),
    tables: [],
    actionClass: 'read',
    principals: ['visitor'],
    permission: { module: 'contacts', action: 'view' },
    visitor: { host: true, token: () => null },
    examples: [{ provider: 'google' }],
    handler: async (input, context) => {
      const host = await onInstallHost(context);
      const unavailable = invalid('provider', 'This way of signing in is not offered here.');
      const service = options.passwords;
      if (service?.startExternal === undefined || !(await signBackProviders()).includes(input.provider)) throw unavailable;
      const back = (failed: boolean) => {
        const url = new URL(`https://${host}/sign-in/social`);
        url.searchParams.set('provider', input.provider);
        if (input.from !== undefined) url.searchParams.set('from', input.from.trim().toLowerCase());
        if (failed) url.searchParams.set('failed', '1');
        return url.toString();
      };
      const started = await service.startExternal(host, input.provider, { success: back(false), failure: back(true) });
      if (started === null) throw unavailable;
      return { url: started.url };
    },
  });

  const signBackRead = platformTool({
    name: 'auth.sign-back.read',
    title: 'Read an outside sign-in to sign back in',
    description:
      "On the install's own host, back from Google or Apple: when the provider vouches for the email, the Brand hosts where it has a User. With one (or the from host among them), next is where the browser goes, signed in there once within ten minutes; with several, each choice is a proof for auth.sign-back.choose, for this visitor session, for ten minutes. An email the provider does not vouch for is refused, and nothing is looked up.",
    input: z.object({ provider: SignBack, code: notAGuess(z.string().min(1).max(4000)), from: z.string().min(1).max(253).optional() }),
    output: z.object({ email: z.string(), next: z.string().nullable(), choices: z.array(z.object({ choice: z.string(), name: z.string(), host: z.string() })) }),
    shownOnce: ['next', 'choices'],
    tables: ['activity_log'],
    actionClass: 'irreversible',
    undo: { none: 'A handover code is used once or expires within ten minutes.' },
    principals: ['visitor'],
    permission: { module: 'contacts', action: 'view' },
    visitor: { host: true, token: () => null },
    examples: [{ provider: 'google', code: 'intent-id:intent-token' }],
    handler: async (input, context) => {
      const host = await onInstallHost(context);
      context.activity.keep();
      const service = options.passwords;
      const failed = new ToolError({ code: 'unauthenticated', message: 'The sign-in did not go through; try again, or sign in with your email and password at your own address.' });
      if (service?.identifyExternally === undefined || options.linkKey === undefined) throw failed;
      const found = await service.identifyExternally(host, input.provider, input.code);
      if (found === null) throw failed;
      if (!found.verified) throw new ToolError({ code: 'unauthenticated', message: 'Your provider did not confirm this email. Sign in with your email and password at your own address.' });
      const { rows } = await options.migrator.query<{ account_id: string; user_id: string; brand_id: string; name: string; host: string }>(
        `SELECT u.account_id::text, u.id::text AS user_id, b.id::text AS brand_id, b.name, h.host
           FROM public.users u
           JOIN public.brands b ON b.account_id = u.account_id
           LEFT JOIN brand_settings s ON s.account_id = b.account_id AND s.brand_id = b.id AND s.deleted_at IS NULL
           JOIN identity.hosts h ON h.account_id = b.account_id AND h.brand_id = b.id AND h.kind = 'app' AND h.removed_at IS NULL
          WHERE lower(u.email) = $1 AND u.deactivated_at IS NULL AND u.account_id IS DISTINCT FROM tenancy.install_account_id()
          ORDER BY u.account_id, b.is_default DESC, b.id, (h.host IS NOT DISTINCT FROM s.neutral_host), h.host
          LIMIT 200`,
        [found.email],
      );
      type Place = { accountId: string; userId: string; brandId: string; name: string; host: string };
      const place = (row: (typeof rows)[number]): Place => ({ accountId: row.account_id, userId: row.user_id, brandId: row.brand_id, name: row.name, host: row.host });
      const unconfirmed = new Map<string, boolean>();
      const allowed = async (row: (typeof rows)[number]): Promise<boolean> => {
        const key = `${row.account_id} ${row.user_id}`;
        if (!unconfirmed.has(key)) unconfirmed.set(key, await emailUnconfirmed(options.migrator, row.account_id, row.user_id));
        if (unconfirmed.get(key) === true) return false;
        return (await signInUser(options.migrator, { accountId: row.account_id, brandId: row.brand_id }, { userId: row.user_id })) !== null;
      };
      const from = input.from?.trim().toLowerCase();
      const started = from === undefined ? undefined : rows.find((row) => row.host === from);
      if (started !== undefined && (await allowed(started))) return { email: found.email, next: await handOver(place(started)), choices: [] };
      const places: Place[] = [];
      for (const row of rows) {
        if (places.some((p) => p.accountId === row.account_id) || !(await allowed(row))) continue;
        places.push(place(row));
      }
      const only = places.length === 1 ? places[0] : undefined;
      if (only !== undefined) return { email: found.email, next: await handOver(only), choices: [] };
      const linkKey = options.linkKey;
      const choices = places.map((p) => ({
        choice: signClaims(linkKey, { k: SIGN_BACK, a: p.accountId, u: p.userId, b: p.brandId, h: p.host, i: host, s: visitorSession(context), x: options.now() + 10 * 60_000 }),
        name: p.name,
        host: p.host,
      }));
      return { email: found.email, next: null, choices };
    },
  });

  const signBackChoose = platformTool({
    name: 'auth.sign-back.choose',
    title: 'Choose where to sign back in',
    description: "On the install's own host: one of auth.sign-back.read's choices, for this visitor session within ten minutes: where the browser goes next, signed in on that Brand host once within ten minutes.",
    input: z.object({ choice: notAGuess(z.string().min(1).max(4000)) }),
    output: z.object({ next: z.string() }),
    shownOnce: ['next'],
    tables: ['activity_log'],
    actionClass: 'irreversible',
    undo: { none: 'A handover code is used once or expires within ten minutes.' },
    principals: ['visitor'],
    permission: { module: 'contacts', action: 'view' },
    visitor: { host: true, token: () => null },
    examples: [{ choice: 'choice-from-auth.sign-back.read' }],
    handler: async (input, context) => {
      const host = await onInstallHost(context);
      context.activity.keep();
      const read = options.linkKey === undefined ? null : readClaims(options.linkKey, input.choice);
      const c = (read?.claims ?? {}) as { k?: unknown; a?: unknown; u?: unknown; b?: unknown; h?: unknown; i?: unknown; s?: unknown; x?: unknown };
      if (c.k !== SIGN_BACK || typeof c.a !== 'string' || typeof c.u !== 'string' || typeof c.b !== 'string' || typeof c.h !== 'string' || c.i !== host || c.s !== visitorSession(context) || typeof c.x !== 'number' || c.x < options.now()) {
        throw new ToolError({ code: 'unauthenticated', message: 'This choice has expired. Sign in with Google again.' });
      }
      return { next: await handOver({ accountId: c.a, userId: c.u, brandId: c.b, host: c.h }) };
    },
  });

  return [
    scriptCreate, scriptPublish, scriptRollback, scriptSwitches, scriptList, scriptSource, scriptCall, scriptIdentity, scriptIdentityKeys, blockedHostSet, blockedHostList,
    mfaEnrol, passkeyOptions, mfaList, mfaRemove, mfaRequire, ssoConnect, ssoEnforce, ssoList, socialLink, sessionsCreate, requestsGet, connectApprove, signInGet, externalStart, passkeyChallenge, passwordReset, passwordResetOpen, passwordResetComplete,
    emailConfirmationGet, emailConfirmationSend, emailConfirmationComplete, firstPasswordGet, firstPasswordSet, signupIdentityProviders, signupIdentityStart, signupIdentityRead, signupIdentityCheck,
    signBackProvidersTool, signBackStart, signBackRead, signBackChoose,
    docs, connectGet, cliManifestGet, toolsSearch, toolsDescribe, toolsCall, manifest, search,
    ...laterTools,
  ];
}

