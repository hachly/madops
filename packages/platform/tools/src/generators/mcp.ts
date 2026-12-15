// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type * as z from 'zod';
import type { CallResult, Runtime } from '../../runtime/index.ts';
import type { AnyTool } from '../define-tool.ts';
import { changes } from '../define-tool.ts';
import { toppingUpFixes, walletReasonIn } from '@mados/shared';
import { appLink, fixPage, walletTopUpPage } from '../attention.ts';
import type { ToolErrorBody } from '../errors.ts';
import { fieldsInWords, keyEnded } from '../errors.ts';
import { hiddenFrom, offeredTo } from '../hidden.ts';
import { PART_OF_REFUSED, namesPartOf } from '../input-rules.ts';
import type { Registry } from '../registry.ts';
import { searchTools } from '../search.ts';
import type { PrincipalKind } from '../shared-shapes.ts';
import type { ScriptAnswer, ScriptHost, ScriptRunner } from './code-mode.ts';
import { CODE_MODE_INSTRUCTIONS, codeModeTools, codeOf, createRunGate, runScript, runSearch, runTenant, scriptPath } from './code-mode.ts';
import { onChatgpt } from './chatgpt-tools.ts';
import type { JsonSchema } from './json-schema.ts';
import { inputJsonSchema, outputJsonSchema } from './json-schema.ts';
import { withoutInternal } from '../input-rules.ts';
import { CSV_EXPIRY, DEFAULT_LIMIT, RESULT_CHARS, alsoNeeds, clipListTexts, csvPage, compactSchema, deletes, fitResult, fitSchema, mcpName, mcpNamesIn, mcpNamesInSchema, pagesCsv, paramSummary, platformFieldsOf, shortText, summaryOf, toolDescription, withoutFields, withoutNulls } from './mcp-shape.ts';

const LISTS = /\.(list|search)$/;
import type { Authenticate, Authenticated } from './rest.ts';

export { MCP_META_NAMES, SAID_ONCE, mcpName, modelNote, platformField, toolName } from './mcp-shape.ts';

export const MCP_PROTOCOL_VERSION = '2026-07-28';
export const MCP_PROTOCOL_VERSIONS: readonly string[] = [MCP_PROTOCOL_VERSION, '2025-11-25', '2025-06-18', '2025-03-26', '2024-11-05'];

export const OPERATION_ID_ADVICE =
  'Send an operation_id (any new unique string, such as a UUID) and send the same operation_id again if you retry, so the action happens only once.';

export const MCP_INSTRUCTIONS = [
  'This server works in a CRM: contacts, conversations, opportunities, calendars, tasks and invoices, kept per Sub-account (one business).',
  'Each call acts in one Sub-account. If this connection covers several, pass sub_account (an id or exact name) on each call that works in one, or "all" for a read across every one; call session_get when unsure what it covers.',
  'Search or list before you get or change something, and never guess ids: use the ids results give.',
  'Lists answer 25 at a time; pass cursor for the next page.',
  'The listed tools cover common work. For anything else, call actions_search, then actions_run_read for a read or actions_run_write for a change.',
  'Send an operation_id with each change, and the same one when you retry it.',
  'Writes that send messages or charge money may ask a person first: tell the user, and call again with the approval_id once they decide.',
].join(' ');

export const CHATGPT_INSTRUCTIONS = MCP_INSTRUCTIONS.replace(/ The listed tools cover common work\.[^.]*\./, '');

export interface McpToolDefinition {
  name: string;
  title: string;
  description: string;
  inputSchema: JsonSchema;
  outputSchema?: JsonSchema;
  annotations: {
    title?: string;
    readOnlyHint: boolean;
    destructiveHint: boolean;
    idempotentHint: boolean;
    openWorldHint: boolean;
  };
}

export function toolNameFromMcp(name: string, registry: Pick<Registry, 'tools' | 'get'>): string | undefined {
  return registry.get(name)?.name ?? registry.tools.find((tool) => mcpName(tool.name) === name)?.name;
}

const OPERATION_ID_PROPERTY = { type: 'string', description: 'A new UUID for this change; send it again on a retry so it happens once.' };

const SUB_ACCOUNT_PROPERTY = { type: 'string', description: 'The Sub-account, by id or exact name, or "all" for a read across every one; needed when this connection covers several.' };

const APPROVAL_ID_PROPERTY = { type: 'string', description: 'The approval_id an earlier call answered, once a person has decided.' };
const ACTION_PROPERTY = { type: 'string', description: 'The action, by the name actions_search gives (such as "contacts_merge_apply").' };
const INPUT_PROPERTY = { type: 'object', description: 'The action\'s input. actions_search with detail "full" gives its schema.' };

function annotationsOf(tool: AnyTool): McpToolDefinition['annotations'] {
  const writes = changes(tool);
  return {
    title: tool.title,
    readOnlyHint: !writes,
    destructiveHint: writes && (tool.actionClass === 'irreversible' || deletes(tool.name)),
    idempotentHint: !writes,
    openWorldHint: false,
  };
}

export function mcpToolDefinition(tool: AnyTool, options: { placing?: boolean; isTool?: (name: string) => boolean } = {}): McpToolDefinition {
  const writes = changes(tool);
  const places = options.placing === true && tool.scope !== 'account';
  const extra = { ...(writes ? { operation_id: OPERATION_ID_PROPERTY } : {}), ...(pagesCsv(tool) ? { csv_offset: CSV_OFFSET_PROPERTY } : {}), ...(places ? { sub_account: SUB_ACCOUNT_PROPERTY } : {}) };
  const notes = tool.sensitive !== false ? ['A person may need to approve it first.'] : [];
  if (pagesCsv(tool)) notes.push('For large files, follow csv_page.next_offset.', CSV_EXPIRY);
  const isTool = options.isTool ?? (() => false);
  return {
    name: mcpName(tool.name),
    title: tool.title,
    description: toolDescription(mcpNamesIn(tool.description, isTool), notes),
    inputSchema: mcpNamesInSchema(fitSchema(assistantSchema(tool), extra), isTool),
    annotations: annotationsOf(tool),
  };
}

