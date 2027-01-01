#!/usr/bin/env node
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { createHash, randomUUID } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { parseArgs } from 'node:util';
import { Cancelled, ask, readStdin } from './ask.ts';
import { runCli, type CliCall, type CliCallOptions, type CliManifest } from './run.ts';
import { Stop, apiKey, apiUrl, cacheDir, forgetSettings, fromEnv, saveSettings, savedSettings, type Settings } from './settings.ts';

const CLOUD = 'https://api.chtly.com/api';
const MANIFEST_TOOL = 'cli.manifest.get';
const MANIFEST_FRESH_MS = 60 * 60 * 1000;
const RETRY_STATUSES = new Set([502, 503, 504]);
const RETRIES = 3;
const ANSWER_MS = 5 * 60 * 1000;

interface Out {
  out: (text: string) => void;
  err: (text: string) => void;
}

const io: Out = {
  out: (text) => process.stdout.write(`${text}\n`),
  err: (text) => process.stderr.write(`${withoutKeys(text)}\n`),
};

const typedKeys = new Set<string>();

function withoutKeys(text: string): string {
  let clean = text.replace(/\b(ps[ka]_)[\w-]{4,}/g, '$1…');
  for (const key of typedKeys) if (key.length >= 8) clean = clean.replaceAll(key, '…');
  return clean;
}

async function readJson(file: string): Promise<unknown> {
  try {
    return JSON.parse(await readFile(file, 'utf8')) as unknown;
  } catch {
    return undefined;
  }
}

function queryString(input: unknown): string {
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries((input ?? {}) as Record<string, unknown>)) {
    if (Array.isArray(value) && value.length === 0) {
      params.append(key, '');
      continue;
    }
    for (const item of Array.isArray(value) ? value : [value]) {
      if (item !== undefined && item !== null) params.append(key, typeof item === 'object' ? JSON.stringify(item) : String(item as string | number | boolean));
    }
  }
  const text = params.toString();
  return text ? `?${text}` : '';
}

const sleep = (ms: number): Promise<void> => new Promise((resolve) => setTimeout(resolve, ms));

function refused(body: unknown): Error {
  const message = body !== null && typeof body === 'object' && 'message' in body ? String(body.message) : 'refused';
  return Object.assign(new Error(message), { error: body });
}

const CERTIFICATE = /CERT|SELF_SIGNED|UNABLE_TO_(?:VERIFY|GET_ISSUER)/;

function unreachable(url: string, error: unknown): string {
  const { name, message, cause } = error as Error & { cause?: { code?: string; message?: string } };
  const code = cause?.code ?? '';
  const host = new URL(url).host;
  if (name === 'TimeoutError' || code === 'UND_ERR_CONNECT_TIMEOUT' || code === 'ETIMEDOUT') return `${url} did not answer in time. Check the address and your network, then try again.`;
  if (code === 'ENOTFOUND') return `There is no server called ${host}. Check the address for a typing mistake.`;
  if (code === 'EAI_AGAIN') return `Could not look up ${host}. Check your network, then try again.`;
  if (code === 'ECONNREFUSED') return `Nothing answers at ${url}. Is the server running, and is the address right?`;
  if (CERTIFICATE.test(code)) return `${url} has a certificate this computer does not trust (${code}). If the server is yours and uses its own certificate authority, set NODE_EXTRA_CA_CERTS to that authority's certificate file.`;
  return `Could not reach ${url} (${code || cause?.message || message}). Check the address and your network, then try again.`;
}

