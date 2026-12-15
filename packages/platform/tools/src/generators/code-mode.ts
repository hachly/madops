// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash } from 'node:crypto';
import type { CallResult } from '../../runtime/index.ts';
import { OPERATION_TTL_MS, hashInput, isValidOperationId } from '../../runtime/index.ts';
import type { AnyTool } from '../define-tool.ts';
import { changes } from '../define-tool.ts';
import type { FieldProblem, ToolErrorBody } from '../errors.ts';
import { typeText } from './client.ts';
import type { JsonSchema } from './json-schema.ts';
import { inputJsonSchema, outputJsonSchema } from './json-schema.ts';
import { withoutInternal } from '../input-rules.ts';
import { CSV_EXPIRY, alsoNeeds, compactSchema, fitResult, mcpName, pagesCsv, platformFieldsOf, shortText, withoutFields } from './mcp-shape.ts';

export type ScriptCallAnswer = { ok: true; value: unknown } | { ok: false; code: string; message: string; fields?: FieldProblem[] } | { stop: true };

export interface ScriptRun {
  tenant: string;
  source: string;
  inputs: Record<string, unknown>;
  shared?: Readonly<Record<string, Uint8Array>>;
  call(name: string, input: unknown, stopped: AbortSignal): Promise<ScriptCallAnswer>;
  limits: { timeMs: number; memoryBytes?: number; heapMb?: number; outputBytes?: number };
}

export interface ScriptRunResult {
  ok: boolean;
  outputs: Record<string, unknown> | null;
  error: string | null;
  limit: 'time' | 'memory' | 'output' | null;
  printed: string[];
  cpuMs: number;
  wallMs: number;
  meteredMs: number;
}

export interface ScriptRunner {
  run(run: ScriptRun): Promise<ScriptRunResult>;
}

export const CODE_MODE_LIMITS = {
  codeChars: 100_000,
  executeMs: 30_000,
  searchMs: 10_000,
  calls: 100,
  outputBytes: 1024 * 1024,
  memoryBytes: 512 * 1024 * 1024,
  heapMb: 384,
  printedShown: 20,
  runsPerCaller: 4,
  runsPerAccount: 12,
  runsWaiting: 8,
  runsWaitingInAll: 64,
} as const;

export interface CatalogueEntry {
  name: string;
  call: string;
  title: string;
  description: string;
  kind: 'read' | 'write';
  irreversible: boolean;
  runsIn: 'a Sub-account' | 'the Account' | 'a Sub-account or the Account';
  needsApproval: boolean;
  right: string;
  alsoNeeds?: { right: string; for: string }[];
  input: JsonSchema;
  output: JsonSchema;
  types: string;
}

export function scriptPath(toolName: string): string {
  return `madOps.${toolName.replaceAll('-', '_')}`;
}

export function scriptNames(called: string): string[] {
  const name = called.trim().replace(/^mad(?:Ops|OS)\./, '');
  return [...new Set([name, name.replace(/[.-]/g, '_')])];
}

function assistantSchema(tool: AnyTool): JsonSchema {
  return withoutInternal(withoutFields(inputJsonSchema(tool), platformFieldsOf(tool.input)), tool.input);
}

export function declarationOf(tool: AnyTool): string {
  const input = typeText(compactSchema(assistantSchema(tool), 0, Number.POSITIVE_INFINITY), 0, { optionalUndefined: true });
  const output = typeText(compactSchema(outputJsonSchema(tool), 0, Number.POSITIVE_INFINITY), 0);
  const words = shortText(tool.description, 2, 300).replaceAll('*/', '* /');
  const csv = pagesCsv(tool) ? ' & { csv_page?: { operation_id: string; offset: number; total_chars: number; next_offset?: number } }' : '';
  return `/** ${tool.title}. ${words}${changes(tool) ? ' Changes data.' : ''} */\n${scriptPath(tool.name)}(input: ${input}, options?: CallOptions): Promise<${output}${csv}>;`;
}

const entries = new WeakMap<AnyTool, CatalogueEntry>();
const entryTexts = new WeakMap<AnyTool, string>();