const CSV_LEAN_PAGES = `CSV answers over 24,000 JSON characters return a slice and csv_page.next_offset. Pass this as csv_offset with the same input, operation_id and approval_id. ${CSV_EXPIRY}`;
const CSV_OFFSET_PROPERTY = { type: 'integer', minimum: 0, description: 'Continue a completed CSV export at csv_page.next_offset, with the same input, operation_id and approval_id.' };

function csvOffset(tool: AnyTool, args: Record<string, unknown>): number | undefined | ToolErrorBody {
  const offset = args['csv_offset'];
  if (offset === undefined) return undefined;
  if (!pagesCsv(tool) || typeof offset !== 'number' || !Number.isSafeInteger(offset) || offset < 0 || typeof args['operation_id'] !== 'string') {
    return { code: 'invalid_input', message: 'A CSV continuation needs the original operation_id and a nonnegative integer csv_offset from its export.' };
  }
  return offset;
}

const READ_ONLY = { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false } as const;

export const DISCOVERY_TOOLS: readonly McpToolDefinition[] = [
  {
    name: 'actions_search',
    title: 'Search actions',
    description:
      'Use this to find an action the listed tools don\'t cover, by what it does, such as "merge two contacts" or "refund a payment". Each result gives the name to pass to actions_run_read or actions_run_write and its parameters; detail "full" with names gives their whole input schemas.',
    inputSchema: {
      type: 'object',
      properties: {
        query: { type: 'string', description: 'Words for what you want to do, such as "add a note".' },
        kind: { type: 'string', enum: ['read', 'write', 'any'], description: 'Only reads, only changes, or any (the default).' },
        limit: { type: 'integer', minimum: 1, maximum: 50, description: 'At most this many results (default 10).' },
        detail: { type: 'string', enum: ['summary', 'full'], description: 'full gives each action\'s whole input schema.' },
        names: { type: 'array', items: { type: 'string' }, maxItems: 10, description: 'With detail "full": the actions to describe, by name.' },
      },
    },
    annotations: { title: 'Search actions', ...READ_ONLY },
  },
  {
    name: 'actions_run_read',
    title: 'Run a read action',
    description:
      'Use this to run an action that only reads, by the name actions_search gives, with its input. An action that changes data is refused here: use actions_run_write.',
    inputSchema: {
      type: 'object',
      properties: { action: ACTION_PROPERTY, input: INPUT_PROPERTY, sub_account: SUB_ACCOUNT_PROPERTY },
      required: ['action'],
    },
    annotations: { title: 'Run a read action', ...READ_ONLY },
  },
  {
    name: 'actions_run_write',
    title: 'Run an action that changes data',
    description:
      `Use this to run an action that changes data (creates, updates, sends or deletes), by the name actions_search gives, with its input. If a person must approve it, call again with the approval_id once they decide. ${CSV_LEAN_PAGES}`,
    inputSchema: {
      type: 'object',
      properties: { action: ACTION_PROPERTY, input: INPUT_PROPERTY, sub_account: SUB_ACCOUNT_PROPERTY, operation_id: OPERATION_ID_PROPERTY, approval_id: APPROVAL_ID_PROPERTY, csv_offset: CSV_OFFSET_PROPERTY },
      required: ['action'],
    },
    annotations: { title: 'Run an action that changes data', readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: false },
  },
];

export function mcpToolList(runtime: Runtime, kind?: PrincipalKind, options: { placing?: boolean; may?: ReadonlySet<string>; surface?: McpSurface } = {}): McpToolDefinition[] {
  const listed = options.surface === 'chatgpt' ? onChatgpt : (tool: AnyTool): boolean => tool.mcp?.core === true;
  const core = runtime.registry.tools
    .filter((tool) => listed(tool) && (kind === undefined || offeredTo(tool, kind, 'mcp')) && (options.may === undefined || options.may.has(tool.name)))
    .map((tool) => mcpToolDefinition(tool, { ...(options.placing === undefined ? {} : { placing: options.placing }), isTool: (name) => runtime.registry.get(name) !== undefined }));
  return [...core, ...(options.surface === 'chatgpt' ? [] : DISCOVERY_TOOLS)].sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
}

export interface McpOptions {
  runtime: Runtime;
  authenticate: Authenticate;
  serverName?: string;
  codeMode?: ScriptRunner;
}

export type McpSurface = 'code' | 'lean' | 'chatgpt';

export const DEFAULT_MCP_SURFACE: McpSurface = 'code';

export function mcpSurfaceOf(request: Request, codeMode: boolean): McpSurface {
  const asked = new URL(request.url).searchParams.get('tools');
  if (asked === 'chatgpt') return 'chatgpt';
  if (!codeMode) return 'lean';
  return asked === 'lean' || asked === 'code' ? asked : DEFAULT_MCP_SURFACE;
}

interface JsonRpcRequest {
  jsonrpc: '2.0';
  id?: string | number | null;
  method: string;
  params?: Record<string, unknown>;
}

interface McpCallResult {
  content: { type: 'text'; text: string }[];
  structuredContent?: Record<string, unknown>;
  isError: boolean;
  _meta?: Record<string, unknown>;
}

interface Place {
  id: string;
  name: string;
}