function caller(settings: Settings): (tool: string, changes: boolean, input: unknown, options: CliCallOptions) => ReturnType<CliCall> {
  return async (tool, changes, input, options) => {
    const headers: Record<string, string> = { accept: 'application/json', authorization: `Bearer ${settings.key}` };
    const operationId = options.operationId ?? randomUUID();
    if (changes) headers['Operation-Id'] = operationId;
    const again = changes ? ` It may have been done. To run it again safely, add: --operation-id ${operationId}` : '';
    if (options.approvalId !== undefined) headers['Approval-Id'] = options.approvalId;
    const subAccountId = options.subAccountId ?? settings.subAccountId;
    if (subAccountId) headers['Sub-Account-Id'] = subAccountId;
    let url = `${settings.url}/${tool.split('.').join('/')}`;
    let body: string | undefined;
    if (changes) {
      headers['content-type'] = 'application/json';
      body = JSON.stringify(input ?? {});
    } else {
      url += queryString(input);
    }
    for (let attempt = 0; ; attempt++) {
      if (attempt > 0) await sleep(200 * 2 ** (attempt - 1));
      let response: Response;
      let text: string;
      try {
        response = await fetch(url, { method: changes ? 'POST' : 'GET', headers, signal: AbortSignal.timeout(ANSWER_MS), ...(body === undefined ? {} : { body }) });
        text = await response.text();
      } catch (error) {
        const { name, cause } = error as Error & { cause?: { code?: string } };
        const slow = name === 'TimeoutError' || cause?.code === 'UND_ERR_CONNECT_TIMEOUT';
        if (attempt < RETRIES && !slow) continue;
        const never = ['ENOTFOUND', 'EAI_AGAIN', 'ECONNREFUSED', 'UND_ERR_CONNECT_TIMEOUT'].includes(cause?.code ?? '') || CERTIFICATE.test(cause?.code ?? '');
        throw new Error(`${unreachable(settings.url, error)}${never ? '' : again}`, { cause: error });
      }
      let payload: { data?: unknown; operation?: { id: string; replayed: boolean; note?: string; entryId?: string } | null; error?: unknown } | undefined;
      try {
        payload = JSON.parse(text) as typeof payload;
      } catch {
        payload = undefined;
      }
      const busy = response.status === 409 && (payload?.error as { code?: unknown } | undefined)?.code === 'operation_in_progress';
      if ((RETRY_STATUSES.has(response.status) || busy) && attempt < RETRIES) continue;
      const told = payload?.error;
      if (payload === undefined || payload === null || typeof payload !== 'object' || (told ? typeof told !== 'object' || !('code' in told) : !('data' in payload))) {
        const down = response.status >= 500 ? ' The server may be starting or down: try again in a minute.' : '';
        throw Object.assign(
          new Error(`${settings.url} answered (${response.status}), but not as madOps.${down || ' If you host madOps yourself, check the address.'}${response.status >= 500 ? again : ''}`),
          { elsewhere: response.status < 500 },
        );
      }
      if (!response.ok || told) throw refused(told ?? { code: 'internal', message: `The server answered ${response.status}.` });
      return { data: payload.data, operation: payload.operation ?? null };
    }
  };
}

function cachedManifestFile(settings: Settings): string {
  const id = createHash('sha256').update(`${settings.url}\n${settings.key}\n${settings.subAccountId ?? ''}`).digest('hex').slice(0, 24);
  return path.join(cacheDir(), `manifest-${id}.json`);
}

function nowMs(): number {
  return Date.now();
}

function isManifest(value: unknown): value is CliManifest {
  return value !== null && typeof value === 'object' && Array.isArray((value as { commands?: unknown }).commands);
}

const ELSEWHERE = 'not_madops';

const NO_PLACE = 'sub_account_needed';
const WHERE_ID = "A Sub-account's id is in the browser's address bar when it is open in madOps, after /s/.";

async function fetchManifest(settings: Settings): Promise<CliManifest> {
  let data: unknown;
  try {
    ({ data } = await caller(settings)(MANIFEST_TOOL, false, {}, {}));
  } catch (error) {
    const body = (error as { error?: { code?: string; message?: string } }).error;
    if (body?.code === 'unauthenticated' || body?.code === 'credential') {
      const place = body.message?.includes('Sub-Account-Id')
        ? 'It came from --sub-account, MADOPS_SUB_ACCOUNT or madops login.'
        : `The key was refused at ${settings.url}.${settings.url === CLOUD ? ' If you host madOps yourself, give its address with --url.' : ' If your key is from madOps Cloud, run madops logout, then sign in again.'}`;
      throw new Stop(`${body.message ?? 'The key was refused.'}\n${place}`, 1, 'unauthenticated');
    }
    if (body?.code === 'not_found' && body.message?.includes('Sub-Account-Id')) {
      throw new Stop(`This key works in chosen Sub-accounts only, so name one with --sub-account <id>, or keep one with madops login --sub-account <id>.\n${WHERE_ID}`, 2, NO_PLACE);
    }
    throw new Stop(body?.message ? `Could not read the commands from ${settings.url}: ${body.message}` : (error as Error).message, 1, body?.code ?? ((error as { elsewhere?: boolean }).elsewhere ? ELSEWHERE : 'network'));
  }
  if (!isManifest(data)) throw new Stop(`${settings.url} did not answer with the commands.`, 1);
  const file = cachedManifestFile(settings);
  try {
    await mkdir(path.dirname(file), { recursive: true, mode: 0o700 });
    await writeFile(file, JSON.stringify({ fetchedAt: nowMs(), manifest: data }));
  } catch {
  }
  return data;
}