function entryJson(tool: AnyTool): string {
  let text = entryTexts.get(tool);
  if (text === undefined) entryTexts.set(tool, (text = JSON.stringify(catalogueEntry(tool))));
  return text;
}

export function catalogueEntry(tool: AnyTool): CatalogueEntry {
  let entry = entries.get(tool);
  if (entry === undefined) {
    entry = {
      name: tool.name,
      call: scriptPath(tool.name),
      title: tool.title,
      description: pagesCsv(tool) ? `${tool.description} ${CSV_SCRIPT_PAGES}` : tool.description,
      kind: changes(tool) ? 'write' : 'read',
      irreversible: tool.actionClass === 'irreversible',
      runsIn: tool.scope === 'account' ? 'the Account' : tool.scope === 'sub-account' ? 'a Sub-account' : 'a Sub-account or the Account',
      needsApproval: tool.sensitive !== false,
      right: `${tool.permission.module}.${tool.permission.action}`,
      ...alsoNeeds(tool),
      input: compactSchema(assistantSchema(tool), 0, Number.POSITIVE_INFINITY),
      output: compactSchema(outputJsonSchema(tool), 0, Number.POSITIVE_INFINITY),
      types: declarationOf(tool),
    };
    entries.set(tool, entry);
  }
  return entry;
}

export const CATALOGUE_TYPES = `interface Entry {
  name: string;          // "contacts.list"
  call: string;          // "madOps.contacts.list": how execute calls it
  title: string;
  description: string;
  kind: "read" | "write";
  irreversible: boolean;
  runsIn: "a Sub-account" | "the Account" | "a Sub-account or the Account";
  needsApproval: boolean; // a person may have to approve a call first
  right: string;          // the Role's right it takes, "contacts.view"
  alsoNeeds?: { right: string; for: string }[]; // rights some inputs take too, "sites.publish" for "putting the form live"
  input: JSONSchema;
  output: JSONSchema;
  types: string;          // its TypeScript declaration in the madOps client
}
declare const catalogue: Entry[]; // only the tools you may call`;

const CSV_SCRIPT_PAGES = `For a complete CSV, pass { csv_page: true } and return one page per execute. Each page fits within 20,000 JSON characters. Append its csv, then pass csv_page.next_offset as csv_offset and csv_page.operation_id as operation_id with the same input and approval. ${CSV_EXPIRY}`;

export const CLIENT_TYPES = `interface CallOptions {
  csv_page?: boolean;   // return a bounded, lossless CSV page for a bulk export
  csv_offset?: number;  // repeat the same input with csv_page.operation_id and csv_page.next_offset
  approval_id?: string; // the approved export's approval id, if not passed in execute.approvals
  sub_account?: string;  // a Sub-account's id or exact name, when this connection covers several
  operation_id?: string; // this call's own operation id; by default made from the run's id and what the call does
}
declare const madOps: {
  // Every tool by its name, dashes as underscores: madOps.contacts.list(input, options?).
  // Each resolves with the tool's answer, or throws an Error with .code and, for field errors, .fields (an array of { path, message }).
  call(name: string, input?: object, options?: CallOptions): Promise<any>;
};`;