const NOT_PLACED = 'Not found. clients_list lists the Sub-accounts you may use.';

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const CHOICES_SHOWN = 50;

const sameName = (a: string, b: string): boolean => a.trim().replace(/\s+/g, ' ').toLowerCase() === b.trim().replace(/\s+/g, ' ').toLowerCase();
const isObject = (value: unknown): value is Record<string, unknown> => value !== null && typeof value === 'object' && !Array.isArray(value);

function listed(choices: readonly Place[], count: number): string {
  if (choices.length === 0) return '';
  const more = count > choices.length ? `, and ${count - choices.length} more (clients_list with q finds one)` : '';
  return `${choices.map((choice) => `${choice.name} (${choice.id})`).join(', ')}${more}`;
}

function nextStep(error: ToolErrorBody): string | undefined {
  switch (error.code) {
    case 'not_found':
      return 'Search or list first and use the ids the results give; session_get says which Sub-accounts this connection covers.';
    case 'invalid_input':
      return error.fields?.length ? 'Fix the fields named and call again.' : undefined;
    case 'forbidden':
    case 'closed_to_surface':
      return 'This connection may not do this: tell the user, who can do it in the app or give the connection more access.';
    case 'approval_required':
      return 'Tell the user a person must approve this, then call again with the same input and the approval_id once they decide.';
    case 'unknown_tool':
      return 'Call actions_search to find the action by what it does.';
    case 'quota_exceeded':
      return `Wait ${error.retryAfterSeconds ?? 'a few'} seconds, then try again.`;
    case 'operation_in_progress':
      return error.stoppedOutside ? 'Ask the user to check whether it happened before trying again.' : 'Wait a moment, then call again with the same operation_id.';
    case 'operation_conflict':
      return 'Send a new operation_id for a different change.';
    case 'internal':
      return 'Something failed on the server: try again shortly, and tell the user if it keeps failing.';
    default:
      return undefined;
  }
}