async function loadManifest(settings: Settings, refresh: boolean): Promise<{ manifest: CliManifest; fresh: boolean }> {
  if (!refresh) {
    const cached = (await readJson(cachedManifestFile(settings))) as { fetchedAt?: unknown; manifest?: unknown } | undefined;
    if (cached && typeof cached.fetchedAt === 'number' && nowMs() - cached.fetchedAt < MANIFEST_FRESH_MS && isManifest(cached.manifest)) {
      return { manifest: cached.manifest, fresh: false };
    }
  }
  return { manifest: await fetchManifest(settings), fresh: true };
}

const USAGE = `madOps from the command line: Contacts, conversations, Tasks, calendars and everything else madOps does.

Usage: madops <command words> [flags]

  madops login                    sign in with an API key
  madops help                     what you can do, by group
  madops help contacts            the commands of one group
  madops contacts list --help     one command's flags
  madops logout                   forget the address and key
  madops --version

Every command also takes:
  --json                 print JSON, for scripts and AI agents
  --input <json>         the whole input as JSON, or - to read it from stdin
  --sub-account <id>     the Sub-account to act in
  --operation-id <id>    for a change: reuse it to retry safely

For scripts: set MADOPS_API_KEY and, if needed, MADOPS_SUB_ACCOUNT, or pipe the key to
madops login --key-stdin. If you host madOps yourself, also give --url or MADOPS_URL. These come before what madops login kept. --url and --key,
given before the command words, come before both, but a key typed there stays in your shell's history.
--refresh there reads the commands from the server again.

Exit codes: 0 done, 1 refused or failed, 2 wrong use, 130 cancelled.
Docs: https://madops.ai/developers`;

const LOGIN_USAGE = `Usage: madops login [--url <address>] [--key-stdin] [--sub-account <id>]

Asks for an API key (made in madOps under Settings, API keys), checks it and keeps it.

  --url <address>        only if you host madOps yourself: your server's address
  --key-stdin            read the key from stdin: madops login --key-stdin < key.txt
  --key <key>            the key itself; it stays in your shell's history, so prefer the two ways above
  --sub-account <id>     the Sub-account commands act in unless one names another`;

function listing(manifest: CliManifest, words: readonly string[]): string | null {
  const prefix = words.join(' ');
  const under = manifest.commands.filter((command) => words.every((word, index) => command.words[index] === word));
  if (under.length === 0) return null;
  if (words.length === 0) {
    const groups = new Map<string, number>();
    for (const command of under) groups.set(command.words[0] ?? '', (groups.get(command.words[0] ?? '') ?? 0) + 1);
    const names = [...groups.entries()].sort(([a], [b]) => a.localeCompare(b));
    return `Commands (${under.length}), by their first word; madops help <word> lists them:\n${names.map(([name, count]) => `  ${name} (${count})`).join('\n')}`;
  }
  const lines = under
    .map((command) => [command.words.join(' '), command.title] as const)
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([name, title]) => `  madops ${name}  ${title}`);
  return `Commands under "${prefix}":\n${lines.join('\n')}\nmadops <command> --help shows its flags.`;
}

interface Globals {
  url?: string;
  key?: string;
}