export function codeModeTools(coreCalls: readonly string[]): { name: string; title: string; description: string; inputSchema: JsonSchema; annotations: { title: string; readOnlyHint: boolean; destructiveHint: boolean; idempotentHint: boolean; openWorldHint: boolean } }[] {
  const code = (what: string) => ({ type: 'string', description: what });
  return [
    {
      name: 'search',
      title: 'Search the tools',
      description: [
        'Finds the tools this connection may call, by running your JavaScript over the catalogue: write an async arrow function that takes the catalogue and returns what you need from it (names, descriptions, input schemas, TypeScript declarations).',
        'Only what it returns comes back, so return little.',
        CATALOGUE_TYPES,
        'Examples:',
        'async (catalogue) => catalogue.filter((t) => /invoice/i.test(t.name + " " + t.description)).map((t) => ({ call: t.call, kind: t.kind, title: t.title }))',
        'async (catalogue) => catalogue.find((t) => t.name === "contacts.create").types',
      ].join('\n'),
      inputSchema: {
        type: 'object',
        properties: {
          code: code('An async arrow function, such as async (catalogue) => catalogue.filter(...).map(...).'),
          sub_account: { type: 'string', description: 'Search what you may call in this Sub-account, by id or exact name; needed only when this connection covers several.' },
        },
        required: ['code'],
      },
      annotations: { title: 'Search the tools', readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false },
    },
    {
      name: 'execute',
      title: 'Run code against the CRM',
      description: [
        'Runs your JavaScript against the CRM: write an async arrow function that calls the madOps client, chains calls and returns only what you need. Each call runs as this connection, with its rights and approvals, one at a time. The code has no network, files or secrets.',
        CLIENT_TYPES,
        CSV_SCRIPT_PAGES,
        `Common calls: ${coreCalls.join(', ')}. search gives every tool's declaration (its types field).`,
        `Limits: ${CODE_MODE_LIMITS.executeMs / 1000} seconds, ${CODE_MODE_LIMITS.calls} tool calls, and the returned value is cut to fit.`,
        'Send an operation_id (a new UUID) with each script and the same one when you run it again, so no change happens twice. A change that needs a person stops the script there: tell the user, then once they decide call again with the same code and the answer\'s resume fields as given: operation_id, and approvals, which maps each such change\'s own operation id (made from what it does, never its place) to its approval id. An approval is used only for the change it was asked for; one whose change no longer comes up is used for nothing and answered back in unused_approvals.',
        'Example: async () => { const { contacts } = await madOps.contacts.list({ filter: { field: "email", op: "contains", value: "@acme.com" }, limit: 100 }); return contacts.map((c) => ({ id: c.id, firstName: c.firstName, email: c.email })); }',
      ].join('\n'),
      inputSchema: {
        type: 'object',
        properties: {
          code: code('An async arrow function, such as async () => { ... return result; }.'),
          operation_id: { type: 'string', description: 'A new UUID for this script; send it again when you run the same script again so its changes happen once.' },
          approvals: { type: 'object', additionalProperties: { type: 'string' }, description: "A stopped run's resume approvals, once a person has decided: each change's operation id to its approval id. Pass them as given." },
          sub_account: { type: 'string', description: 'The Sub-account calls act in by default, by id or exact name; needed when this connection covers several.' },
        },
        required: ['code'],
      },
      annotations: { title: 'Run code against the CRM', readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: false },
    },
  ];
}

export const CODE_MODE_INSTRUCTIONS = [
  'This server works in a CRM: contacts, conversations, opportunities, calendars, tasks and invoices, kept per Sub-account (one business).',
  'It has two tools: search finds the tools you may call by running JavaScript over the catalogue; execute runs JavaScript that calls them through the madOps client and returns only what you need.',
  'If this connection covers several Sub-accounts, pass sub_account (an id or exact name); madOps.session.get() says what it covers.',
  'Never guess ids: use the ids results give.',
  'Send an operation_id with each execute, and the same one when you run that script again.',
  'Writes that send messages or charge money may ask a person first: execute stops there; tell the user, and run it again with the approvals it gave once they decide.',
].join(' ');

const COMPILE = String.raw`
function __compile(code) {
  const text = String(code).trim();
  let value;
  try {
    value = (0, eval)('(' + text + '\n)');
  } catch (error) {
    if (!(error instanceof SyntaxError)) throw error;
    value = (0, eval)('(async () => {\n' + text + '\n})');
  }
  if (typeof value !== 'function') throw new TypeError('code must be an async arrow function, such as async () => { ... }');
  return value;
}`;

export const SEARCH_SOURCE = String.raw`${COMPILE}
async function main(inputs) {
  const shared = JSON.parse(inputs.catalogue);
  const allowed = new Set(inputs.allowed);
  inputs.catalogue = null;
  inputs.allowed = null;
  const catalogue = shared.filter((_entry, at) => allowed.has(at));
  globalThis.catalogue = catalogue;
  const found = await __compile(inputs.code)(catalogue);
  return { result: found === undefined ? null : found };
}`;