export function createMcpHandler(options: McpOptions): (request: Request) => Promise<Response> {
  const { runtime, authenticate } = options;
  const registry = runtime.registry;
  const isTool = (name: string): boolean => registry.get(name) !== undefined;
  let index: Map<string, AnyTool> | undefined;
  const find = (name: string): AnyTool | undefined => {
    index ??= new Map(registry.tools.map((tool) => [mcpName(tool.name), tool]));
    return registry.get(name) ?? index.get(name);
  };

  async function unknownAction(name: string, signedIn: Authenticated): Promise<ToolErrorBody> {
    const kind = signedIn.tenant.principal.kind;
    const guess = name.includes('.') ? name : name.replaceAll('_', '.');
    const near = registry.closest(guess, 20, kind);
    const may = await mayCallHere(signedIn, near);
    const suggestions = near
      .filter((candidate) => {
        const tool = registry.get(candidate);
        return tool !== undefined && (may === null ? offeredTo(tool, kind, 'mcp') : may.has(candidate));
      })
      .slice(0, 3)
      .map(mcpName);
    return { code: 'unknown_tool', message: `There is no action named "${name}".${suggestions.length > 0 ? ` Closest: ${suggestions.join(', ')}.` : ''}`, suggestions };
  }

  async function readAs(tenant: Authenticated['tenant'], name: string, input: Record<string, unknown>): Promise<Record<string, unknown> | null> {
    if (registry.get(name) === undefined) return null;
    const done = await runtime.run(name, input, { tenant, surface: 'mcp' });
    return done.ok && isObject(done.data) ? done.data : null;
  }

  async function walletNext(error: ToolErrorBody, tenant: Authenticated['tenant'], surface: McpSurface): Promise<ToolErrorBody> {
    if (error.code !== 'quota_exceeded' || error.retryAfterSeconds !== undefined || error.next !== undefined || !toppingUpFixes(error.message)) return error;
    if (surface === 'chatgpt') return { ...error, next: 'Nothing was done. Tell the user it did not happen and why.' };
    const theme = await readAs(tenant, 'brands.theme.get', {});
    const host = typeof theme?.['appHost'] === 'string' ? theme['appHost'] : '';
    const client = walletReasonIn(error.message) === 'client_wallet_empty' ? (tenant.subAccountId ?? null) : null;
    const page = client === null ? walletTopUpPage(null) : fixPage(client, 'wallet?topUp=1&clientWallet=true');
    return { ...error, next: `Nothing was done or charged. Tell the user to top up the Wallet${host === '' ? ' in the app' : ` at ${appLink(host, page)}`}, or to ask whoever manages billing, then call again.` };
  }

  async function nameOf(auth: Authenticated, subAccountId: string): Promise<string | undefined> {
    const data = await readAs({ ...auth.tenant, subAccountId }, 'clients.get', { id: subAccountId });
    return typeof data?.['name'] === 'string' ? data['name'] : undefined;
  }

  async function choicesOf(auth: Authenticated, q?: string): Promise<{ choices: Place[]; count: number }> {
    const { brandId } = auth.tenant;
    const data = await readAs({ ...auth.tenant, subAccountId: null }, 'clients.list', {
      limit: q === undefined ? CHOICES_SHOWN : 200,
      ...(q === undefined ? {} : { q }),
      ...(brandId === undefined ? {} : { brandId }),
    });
    const clients = Array.isArray(data?.['clients']) ? (data['clients'] as unknown[]) : [];
    const choices = clients.filter(isObject).flatMap((c) => (typeof c['id'] === 'string' && typeof c['name'] === 'string' ? [{ id: c['id'], name: c['name'] }] : []));
    return { choices, count: typeof data?.['count'] === 'number' ? data['count'] : choices.length };
  }

  async function notPlaced(auth: Authenticated): Promise<McpCallResult> {
    const { choices, count } = await choicesOf(auth);
    const message = choices.length === 0 ? NOT_PLACED : `${NOT_PLACED.slice(0, -1)}: ${listed(choices, count)}. Pass one as sub_account, by its id or exact name.`;
    return errorResult({ code: 'not_found', message }, { choices }, choices.length === 0 ? 'Call session_get to see the Sub-accounts this connection covers.' : null);
  }

  async function placed(auth: Authenticated, named: unknown, tool: Pick<AnyTool, 'name' | 'scope' | 'actionClass'>): Promise<{ auth: Authenticated; place: { id: string; name?: string } | null; named: boolean } | McpCallResult> {
    const assistant = auth.tenant.principal.kind === 'connected-assistant';
    const own = auth.tenant.subAccountId;
    const here = (id: string, name?: string) => (tool.scope === 'account' ? null : name === undefined ? { id } : { id, name });
    if (named === undefined || named === null || (typeof named === 'string' && named.trim() === '')) {
      if (assistant && own === null && tool.scope === 'sub-account') {
        const { choices, count } = await choicesOf(auth);
        const which = choices.length === 0 ? ' (clients_list lists them)' : `: ${listed(choices, count)}`;
        const across = tool.actionClass !== 'read' ? '' : ', or "all" to read across every one';
        return errorResult(
          { code: 'invalid_input', message: `${mcpName(tool.name)} runs in a Sub-account, and this connection covers several. Pass sub_account, the id or exact name of one of them${which}${across}. clients_list lists them all.` },
          { choices },
        );
      }
      return { auth, place: own === null ? null : here(own), named: false };
    }
    if (typeof named !== 'string') return errorResult({ code: 'invalid_input', message: 'sub_account is a Sub-account\'s id or exact name, as session_get or clients_list gives it.' });
    const wanted = named.trim();
    if (own !== null) {
      const name = await nameOf(auth, own);
      if (wanted.toLowerCase() === own.toLowerCase() || (name !== undefined && sameName(wanted, name))) return { auth, place: here(own, name), named: true };
      return errorResult({ code: 'invalid_input', message: `This connection works in one Sub-account only, ${name === undefined ? own : `${name} (${own})`}: leave sub_account out.` });
    }
    if (tool.scope === 'account') return { auth, place: null, named: true };
    let id = wanted.toLowerCase();
    let name: string | undefined;
    if (!UUID.test(wanted)) {
      if (!assistant) return notPlaced(auth);
      const matching = (await choicesOf(auth, wanted)).choices.filter((choice) => sameName(choice.name, wanted));
      const [only] = matching;
      if (only === undefined) return notPlaced(auth);
      if (matching.length > 1) return errorResult({ code: 'invalid_input', message: `Several Sub-accounts are named "${wanted}": pass sub_account as one of their ids: ${listed(matching, matching.length)}.` }, { choices: matching });
      id = only.id;
      name = only.name;
    }
    const may = assistant && authenticate.subAccount !== undefined && (await authenticate.subAccount(auth.tenant, id));
    if (!may) return notPlaced(auth);
    return { auth: { ...auth, tenant: { ...auth.tenant, subAccountId: id } }, place: here(id, name), named: true };
  }

  function withLimit(tool: AnyTool, input: unknown): unknown {
    if (tool.actionClass !== 'read' || !isObject(input) || input['limit'] !== undefined) return input;
    const field = (tool.input.shape as Record<string, z.ZodType | undefined>)['limit'];
    return field !== undefined && field.safeParse(DEFAULT_LIMIT).success ? { ...input, limit: DEFAULT_LIMIT } : input;
  }

  async function runEverywhere(signedIn: Authenticated, tool: AnyTool, input: unknown): Promise<McpCallResult> {
    if (changes(tool)) return errorResult({ code: 'invalid_input', message: `sub_account "all" reads across every Sub-account; ${mcpName(tool.name)} changes data, so name the one it acts in.`, fields: [{ path: 'sub_account', message: 'Name one Sub-account for a change.' }] });
    const { choices, count } = await choicesOf(signedIn);
    const found: Record<string, unknown>[] = [];
    for (const place of choices) {
      if (authenticate.subAccount === undefined || !(await authenticate.subAccount(signedIn.tenant, place.id))) continue;
      const done = await runtime.run(tool.name, withLimit(tool, input), { tenant: { ...signedIn.tenant, subAccountId: place.id }, surface: 'mcp' });
      if (!done.ok) {
        if (done.error.code === 'invalid_input') return errorResult(done.error);
        continue;
      }
      const shown = withoutNulls(done.data ?? {});
      const own = isObject(shown) ? (LISTS.test(tool.name) ? (clipListTexts(shown) as Record<string, unknown>) : shown) : { result: shown };
      const lists = Object.values(own).filter(Array.isArray);
      if (lists.length > 0 && lists.every((list) => list.length === 0)) continue;
      found.push({ sub_account: place, ...own });
    }
    const more = count > choices.length ? { note: `Read in the first ${choices.length} of ${count} Sub-accounts; name one with sub_account for the rest.` } : {};
    const data = fitResult({ searched: choices.length, sub_accounts: found, ...more });
    const summary = `${found.length} of ${choices.length} Sub-accounts have something.${typeof data['note'] === 'string' ? ` ${data['note']}` : ''}`;
    return { content: [{ type: 'text', text: `${summary}\n${JSON.stringify(data)}` }], structuredContent: data, isError: false };
  }

  async function runTool(signedIn: Authenticated, tool: AnyTool, input: unknown, args: Record<string, unknown>, surface: McpSurface = DEFAULT_MCP_SURFACE): Promise<McpCallResult> {
    const offset = csvOffset(tool, args);
    if (typeof offset === 'object') return errorResult(offset);
    const all = typeof args['sub_account'] === 'string' && args['sub_account'].trim().toLowerCase() === 'all';
    if (all && placingOf(signedIn) && tool.scope === 'sub-account') return runEverywhere(signedIn, tool, input);
    const where = await placed(signedIn, args['sub_account'], tool);
    if ('isError' in where) return where;
    const auth = tool.listsPlaces === true ? { ...where.auth, tenant: { ...where.auth.tenant, subAccountId: null } } : where.auth;
    const done = await runtime.run(tool.name, withLimit(tool, input), {
      tenant: auth.tenant,
      surface: 'mcp',
      operationId: args['operation_id'],
      ...(offset === undefined ? {} : { readExportPage: true }),
      approvalId: typeof args['approval_id'] === 'string' ? args['approval_id'] : undefined,
    });
    if (!done.ok) {
      if (where.named && where.place !== null && done.error.code === 'not_found' && done.error.message === 'Not found.' && (await nameOf(auth, where.place.id)) === undefined) return notPlaced(signedIn);
      return errorResult(await walletNext(done.error, auth.tenant, surface));
    }
    const place = where.place === null ? null : { id: where.place.id, name: where.place.name ?? (await nameOf(auth, where.place.id)) };
    return fromCallResult(done, place, LISTS.test(tool.name), pagesCsv(tool), offset);
  }

  async function runForScript(signedIn: Authenticated, tool: AnyTool, input: unknown, args: Parameters<ScriptHost['run']>[2]): Promise<CallResult> {
    const offset = csvOffset(tool, args);
    if (typeof offset === 'object') return { ok: false, error: offset };
    const where = await placed(signedIn, args.sub_account, tool);
    if ('isError' in where) return { ok: false, error: refusalOf(where) };
    const auth = tool.listsPlaces === true ? { ...where.auth, tenant: { ...where.auth.tenant, subAccountId: null } } : where.auth;
    const done = await runtime.run(tool.name, input, { tenant: auth.tenant, surface: 'mcp', operationId: args.operation_id, approvalId: args.approval_id, ...(offset === undefined ? {} : { readExportPage: true }) });
    if (!done.ok && where.named && where.place !== null && done.error.code === 'not_found' && done.error.message === 'Not found.' && (await nameOf(auth, where.place.id)) === undefined) {
      return { ok: false, error: refusalOf(await notPlaced(signedIn)) };
    }
    if (!done.ok) {
      const told = await walletNext(done.error, auth.tenant, 'code');
      return { ...done, error: told.next === undefined ? told : { ...told, message: `${told.message} ${told.next}` } };
    }
    if (done.ok && done.operation && pagesCsv(tool) && isObject(done.data) && (args.csv_page === true || offset !== undefined)) {
      const page = csvPage(done.data, done.operation.id, offset, RESULT_CHARS - 4_000);
      return 'error' in page ? { ok: false, error: page.error } : { ...done, data: page.data };
    }
    return done;
  }

  function scriptHost(signedIn: Authenticated): ScriptHost {
    const kind = signedIn.tenant.principal.kind;
    return {
      find: (name) => {
        const tool = find(name);
        return tool !== undefined && !hiddenFrom(tool, kind) ? tool : undefined;
      },
      unknown: (name) => unknownAction(name, signedIn),
      run: (tool, input, args) => runForScript(signedIn, tool, input, args),
    };
  }

  async function searchCatalogue(runner: ScriptRunner, args: Record<string, unknown>, signedIn: Authenticated): Promise<McpCallResult> {
    const code = codeOf(args['code']);
    if (typeof code !== 'string') return errorResult(code);
    const offered = offeredList(signedIn.tenant.principal.kind);
    const names = offered.map((tool) => tool.name);
    let where = signedIn;
    let may: ReadonlySet<string> | null;
    if (args['sub_account'] !== undefined && args['sub_account'] !== null && placingOf(signedIn)) {
      const chosen = await placed(signedIn, args['sub_account'], SEARCHING);
      if ('isError' in chosen) return chosen;
      where = chosen.auth;
      may = await runtime.callable(where.tenant, 'mcp', names);
      if (may.size === 0 && chosen.place !== null && (await nameOf(where, chosen.place.id)) === undefined) return notPlaced(signedIn);
    } else {
      may = await mayCallHere(signedIn, names);
    }
    return scriptResult(await runSearch(code, offered, may, runner, runTenant(where.tenant)));
  }

  const offeredLists = new Map<PrincipalKind, readonly AnyTool[]>();
  function offeredList(kind: PrincipalKind): readonly AnyTool[] {
    let offered = offeredLists.get(kind);
    if (offered === undefined) offeredLists.set(kind, (offered = registry.tools.filter((tool) => offeredTo(tool, kind, 'mcp'))));
    return offered;
  }

  const runGate = createRunGate();

  async function inRunPlace(signedIn: Authenticated, work: () => Promise<McpCallResult>): Promise<McpCallResult> {
    const { principal, accountId } = signedIn.tenant;
    const release = await runGate.take(`${principal.kind} ${principal.id}`, accountId);
    if (typeof release !== 'function') return errorResult(release);
    try {
      return await work();
    } finally {
      release();
    }
  }

  const placingOf = (who: Authenticated): boolean => who.tenant.principal.kind === 'connected-assistant' && who.tenant.subAccountId === null;

  async function mayCallHere(who: Authenticated, names: readonly string[]): Promise<ReadonlySet<string> | null> {
    return placingOf(who) ? null : runtime.callable(who.tenant, 'mcp', names);
  }

  async function searchActions(args: Record<string, unknown>, signedIn: Authenticated): Promise<McpCallResult> {
    const kind = signedIn.tenant.principal.kind;
    const full = args['detail'] === 'full';
    const names = Array.isArray(args['names']) ? args['names'].filter((name): name is string => typeof name === 'string') : [];
    if (full && names.length > 0) {
      const tools = names.slice(0, 10).map((name) => ({ name, tool: find(name.trim()) }));
      const known = (tool: AnyTool | undefined): tool is AnyTool => tool !== undefined && !hiddenFrom(tool, kind);
      const actions = tools.flatMap(({ tool }) => (known(tool) ? [fullAction(tool, isTool)] : []));
      const unknown = tools.filter(({ tool }) => !known(tool)).map(({ name }) => name);
      if (actions.length === 0) return errorResult(await unknownAction(unknown[0] ?? '', signedIn));
      return okResult({ actions, ...(unknown.length > 0 ? { unknown, note: `No action is named ${unknown.map((name) => `"${name}"`).join(', ')}: search by words to find one.` } : {}) });
    }
    const query = typeof args['query'] === 'string' ? args['query'] : '';
    if (query.trim() === '') return errorResult({ code: 'invalid_input', message: 'Pass query, words for what you want to do (such as "add a note"); or names with detail "full" to read those actions\' schemas.' });
    const want = args['kind'] === 'read' || args['kind'] === 'write' ? args['kind'] : 'any';
    const asked = typeof args['limit'] === 'number' && Number.isFinite(args['limit']) ? Math.trunc(args['limit']) : 10;
    const ranked = searchTools(
      registry.tools.filter((tool) => offeredTo(tool, kind, 'mcp') && (want === 'any' || (want === 'write') === changes(tool))),
      query,
      50,
    );
    const may = await mayCallHere(signedIn, ranked.map((tool) => tool.name));
    const found = ranked.filter((tool) => may === null || may.has(tool.name)).slice(0, Math.min(Math.max(asked, 1), 50));
    if (found.length === 0) return okResult({ actions: [], note: 'No action you may run matches those words: try other words, or fewer of them.' });
    return okResult({ actions: found.map((tool) => (full ? fullAction(tool, isTool) : actionSummary(tool, isTool))) });
  }

  async function callTool(name: string, sent: Record<string, unknown>, signedIn: Authenticated, surface: McpSurface): Promise<McpCallResult> {
    const kind = signedIn.tenant.principal.kind;
    const { sub_account_id: before, ...args } = sent;
    if (before !== undefined && args['sub_account'] === undefined) args['sub_account'] = before;
    const scripts = options.codeMode;
    if (surface === 'chatgpt') {
      const tool = find(name);
      if (!tool || hiddenFrom(tool, kind) || !onChatgpt(tool)) return errorResult(await unknownAction(name, signedIn));
      const { operation_id: operationId, approval_id: approvalId, sub_account: subAccount, csv_offset: csvOffset, ...input } = args;
      return runTool(signedIn, tool, input, { operation_id: operationId, approval_id: approvalId, sub_account: subAccount, csv_offset: csvOffset }, surface);
    }
    if (scripts !== undefined && name === 'search') return inRunPlace(signedIn, () => searchCatalogue(scripts, args, signedIn));
    if (scripts !== undefined && name === 'execute') return inRunPlace(signedIn, async () => scriptResult(await runScript(args, scriptHost(signedIn), scripts, runTenant(signedIn.tenant))));
    if (name === 'actions_search') return searchActions(args, signedIn);
    if (name === 'actions_run_read' || name === 'actions_run_write') {
      const wanted = typeof args['action'] === 'string' ? args['action'].trim() : '';
      if (wanted === '') return errorResult({ code: 'invalid_input', message: `${name} takes action, an action's name as actions_search gives it, and its input.` });
      const tool = find(wanted);
      if (!tool || hiddenFrom(tool, kind)) return errorResult(await unknownAction(wanted, signedIn));
      const writes = changes(tool);
      if (name === 'actions_run_read' && writes) return errorResult({ code: 'invalid_input', message: `${mcpName(tool.name)} changes data: call actions_run_write with the same action and input.` });
      if (name === 'actions_run_write' && !writes) return errorResult({ code: 'invalid_input', message: `${mcpName(tool.name)} only reads: call actions_run_read with the same action and input.` });
      return runTool(signedIn, tool, inputOf(args['input']), args);
    }
    const tool = find(name);
    if (!tool || hiddenFrom(tool, kind)) return errorResult(await unknownAction(name, signedIn));
    if (tool.mcp?.core !== true) {
      const run = changes(tool) ? 'actions_run_write' : 'actions_run_read';
      return errorResult({ code: 'unknown_tool', message: `${mcpName(tool.name)} is not offered as a tool of its own: call ${run} with action "${mcpName(tool.name)}".`, suggestions: [run] }, {}, null);
    }
    const { operation_id: operationId, approval_id: approvalId, sub_account: subAccount, csv_offset: csvOffset, ...input } = args;
    return runTool(signedIn, tool, input, { operation_id: operationId, approval_id: approvalId, sub_account: subAccount, csv_offset: csvOffset });
  }

  return async (request) => {
    if (request.method !== 'POST') return new Response(null, { status: 405, headers: { Allow: 'POST' } });
    const auth = await authenticate(request);
    if (auth === null || !('tenant' in auth)) {
      const host = new URL(request.url).host;
      return Response.json(
        { error: auth === null ? { code: 'unauthenticated', message: 'Sign in again.' } : keyEnded(auth.keyEnded) },
        { status: 401, headers: { 'WWW-Authenticate': `Bearer resource_metadata="https://${host}/.well-known/oauth-protected-resource/mcp"` } },
      );
    }
    let message: JsonRpcRequest;
    try {
      message = (await request.json()) as JsonRpcRequest;
    } catch {
      return rpcError(null, -32700, 'Parse error');
    }
    if (typeof message !== 'object' || message === null || message.jsonrpc !== '2.0' || typeof message.method !== 'string') {
      return rpcError(null, -32600, 'Invalid request');
    }
    if (message.id === undefined) return new Response(null, { status: 202 });
    const id = message.id;
    const params = message.params ?? {};
    const meta = isObject(params['_meta']) ? params['_meta'] : {};
    const version = meta[META_VERSION];
    const modern = typeof version === 'string';
    if (modern && !MCP_PROTOCOL_VERSIONS.includes(version)) {
      return rpcError(id, -32022, 'Unsupported protocol version', { supported: MCP_PROTOCOL_VERSIONS, requested: version }, 400);
    }
    if (modern) {
      const mismatch = headerMismatch(request, message.method, params, version);
      if (mismatch !== null) return rpcError(id, -32020, mismatch, undefined, 400);
    }
    const serverInfo = { name: options.serverName ?? 'madops', version: '0.1.0' };
    const surface = mcpSurfaceOf(request, options.codeMode !== undefined);
    const instructions = surface === 'code' ? CODE_MODE_INSTRUCTIONS : surface === 'chatgpt' ? CHATGPT_INSTRUCTIONS : MCP_INSTRUCTIONS;
    const answer = (result: Record<string, unknown>, cache?: { ttlMs: number }): Response =>
      rpcResult(id, modern ? { resultType: 'complete', ...result, ...(cache ? { ...cache, cacheScope: 'private' } : {}), _meta: { ...(isObject(result['_meta']) ? result['_meta'] : {}), [META_SERVER]: serverInfo } } : result);
    switch (message.method) {
      case 'server/discover':
        return answer({ supportedVersions: MCP_PROTOCOL_VERSIONS, capabilities: { tools: {} }, instructions }, { ttlMs: 3_600_000 });
      case 'initialize': {
        const asked = params['protocolVersion'];
        return rpcResult(id, {
          protocolVersion: typeof asked === 'string' && MCP_PROTOCOL_VERSIONS.includes(asked) ? asked : MCP_PROTOCOL_VERSION,
          capabilities: { tools: { listChanged: false } },
          serverInfo,
          instructions,
        });
      }
      case 'ping':
        return answer({});
      case 'tools/list': {
        const placing = placingOf(auth);
        const may = await mayCallHere(auth, runtime.registry.tools.filter((tool) => (surface === 'chatgpt' ? onChatgpt(tool) : tool.mcp?.core === true)).map((tool) => tool.name));
        if (surface === 'code') {
          const core = runtime.registry.tools.filter((tool) => tool.mcp?.core === true && offeredTo(tool, auth.tenant.principal.kind, 'mcp') && (may === null || may.has(tool.name)));
          return answer({ tools: codeModeTools(core.map((tool) => `${scriptPath(tool.name)}()`).sort()) }, { ttlMs: 300_000 });
        }
        return answer({ tools: mcpToolList(runtime, auth.tenant.principal.kind, { placing, surface, ...(may === null ? {} : { may }) }) }, { ttlMs: 300_000 });
      }
      case 'tools/call': {
        const name = params['name'];
        if (typeof name !== 'string') return rpcError(id, -32602, 'tools/call needs a tool name');
        const args = (params['arguments'] ?? {}) as Record<string, unknown>;
        const meta = params['_meta'];
        const keys = [...Object.keys(params), ...(meta !== null && typeof meta === 'object' ? Object.keys(meta) : []), ...Object.keys(args)];
        if (keys.some(namesPartOf)) return answer({ ...errorResult({ code: 'invalid_input', message: PART_OF_REFUSED }) });
        const result = await callTool(name, args, auth, surface);
        const scripted = options.codeMode !== undefined && (name === 'search' || name === 'execute');
        return answer({ ...(result.isError && !scripted ? namedForModels(result, isTool) : result) });
      }
      default:
        return rpcError(id, -32601, `Method not found: ${message.method}`, undefined, modern ? 404 : 200);
    }
  };
}