async function settingsFrom(flags: Globals): Promise<Settings> {
  const given = { url: flags.url ?? fromEnv('URL'), key: flags.key ?? fromEnv('API_KEY') };
  const saved: Partial<Settings> = given.url && given.key ? await savedSettings().catch(() => ({})) : await savedSettings();
  const url = given.url ?? saved.url ?? CLOUD;
  const home = saved.url !== undefined && sameServer(saved.url, apiUrl(url));
  if (!given.key && saved.key && !home) {
    throw new Stop(`Your saved key is for ${saved.url ?? 'another address'}, not ${apiUrl(url)}. Set MADOPS_API_KEY to a key made there, or run: madops login --url ${apiUrl(url)}`, 2, 'signed_out');
  }
  const key = given.key ?? saved.key;
  if (!key) {
    throw new Stop(`You are not signed in yet. Run: madops login\nIn a script, set MADOPS_API_KEY instead.`, 2, 'signed_out');
  }
  typedKeys.add(key.trim());
  const subAccountId = fromEnv('SUB_ACCOUNT') ?? (home && apiKey(key) === saved.key ? saved.subAccountId : undefined);
  return { url: apiUrl(url), key: apiKey(key), ...(subAccountId ? { subAccountId } : {}) };
}

async function reachesAll(settings: Settings): Promise<boolean> {
  if (settings.subAccountId) return false;
  try {
    return ((await caller(settings)('session.get', false, {}, {})).data as { subAccountId?: unknown }).subAccountId === null;
  } catch {
    return false;
  }
}

async function login(args: readonly string[], globals: Globals): Promise<number> {
  let values: { url?: string; key?: string; 'key-stdin'?: boolean; 'sub-account'?: string; help?: boolean };
  try {
    values = parseArgs({
      args: [...args],
      strict: true,
      allowPositionals: false,
      options: { url: { type: 'string' }, key: { type: 'string' }, 'key-stdin': { type: 'boolean' }, 'sub-account': { type: 'string' }, help: { type: 'boolean', short: 'h' } },
    }).values;
  } catch (error) {
    throw new Stop(`${(error as Error).message}\n\n${LOGIN_USAGE}`, 2);
  }
  if (values.help) {
    io.out(LOGIN_USAGE);
    return 0;
  }
  const saved: Partial<Settings> = await savedSettings().catch(() => ({}));
  const person = process.stdin.isTTY;
  const given: Globals = {};
  const url = values.url ?? globals.url ?? fromEnv('URL');
  const key = values['key-stdin'] && !person ? await readStdin() : (values.key ?? globals.key ?? fromEnv('API_KEY'));
  if (url !== undefined) given.url = apiUrl(url);
  if (key !== undefined) {
    typedKeys.add(key.trim());
    given.key = apiKey(key);
  }
  if (!person && !given.key) throw new Stop('madops login needs a key. Pipe it in with --key-stdin, or run madops login in a terminal to be asked.', 2);
  const address = given.url ?? saved.url ?? CLOUD;
  let wanted = values['sub-account'] ?? fromEnv('SUB_ACCOUNT');

  let settings: Settings;
  let manifest: CliManifest;
  if (given.key) {
    settings = { url: address, key: given.key };
    try {
      ({ settings, manifest } = await enter(settings, wanted, saved));
    } catch (error) {
      if (!person || !(error instanceof Stop) || error.kind !== NO_PLACE) throw error;
      wanted = await askPlace();
      ({ settings, manifest } = await enter(settings, wanted, saved));
    }
  } else {
    io.err('Make a key in madOps, under Settings, API keys.\n');
    let typed: string | undefined;
    for (;;) {
      try {
        const secret = await ask(typed ? 'API key (hidden; Enter for the one you gave): ' : 'API key (hidden as you type or paste): ', { hidden: true });
        if (secret) typedKeys.add(secret);
        typed = secret ? apiKey(secret) : typed;
        const entered: Settings = { url: address, key: typed ?? apiKey('') };
        try {
          ({ settings, manifest } = await enter(entered, wanted, saved));
        } catch (error) {
          if (!(error instanceof Stop) || error.kind !== NO_PLACE) throw error;
          ({ settings, manifest } = await enter(entered, await askPlace(), saved));
        }
        break;
      } catch (error) {
        if (!(error instanceof Stop) || ['network', ELSEWHERE].includes(error.kind)) throw error;
        io.err(`\n${error.message}\nTry again, or press Ctrl+C to stop.\n`);
      }
    }
  }

  const all = await reachesAll(settings);
  const file = await saveSettings(settings);
  const can = (name: string): boolean => manifest.commands.some(({ words }) => words.join(' ') === name);
  io.out(`Signed in to ${settings.url}. You can run ${manifest.commands.length} commands.\nThe address and key are kept in ${file}.`);
  if (settings.subAccountId) io.out(`Commands act in Sub-account ${settings.subAccountId} unless they name another.`);
  if (all) io.out(`\nThis key reaches every Sub-account, so most commands need --sub-account <id>. To keep one: madops login --sub-account <id>\n${can('clients list') ? 'madops clients list shows their ids.' : WHERE_ID}`);
  io.out(`\nTry:\n${can('contacts list') ? `  madops contacts list${all ? ' --sub-account <id>' : ''}\n` : ''}  madops help`);
  return 0;
}