export const EXECUTE_SOURCE = String.raw`${COMPILE}
async function main(inputs, tools) {
  const call = (name, input, options) => tools.call(String(name), { input: input === undefined ? {} : input, options: options === undefined ? {} : options });
  const node = (path) => new Proxy(function () {}, {
    get(_target, key) {
      if (key === Symbol.toPrimitive) return () => 'madOps.' + path.join('.');
      return typeof key === 'string' && key !== 'then' ? node(path.concat(key)) : undefined;
    },
    apply(_target, _self, args) { return call(path.join('.'), args[0], args[1]); },
  });
  const madOps = new Proxy({}, {
    get(_target, key) {
      if (key === Symbol.toPrimitive) return () => 'madOps';
      if (key === 'call') return (name, input, options) => call(name, input, options);
      return typeof key === 'string' && key !== 'then' ? node([key]) : undefined;
    },
  });
  globalThis.madOps = madOps;
  globalThis.madOS = madOps;
  const answer = await __compile(inputs.code)(madOps);
  return { result: answer === undefined ? null : answer };
}`;

export function scriptRunId(code: string, subAccount: unknown, given: unknown): string | ToolErrorBody {
  if (given !== undefined && given !== null) {
    if (typeof given !== 'string' || !isValidOperationId(given)) {
      return { code: 'invalid_input', message: 'operation_id must be 8 to 128 letters, digits, dots, colons, dashes or underscores.', fields: [{ path: 'operation_id', message: 'Not a valid operation id.' }] };
    }
    return given;
  }
  const seed = JSON.stringify([code, typeof subAccount === 'string' ? subAccount.trim().toLowerCase() : null]);
  return `script.${createHash('sha256').update(seed).digest('base64url').slice(0, 32)}`;
}

export function scriptWriteKey(tool: string, subAccount: unknown, input: unknown): string {
  const place = typeof subAccount === 'string' ? subAccount.trim().toLowerCase() : null;
  return createHash('sha256').update(JSON.stringify([tool, place, hashInput(tool, input)])).digest('base64url');
}

export function scriptCallOperationId(runId: string, writeKey: string, occurrence: number): string {
  return `script.${createHash('sha256').update(JSON.stringify([runId, writeKey])).digest('base64url').slice(0, 32)}.${occurrence}`;
}

const RESUME_HOURS = OPERATION_TTL_MS / 3_600_000;

export interface ScriptStep {
  call: number;
  tool: string;
  kind: 'read' | 'write';
  replayed?: true;
  refused?: string;
}

export interface ScriptStop {
  call: number;
  tool: string;
  id: string;
  error: ToolErrorBody;
}

export interface ScriptHost {
  find(name: string): AnyTool | undefined;
  unknown(name: string): Promise<ToolErrorBody>;
  run(tool: AnyTool, input: unknown, args: { sub_account?: unknown; operation_id?: string; approval_id?: string; csv_page?: unknown; csv_offset?: unknown }): Promise<CallResult>;
}

export interface ScriptAnswer {
  data: Record<string, unknown>;
  isError: boolean;
  summary: string;
}

const isObject = (value: unknown): value is Record<string, unknown> => value !== null && typeof value === 'object' && !Array.isArray(value);

export function invalid(message: string, path?: string): ToolErrorBody {
  return { code: 'invalid_input', message, ...(path === undefined ? {} : { fields: [{ path, message }] }) };
}

function approvalsOf(value: unknown): Map<string, string> | ToolErrorBody {
  const map = new Map<string, string>();
  if (value === undefined || value === null) return map;
  const shape = 'approvals maps the operation id of each change a stopped run asked approval for to its approval id: pass its resume.approvals as given.';
  if (!isObject(value)) return invalid(shape, 'approvals');
  const entries = Object.entries(value);
  if (entries.length > CODE_MODE_LIMITS.calls) return invalid(`approvals holds at most ${CODE_MODE_LIMITS.calls}, one for each call a run may make.`, 'approvals');
  for (const [key, id] of entries) {
    if (!isValidOperationId(key) || typeof id !== 'string' || id.trim() === '') return invalid(shape, 'approvals');
    map.set(key, id.trim());
  }
  return map;
}