function inputOf(input: unknown): unknown {
  if (input === undefined || input === null) return {};
  if (typeof input !== 'string') return input;
  try {
    const parsed = JSON.parse(input) as unknown;
    return isObject(parsed) ? parsed : input;
  } catch {
    return input;
  }
}

function actionSummary(tool: AnyTool, isTool: (name: string) => boolean): Record<string, unknown> {
  return {
    name: mcpName(tool.name),
    title: tool.title,
    purpose: shortText(mcpNamesIn(tool.description, isTool), 1, 200),
    kind: changes(tool) ? 'write' : 'read',
    params: paramSummary(compactSchema(assistantSchema(tool))),
  };
}

function fullAction(tool: AnyTool, isTool: (name: string) => boolean): Record<string, unknown> {
  return {
    name: mcpName(tool.name),
    title: tool.title,
    description: [mcpNamesIn(tool.description, isTool), ...(pagesCsv(tool) ? [CSV_LEAN_PAGES] : [])].join(' '),
    kind: changes(tool) ? 'write' : 'read',
    runsIn: tool.scope === 'account' ? 'the Account' : tool.scope === 'sub-account' ? 'a Sub-account' : 'a Sub-account or the Account',
    needsApproval: tool.sensitive === false ? false : 'sometimes',
    ...alsoNeeds(tool),
    inputSchema: mcpNamesInSchema(compactSchema(assistantSchema(tool), 0, Number.POSITIVE_INFINITY), isTool),
  };
}