async function askPlace(): Promise<string> {
  io.err(`\nThis key works in chosen Sub-accounts only, so name the one to act in.\n${WHERE_ID}`);
  const given = await ask('Sub-account id, or its address in madOps: ');
  return /\/s\/([\w-]+)/.exec(given)?.[1] ?? given;
}

async function enter(given: Settings, wanted: string | undefined, saved: Partial<Settings>): ReturnType<typeof enterAt> {
  if (new URL(given.url).pathname !== '/') return enterAt(given, wanted, saved);
  try {
    return await enterAt({ ...given, url: `${given.url}/api` }, wanted, saved);
  } catch (error) {
    if (!(error instanceof Stop) || ![ELSEWHERE, 'unknown_tool'].includes(error.kind)) throw error;
    return enterAt(given, wanted, saved);
  }
}

async function enterAt(given: Settings, wanted: string | undefined, saved: Partial<Settings>): Promise<{ settings: Settings; manifest: CliManifest }> {
  const place = wanted ?? (saved.key === given.key && saved.url && sameServer(saved.url, given.url) ? saved.subAccountId : undefined);
  const settings = { ...given, ...(place ? { subAccountId: place } : {}) };
  return { settings, manifest: await fetchManifest(settings) };
}

async function logout(): Promise<number> {
  await forgetSettings();
  io.out('Forgot the address and key. The key itself still works: revoke it in Settings, API keys if you no longer need it.');
  for (const name of ['MADOPS_API_KEY', 'MADOS_API_KEY']) if (process.env[name]) io.err(`${name} is still set in this shell, and commands go on using it.`);
  return 0;
}

async function overview(globals: Globals, refresh: boolean): Promise<number> {
  io.out(USAGE);
  try {
    const { manifest } = await loadManifest(await settingsFrom(globals), refresh);
    io.out(`\n${listing(manifest, []) ?? 'Your key has the right to no command.'}`);
  } catch (error) {
    if (!(error instanceof Stop)) throw error;
    io.out(error.kind === 'signed_out' ? '\nStart here: madops login' : '');
    if (error.kind !== 'signed_out') io.err(error.message);
  }
  return 0;
}

async function version(): Promise<number> {
  const own = JSON.parse(await readFile(new URL('../package.json', import.meta.url), 'utf8')) as { version: string };
  io.out(own.version);
  return 0;
}

function apart(a: string, b: string): number {
  let row = Array.from({ length: b.length + 1 }, (_, at) => at);
  for (let i = 1; i <= a.length; i++) {
    const next = [i];
    for (let j = 1; j <= b.length; j++) next.push(Math.min((row[j] ?? 0) + 1, (next[j - 1] ?? 0) + 1, (row[j - 1] ?? 0) + (a[i - 1] === b[j - 1] ? 0 : 1)));
    row = next;
  }
  return row[b.length] ?? 0;
}

function sameServer(a: string, b: string): boolean {
  return URL.canParse(a) && new URL(a).origin === new URL(b).origin;
}