export function codeOf(value: unknown): string | ToolErrorBody {
  if (typeof value !== 'string' || value.trim() === '') return invalid('Pass code, an async arrow function, such as async () => { ... }.', 'code');
  if (value.length > CODE_MODE_LIMITS.codeChars) return invalid(`code is at most ${CODE_MODE_LIMITS.codeChars} characters.`, 'code');
  return value;
}

function splitCall(sent: unknown): { input: unknown; options: Record<string, unknown> } {
  const envelope = isObject(sent) ? sent : {};
  const options = isObject(envelope['options']) ? { ...envelope['options'] } : {};
  let input = envelope['input'] ?? {};
  if (isObject(input)) {
    const { sub_account: subAccount, operation_id: operationId, approval_id: approvalId, csv_offset: csvOffset, csv_page: csvPage, ...rest } = input;
    if (subAccount !== undefined && options['sub_account'] === undefined) options['sub_account'] = subAccount;
    if (operationId !== undefined && options['operation_id'] === undefined) options['operation_id'] = operationId;
    if (approvalId !== undefined && options['approval_id'] === undefined) options['approval_id'] = approvalId;
    if (csvOffset !== undefined && options['csv_offset'] === undefined) options['csv_offset'] = csvOffset;
    if (csvPage !== undefined && options['csv_page'] === undefined) options['csv_page'] = csvPage;
    input = rest;
  }
  return { input, options };
}

type ScriptPlan =
  | { tool: undefined; input: unknown; options: Record<string, unknown> }
  | {
      tool: AnyTool;
      input: unknown;
      options: Record<string, unknown>;
      id: string;
      operationId: string | undefined;
    };