function assistantSchema(tool: AnyTool): JsonSchema {
  return withoutInternal(withoutFields(inputJsonSchema(tool), platformFieldsOf(tool.input)), tool.input);
}

export function describeTool(tool: AnyTool): Record<string, unknown> {
  const definition = mcpToolDefinition(tool);
  return {
    name: definition.name,
    title: tool.title,
    description: tool.description,
    inputSchema: compactSchema(inputJsonSchema(tool), 0, Number.POSITIVE_INFINITY),
    outputSchema: outputJsonSchema(tool),
    actionClass: tool.actionClass,
    changes: changes(tool),
    sensitive: tool.sensitive === false ? false : tool.sensitive.kind,
    spends: tool.spends !== false,
    permission: tool.permission,
    ...alsoNeeds(tool),
    principals: tool.principals,
  };
}

function fromCallResult(result: Extract<CallResult, { ok: true }>, place: { id: string; name?: string | undefined } | null, list = false, csvExport = false, offset?: number): McpCallResult {
  const shown = withoutNulls(result.data ?? {});
  const own = list ? clipListTexts(shown) : shown;
  const where = place === null ? null : place.name === undefined ? { id: place.id } : { id: place.id, name: place.name };
  const envelope: Record<string, unknown> = { ...(where === null ? {} : { sub_account: where }), ...(isObject(own) ? own : { result: own }) };
  const page = csvExport && result.operation ? csvPage(envelope, result.operation.id, offset) : { data: fitResult(envelope) };
  if ('error' in page) return errorResult(page.error);
  const data = page.data;
  const summary = summaryOf(data, where);
  const lines = [summary, JSON.stringify(data), ...(result.operation?.note ? [result.operation.note] : [])].filter((line) => line !== '');
  return {
    content: [{ type: 'text', text: lines.join('\n') }],
    structuredContent: data,
    isError: false,
    ...(result.operation ? { _meta: { operation: result.operation } } : {}),
  };
}