function near(manifest: CliManifest, words: readonly string[]): string {
  const asked = words.join(' ');
  const close = manifest.commands
    .map((command) => command.words.join(' '))
    .map((name) => ({ name, far: apart(asked, name) }))
    .filter(({ far }) => far <= 2)
    .sort((a, b) => a.far - b.far)
    .slice(0, 3);
  return close.length ? `\nDid you mean: ${close.map(({ name }) => `madops ${name}`).join(', ')}` : '';
}

function flagValue(args: readonly string[], flag: string): string | undefined {
  const at = args.findIndex((arg) => arg === flag || arg.startsWith(`${flag}=`));
  return at === -1 ? undefined : args[at] === flag ? args[at + 1] : args[at]?.slice(flag.length + 1);
}

async function main(argv: readonly string[]): Promise<number> {
  const globals: Globals = {};
  let refresh = false;
  let at = 0;
  for (; at < argv.length; at++) {
    const arg = argv[at] ?? '';
    const [flag, inline] = arg.startsWith('--') && arg.includes('=') ? [arg.slice(0, arg.indexOf('=')), arg.slice(arg.indexOf('=') + 1)] : [arg, undefined];
    if (flag === '--refresh') refresh = true;
    else if (flag === '--url' || flag === '--key') {
      const value = inline ?? argv[++at];
      if (value === undefined || value === '') throw new Stop(`${flag} needs a value.`, 2);
      if (flag === '--key') typedKeys.add(value.trim());
      globals[flag === '--url' ? 'url' : 'key'] = value;
    } else break;
  }
  const rest = argv.slice(at);
  const first = rest[0];
  if (first === '--version' || first === '-v' || first === '-V') return version();
  if (first === 'login') return login(rest.slice(1), globals);
  if (first === 'logout') return logout();
  if (first === undefined || first === '--help' || first === '-h' || (first === 'help' && rest.length === 1)) return overview(globals, refresh);

  const asked = first === 'help' ? rest.slice(1) : rest;
  const firstFlag = asked.findIndex((arg) => arg.startsWith('-'));
  const words = firstFlag === -1 ? asked : asked.slice(0, firstFlag);
  const settings = await settingsFrom(globals);
  const place = flagValue(asked, '--sub-account');
  if (place) settings.subAccountId = place;
  const loaded = await loadManifest(settings, refresh);
  const known = (m: CliManifest): boolean => m.commands.some((command) => command.words.join(' ') === words.join(' '));
  const manifest = known(loaded.manifest) || loaded.fresh ? loaded.manifest : (await loadManifest(settings, true)).manifest;
  if (first === 'help' || !known(manifest)) {
    const list = listing(manifest, words);
    if (list !== null && (first === 'help' || firstFlag === -1 || asked.includes('--help') || asked.includes('-h'))) {
      io.out(list);
      return 0;
    }
    io.err(`Unknown command "${words.join(' ')}": there is none, or your key does not have the right to it.${list === null ? near(manifest, words) : `\n${list}`}\nmadops help lists the commands.`);
    return 2;
  }

  const call = caller(settings);
  return runCli(rest, {
    manifest,
    call: (tool, input, options) => call(tool, manifest.commands.find((command) => command.tool === tool)?.changes ?? true, input, options),
    io: { stdout: io.out, stderr: io.err, ...(process.stdout.columns ? { columns: process.stdout.columns } : {}) },
    stdin: readStdin,
  });
}

process.stdout.on('error', (error: NodeJS.ErrnoException) => {
  if (error.code !== 'EPIPE') throw error;
  process.exit(0);
});

const args = process.argv.slice(2);
try {
  process.exitCode = await main(args);
} catch (error) {
  const stop = error instanceof Stop ? error : new Stop(error instanceof Cancelled ? error.message : `Something went wrong: ${error instanceof Error ? error.message : String(error)}`, error instanceof Cancelled ? 130 : 1, error instanceof Cancelled ? 'cancelled' : 'internal');
  io.err(args.includes('--json') ? JSON.stringify({ error: { code: stop.kind, message: withoutKeys(stop.message) } }, null, 2) : stop.message);
  process.exitCode = stop.exit;
}