export async function runScript(args: Record<string, unknown>, host: ScriptHost, runner: ScriptRunner, tenant: string): Promise<ScriptAnswer> {
  const code = codeOf(args['code']);
  if (typeof code !== 'string') return refusal(code);
  const approvals = approvalsOf(args['approvals']);
  if (!(approvals instanceof Map)) return refusal(approvals);
  const runId = scriptRunId(code, args['sub_account'], args['operation_id']);
  if (typeof runId !== 'string') return refusal(runId);
  const steps: ScriptStep[] = [];
  let position = 0;
  let stop: ScriptStop | null = null;
  let overCalls = false;
  const occurrences = new Map<string, number>();
  const presented = new Set<string>();
  let queue: Promise<unknown> = Promise.resolve();

  const planOf = (name: string, sent: unknown): ScriptPlan => {
    const tool = scriptNames(name).map((candidate) => host.find(candidate)).find((found) => found !== undefined);
    const { input, options } = splitCall(sent);
    if (tool === undefined) return { tool, input, options };
    const key = scriptWriteKey(tool.name, options['sub_account'] ?? args['sub_account'], input);
    const occurrence = (occurrences.get(key) ?? 0) + 1;
    occurrences.set(key, occurrence);
    const own = typeof options['operation_id'] === 'string' ? options['operation_id'] : undefined;
    const id = own ?? scriptCallOperationId(runId, key, occurrence);
    return { tool, input, options, id, operationId: changes(tool) ? id : undefined };
  };

  const callOne = async (name: string, plan: ScriptPlan, stopped: AbortSignal, at: number): Promise<ScriptCallAnswer> => {
    if (stop !== null || overCalls || stopped.aborted) return { stop: true };
    if (plan.tool === undefined) {
      const error = await host.unknown(name);
      steps.push({ call: at, tool: name, kind: 'read', refused: error.code });
      return { ok: false, code: error.code, message: error.message, ...(error.fields && { fields: error.fields }) };
    }
    const { tool, input, options, id } = plan;
    const subAccount = options['sub_account'] ?? args['sub_account'];
    if (typeof subAccount === 'string' && subAccount.trim().toLowerCase() === 'all') {
      const message = 'sub_account "all" is for one call of the tool list; in a script, list the Sub-accounts with madOps.clients.list() and call the tool in each.';
      steps.push({ call: at, tool: tool.name, kind: changes(tool) ? 'write' : 'read', refused: 'invalid_input' });
      return { ok: false, code: 'invalid_input', message };
    }
    presented.add(id);
    const approval = approvals.get(id) ?? (typeof options['approval_id'] === 'string' ? options['approval_id'] : undefined);
    const done = await host.run(tool, input, {
      ...(subAccount === undefined ? {} : { sub_account: subAccount }),
      ...(plan.operationId === undefined ? {} : { operation_id: plan.operationId }),
      ...(approval === undefined ? {} : { approval_id: approval }),
      ...(options['csv_offset'] === undefined ? {} : { csv_offset: options['csv_offset'] }),
      ...(options['csv_page'] === undefined ? {} : { csv_page: options['csv_page'] }),
    });
    const kind = changes(tool) ? 'write' : 'read';
    if (!done.ok) {
      if (done.error.code === 'approval_required') {
        stop = { call: at, tool: tool.name, id, error: done.error };
        return { stop: true };
      }
      steps.push({ call: at, tool: tool.name, kind, refused: done.error.code });
      return { ok: false, code: done.error.code, message: done.error.message, ...(done.error.fields && { fields: done.error.fields }) };
    }
    steps.push({ call: at, tool: tool.name, kind, ...(done.operation?.replayed === true ? { replayed: true as const } : {}) });
    return { ok: true, value: done.data ?? null };
  };

  const run = await runner.run({
    tenant,
    source: EXECUTE_SOURCE,
    inputs: { code },
    limits: { timeMs: CODE_MODE_LIMITS.executeMs, outputBytes: CODE_MODE_LIMITS.outputBytes },
    call: (name, sent, stopped) => {
      const at = ++position;
      if (at > CODE_MODE_LIMITS.calls) {
        overCalls = true;
        return Promise.resolve({ stop: true });
      }
      let plan: ScriptPlan;
      try {
        plan = planOf(name, sent);
      } catch (error) {
        return Promise.reject(error instanceof Error ? error : new Error(String(error)));
      }
      const answer = queue.then(() => callOne(name, plan, stopped, at));
      queue = answer.catch(() => undefined);
      return answer;
    },
  });

  const writes = steps.filter((step) => step.kind === 'write' && step.refused === undefined);
  const given = Object.fromEntries(approvals);
  const unused = Object.fromEntries([...approvals].filter(([id]) => !presented.has(id)));
  const unusedCount = Object.keys(unused).length;
  const base = { operation_id: runId, ...(approvals.size > 0 ? { approvals: given } : {}), ...(unusedCount > 0 ? { unused_approvals: unused } : {}), metered_ms: run.meteredMs };
  const stopped = stop as ScriptStop | null;
  const ended = stopped === null && !overCalls && run.ok && run.outputs !== null;
  const unusedWords =
    unusedCount === 0
      ? ''
      : ended
        ? ` ${unusedCount} approval${unusedCount === 1 ? '' : 's'} went unused (unused_approvals): the change each was asked for no longer comes up in the script, and an approval is used for no other.`
        : ` ${unusedCount} approval${unusedCount === 1 ? ' was' : 's were'} not reached in this run (unused_approvals); kept in approvals for the change each was asked for.`;
  if (stopped !== null) {
    const approval = stopped.error.approval;
    const resume = { operation_id: runId, approvals: { ...given, ...(approval === undefined ? {} : { [stopped.id]: approval.id }) } };
    const message = `${stopped.error.message} The script stopped at call ${stopped.call} (${stopped.tool}); nothing after it ran.`;
    return {
      isError: true,
      summary: `${message}${approval === undefined ? '' : ` Approval id: ${approval.id}.`} Once a person decides, call execute again with the same code, operation_id and approvals: ${JSON.stringify(resume)}, within ${RESUME_HOURS} hours (after that, the changes that went through are no longer remembered and would be made again).${unusedWords}`,
      data: fitResult({
        error: stopped.error,
        stopped_at: { call: stopped.call, tool: stopped.tool },
        ran: steps,
        not_run: `call ${stopped.call} (${stopped.tool}) and every call after it`,
        resume,
        next_step: 'Tell the user a person must approve this; once they decide, call execute again with the same code and the resume fields.',
        ...base,
      }),
    };
  }
  const notRun = notRunOf(position, new Set(steps.map((step) => step.call)));
  if (overCalls) {
    const error: ToolErrorBody = { code: 'invalid_input', message: `The script was stopped at its limit of ${CODE_MODE_LIMITS.calls} tool calls; ${callsInWords(notRun.missed)} did not run.` };
    return failure(error, steps, writes, notRun.words, run, base, unusedWords);
  }
  if (!run.ok || run.outputs === null) {
    const limit = run.limit !== null;
    const error: ToolErrorBody = { code: limit ? 'invalid_input' : 'script_failed', message: run.error ?? 'The script failed.' } as ToolErrorBody;
    return failure(error, steps, writes, notRun.words, run, base, unusedWords);
  }
  const data = fitResult({ result: run.outputs['result'] ?? null, calls: steps, ...base });
  if (data['truncated'] === true && typeof data['note'] === 'string') data['note'] = data['note'].replace(/Ask again with .*$/, 'Return less from the function: filter, count or pick the fields you need.');
  const replayed = writes.filter((step) => step.replayed === true).length;
  const again = replayed === 0 ? '' : ` (${replayed} answered from an earlier run with this operation_id, not made again; to make them again on purpose, send a new operation_id)`;
  return { isError: false, data, summary: `The script ran: ${steps.length} tool call${steps.length === 1 ? '' : 's'}, ${writes.length} change${writes.length === 1 ? '' : 's'}${again}.${unusedWords}` };
}