const SEARCHING: Pick<AnyTool, 'name' | 'scope' | 'actionClass'> = { name: 'search', scope: 'sub-account', actionClass: 'read' };

function refusalOf(result: McpCallResult): ToolErrorBody {
  const error = result.structuredContent?.['error'];
  const text = result.content.map((part) => part.text).join(' ');
  return isObject(error) && typeof error['code'] === 'string' ? { ...(error as unknown as ToolErrorBody), message: typeof error['message'] === 'string' ? error['message'] : text } : { code: 'invalid_input', message: text };
}

function scriptResult(answer: ScriptAnswer): McpCallResult {
  return { content: [{ type: 'text', text: `${answer.summary}\n${JSON.stringify(answer.data)}` }], structuredContent: answer.data, isError: answer.isError };
}

function okResult(data: Record<string, unknown>): McpCallResult {
  return { content: [{ type: 'text', text: JSON.stringify(data) }], structuredContent: data, isError: false };
}

function errorResult(error: ToolErrorBody, extra: Record<string, unknown> = {}, next: string | null = error.next ?? nextStep(error) ?? null): McpCallResult {
  const text = [error.message];
  const fields = fieldsInWords(error);
  if (fields !== null) text.push(fields.endsWith('.') ? fields : `${fields}.`);
  if (error.approval) {
    text.push(`Approval id: ${error.approval.id}. Ask a person to decide${error.approval.url ? ` at ${error.approval.url}` : ''}, then call again with this approval_id.`);
  }
  if (next !== null && !error.approval) text.push(next);
  return { content: [{ type: 'text', text: text.join(' ') }], structuredContent: { error, ...(next === null ? {} : { next_step: next }), ...extra }, isError: true };
}

function namedForModels(result: McpCallResult, isTool: (name: string) => boolean): McpCallResult {
  const content = result.content.map((part) => ({ ...part, text: mcpNamesIn(part.text, isTool) }));
  const structured = result.structuredContent ?? {};
  const next = structured['next_step'];
  return { ...result, content, ...(typeof next === 'string' ? { structuredContent: { ...structured, next_step: mcpNamesIn(next, isTool) } } : {}) };
}

const META_VERSION = 'io.modelcontextprotocol/protocolVersion';
const META_SERVER = 'io.modelcontextprotocol/serverInfo';

function headerValue(value: string): string {
  const sentinel = /^=\?base64\?(.*)\?=$/.exec(value);
  return sentinel?.[1] === undefined ? value : Buffer.from(sentinel[1], 'base64').toString('utf8');
}

function headerMismatch(request: Request, method: string, params: Record<string, unknown>, version: string): string | null {
  const said = request.headers.get('mcp-protocol-version');
  if (said !== null && said !== version) return `Header mismatch: MCP-Protocol-Version ${said} does not match the request's ${version}.`;
  const verb = request.headers.get('mcp-method');
  if (verb !== null && verb !== method) return `Header mismatch: Mcp-Method ${verb} does not match the request's ${method}.`;
  const named = request.headers.get('mcp-name');
  const name = params['name'] ?? params['uri'];
  if (named !== null && typeof name === 'string' && headerValue(named) !== name) return `Header mismatch: Mcp-Name does not match the request's ${name}.`;
  return null;
}

function rpcResult(id: string | number | null, result: unknown): Response {
  return Response.json({ jsonrpc: '2.0', id, result });
}

function rpcError(id: string | number | null, code: number, message: string, data?: unknown, status = 200): Response {
  return Response.json({ jsonrpc: '2.0', id, error: { code, message, ...(data === undefined ? {} : { data }) } }, { status });
}