export function callsInWords(calls: readonly number[]): string {
  const parts: string[] = [];
  let at = 0;
  while (at < calls.length) {
    const first = calls[at] ?? 0;
    let last = first;
    while (calls[at + 1] === last + 1) {
      at++;
      last++;
    }
    parts.push(last === first ? String(first) : last === first + 1 ? `${first}, ${last}` : `${first} to ${last}`);
    at++;
  }
  const list = parts.length <= 1 ? (parts[0] ?? '') : `${parts.slice(0, -1).join(', ')} and ${parts[parts.length - 1] ?? ''}`;
  return `${calls.length === 1 ? 'call' : 'calls'} ${list}`;
}

function notRunOf(arrived: number, ran: ReadonlySet<number>): { missed: number[]; words: string } {
  const missed: number[] = [];
  for (let call = 1; call <= arrived; call++) if (!ran.has(call)) missed.push(call);
  if (arrived === 0) return { missed, words: 'no tool call ran' };
  const after = `every call after call ${arrived}`;
  return { missed, words: missed.length === 0 ? after : `${callsInWords(missed)}, and ${after}` };
}

function failure(error: ToolErrorBody, steps: ScriptStep[], writes: ScriptStep[], notRun: string, run: ScriptRunResult, base: Record<string, unknown>, unusedWords: string): ScriptAnswer {
  const printed = run.printed.slice(-CODE_MODE_LIMITS.printedShown);
  const changed = writes.length === 0 ? 'No change was made.' : `${writes.length} change${writes.length === 1 ? '' : 's'} went through first (calls ${writes.map((step) => step.call).join(', ')}).`;
  return {
    isError: true,
    summary: `${error.message} ${changed}${writes.length === 0 ? '' : ' Running the same code with the same operation_id answers those again instead of repeating them.'}${unusedWords}`,
    data: fitResult({ error, ran: steps, not_run: notRun, ...(printed.length > 0 ? { printed } : {}), next_step: `Fix the code and run it again with the same operation_id${base['approvals'] === undefined ? '' : ' and approvals'}, so the changes that went through are not made twice.`, ...base }),
  };
}

function refusal(error: ToolErrorBody): ScriptAnswer {
  return { isError: true, summary: error.message, data: { error } };
}

const catalogues = new WeakMap<readonly AnyTool[], { json: Uint8Array; at: Map<string, number> }>();

function catalogueOf(offered: readonly AnyTool[]): { json: Uint8Array; at: Map<string, number> } {
  let made = catalogues.get(offered);
  if (made === undefined) {
    const text = `[${offered.map(entryJson).join(',')}]`;
    made = { json: new TextEncoder().encode(JSON.stringify(text)), at: new Map(offered.map((tool, at) => [tool.name, at])) };
    catalogues.set(offered, made);
  }
  return made;
}

export async function runSearch(code: string, offered: readonly AnyTool[], may: ReadonlySet<string> | null, runner: ScriptRunner, tenant: string): Promise<ScriptAnswer> {
  const { json, at } = catalogueOf(offered);
  const allowed = may === null ? offered.map((_tool, place) => place) : [...may].flatMap((name) => at.get(name) ?? []).sort((a, b) => a - b);
  const run = await runner.run({
    tenant,
    source: SEARCH_SOURCE,
    inputs: { code, allowed },
    shared: { catalogue: json },
    limits: { timeMs: CODE_MODE_LIMITS.searchMs, memoryBytes: CODE_MODE_LIMITS.memoryBytes, heapMb: CODE_MODE_LIMITS.heapMb, outputBytes: CODE_MODE_LIMITS.outputBytes },
    call: () => Promise.resolve({ ok: false, code: 'forbidden', message: 'search only reads the catalogue: call tools with execute.' }),
  });
  if (!run.ok || run.outputs === null) {
    const printed = run.printed.slice(-CODE_MODE_LIMITS.printedShown);
    const error: ToolErrorBody = { code: 'invalid_input', message: run.error ?? 'The search failed.' };
    return { isError: true, summary: error.message, data: { error, ...(printed.length > 0 ? { printed } : {}), next_step: 'Fix the function and search again.' } };
  }
  const data = fitResult({ result: run.outputs['result'] ?? null, searched: allowed.length });
  if (data['truncated'] === true && typeof data['note'] === 'string') data['note'] = data['note'].replace(/Ask again with .*$/, 'Return less: filter first, and pick the fields you need.');
  return { isError: false, data, summary: `Searched ${allowed.length} tools you may call.` };
}

export interface RunGate {
  take(caller: string, account: string): Promise<(() => void) | ToolErrorBody>;
}

export function createRunGate(caps: { perCaller: number; perAccount: number; waiting: number; waitingInAll: number } = {
  perCaller: CODE_MODE_LIMITS.runsPerCaller,
  perAccount: CODE_MODE_LIMITS.runsPerAccount,
  waiting: CODE_MODE_LIMITS.runsWaiting,
  waitingInAll: CODE_MODE_LIMITS.runsWaitingInAll,
}): RunGate {
  const going = new Map<string, number>();
  const waiters: { caller: string; account: string; enter: () => void }[] = [];
  const count = (key: string): number => going.get(key) ?? 0;
  const bump = (key: string, by: number): void => {
    const next = count(key) + by;
    if (next === 0) going.delete(key);
    else going.set(key, next);
  };
  const fits = (caller: string, account: string): boolean => count(`caller ${caller}`) < caps.perCaller && count(`account ${account}`) < caps.perAccount;
  const place = (caller: string, account: string): (() => void) => {
    bump(`caller ${caller}`, 1);
    bump(`account ${account}`, 1);
    let released = false;
    return () => {
      if (released) return;
      released = true;
      bump(`caller ${caller}`, -1);
      bump(`account ${account}`, -1);
      for (let at = 0; at < waiters.length; ) {
        const waiter = waiters[at];
        if (waiter !== undefined && fits(waiter.caller, waiter.account)) {
          waiters.splice(at, 1);
          waiter.enter();
        } else at++;
      }
    };
  };
  return {
    take(caller, account) {
      if (fits(caller, account)) return Promise.resolve(place(caller, account));
      const mine = waiters.filter((waiter) => waiter.caller === caller).length;
      if (mine >= caps.waiting || waiters.length >= caps.waitingInAll) {
        return Promise.resolve({
          code: 'quota_exceeded',
          message: `Too many runs at once: ${mine >= caps.waiting ? `this connection has ${count(`caller ${caller}`)} going and ${mine} waiting` : 'the server has many waiting'}. Wait for one to end, then run it again.`,
          retryAfterSeconds: 5,
        });
      }
      return new Promise((resolve) => waiters.push({ caller, account, enter: () => resolve(place(caller, account)) }));
    },
  };
}

export function runTenant(tenant: { accountId: string; subAccountId: string | null }): string {
  return tenant.subAccountId ?? tenant.accountId;
}

export { mcpName };
