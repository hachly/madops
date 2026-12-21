#!/usr/bin/env node
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { createHash, randomUUID } from 'node:crypto';
import { mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import path from 'node:path';
import { createInterface } from 'node:readline/promises';
import { parseArgs } from 'node:util';
import { runCli, type CliCall, type CliCallOptions, type CliManifest } from './run.ts';

const MANIFEST_TOOL = 'cli.manifest.get';
const MANIFEST_FRESH_MS = 60 * 60 * 1000;
const RETRY_STATUSES = new Set([502, 503, 504]);
const RETRIES = 3;

interface Settings {
  url: string;
  key: string;
  subAccountId?: string;
}

interface Out {
  out: (text: string) => void;
  err: (text: string) => void;
}

const io: Out = {
  out: (text) => process.stdout.write(`${text}\n`),
  err: (text) => process.stderr.write(`${text}\n`),
};

class Stop extends Error {
  readonly code: number;
  constructor(message: string, code: number) {
    super(message);
    this.code = code;
  }
}

function configDir(): string {
  const env = process.env;
  if (env['MADOS_CONFIG_DIR']) return env['MADOS_CONFIG_DIR'];
  if (env['XDG_CONFIG_HOME']) return path.join(env['XDG_CONFIG_HOME'], 'mados');
  if (process.platform === 'win32' && env['APPDATA']) return path.join(env['APPDATA'], 'mados');
  return path.join(homedir(), '.config', 'mados');
}

function cacheDir(): string {
  const env = process.env;
  if (env['MADOS_CACHE_DIR']) return env['MADOS_CACHE_DIR'];
  if (env['XDG_CACHE_HOME']) return path.join(env['XDG_CACHE_HOME'], 'mados');
  if (process.platform === 'win32' && env['LOCALAPPDATA']) return path.join(env['LOCALAPPDATA'], 'mados', 'cache');
  return path.join(homedir(), '.cache', 'mados');
}

const configFile = (): string => path.join(configDir(), 'config.json');

async function readJson(file: string): Promise<unknown> {
  try {
    return JSON.parse(await readFile(file, 'utf8')) as unknown;
  } catch {
    return undefined;
  }
}

async function savedSettings(): Promise<Partial<Settings>> {
  const saved = await readJson(configFile());
  if (saved === null || typeof saved !== 'object') return {};
  const { url, key, subAccountId } = saved as Record<string, unknown>;
  return {
    ...(typeof url === 'string' ? { url } : {}),
    ...(typeof key === 'string' ? { key } : {}),
    ...(typeof subAccountId === 'string' ? { subAccountId } : {}),
  };
}

function apiUrl(raw: string): string {
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    throw new Stop(`"${raw}" is not a web address. Give the app's address, such as https://app.example.com.`, 2);
  }
  const local = ['localhost', '127.0.0.1', '[::1]'].includes(url.hostname);
  if (url.protocol !== 'https:' && !(url.protocol === 'http:' && local)) {
    throw new Stop(`${raw} must start with https:// (http:// only for this computer), so the key never crosses the network in clear.`, 2);
  }
  return url.href.replace(/\/+$/, '');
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

function caller(settings: Settings): (tool: string, changes: boolean, input: unknown, options: CliCallOptions) => ReturnType<CliCall> {
  return async (tool, changes, input, options) => {
    const headers: Record<string, string> = { accept: 'application/json', authorization: `Bearer ${settings.key}` };
    if (changes) headers['Operation-Id'] = options.operationId ?? randomUUID();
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
      try {
        response = await fetch(url, { method: changes ? 'POST' : 'GET', headers, ...(body === undefined ? {} : { body }) });
      } catch (error) {
        if (attempt < RETRIES) continue;
        const cause = (error as { cause?: { code?: string; message?: string } }).cause;
        throw new Error(`Could not reach ${settings.url} (${cause?.code ?? cause?.message ?? (error as Error).message}). Check the address (--url, MADOS_URL or madops login).`, { cause: error });
      }
      const text = await response.text();
      let payload: { data?: unknown; operation?: { id: string; replayed: boolean; note?: string; entryId?: string } | null; error?: unknown } | undefined;
      try {
        payload = JSON.parse(text) as typeof payload;
      } catch {
        payload = undefined;
      }
      const busy = response.status === 409 && (payload?.error as { code?: unknown } | undefined)?.code === 'operation_in_progress';
      if ((RETRY_STATUSES.has(response.status) || busy) && attempt < RETRIES) continue;
      if (payload === undefined || typeof payload !== 'object') {
        throw new Error(`${settings.url} answered ${response.status} with something other than the API's answer. Check the address is the app's own (--url, MADOS_URL or madops login).`);
      }
      if (!response.ok || payload.error) throw refused(payload.error ?? { code: 'internal', message: `The server answered ${response.status}.` });
      return { data: payload.data, operation: payload.operation ?? null };
    }
  };
}

function cachedManifestFile(settings: Settings): string {
  const id = createHash('sha256').update(`${settings.url}\n${settings.key}`).digest('hex').slice(0, 24);
  return path.join(cacheDir(), `manifest-${id}.json`);
}

function nowMs(): number {
  return Date.now();
}

function isManifest(value: unknown): value is CliManifest {
  return value !== null && typeof value === 'object' && Array.isArray((value as { commands?: unknown }).commands);
}

async function fetchManifest(settings: Settings): Promise<CliManifest> {
  let data: unknown;
  try {
    ({ data } = await caller(settings)(MANIFEST_TOOL, false, {}, {}));
  } catch (error) {
    const body = (error as { error?: { code?: string; message?: string } }).error;
    if (body?.code === 'unauthenticated' || body?.code === 'credential') {
      throw new Stop(`${body.message ?? 'The key was refused.'}\nCheck the key (--key, MADOS_API_KEY or madops login).`, 1);
    }
    throw new Stop(`Could not read the commands from ${settings.url}: ${body?.message ?? (error as Error).message}`, 1);
  }
  if (!isManifest(data)) throw new Stop(`${settings.url} did not answer with the CLI's commands. Check the address is the app's own.`, 1);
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

const USAGE = `Usage: madops [--url <address>] [--key <key>] [--refresh] <command words> [flags]

  madops login [--url <address>] [--key <key>] [--sub-account <id>]   keep the address and key
  madops logout                                                         forget them
  madops help [<command words>]                                         the commands
  madops <command words> --help                                         one command's flags

Where and as whom, first found: --url and --key (before the command words), MADOS_URL and
MADOS_API_KEY, then what madops login kept. MADOS_SUB_ACCOUNT, or login's --sub-account, is the
Sub-account commands act in unless one gives --sub-account. --refresh reads the commands from
the server again.

Every command also takes --json (print JSON), --input <json> (the whole input),
--sub-account <id> and, for a change, --operation-id <id> (reuse it to retry safely).`;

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

async function settingsFrom(flags: { url?: string; key?: string }): Promise<Settings> {
  const saved = await savedSettings();
  const env = process.env;
  const url = flags.url ?? env['MADOS_URL'] ?? saved.url;
  const key = flags.key ?? env['MADOS_API_KEY'] ?? saved.key;
  if (!url || !key) {
    throw new Stop(`${!url ? 'No address' : 'No key'} to call. Run madops login, or set MADOS_URL and MADOS_API_KEY (a key from Settings, API keys).`, 2);
  }
  const subAccountId = env['MADOS_SUB_ACCOUNT'] ?? saved.subAccountId;
  return { url: apiUrl(url), key, ...(subAccountId ? { subAccountId } : {}) };
}

async function ask(question: string): Promise<string> {
  if (!process.stdin.isTTY) return '';
  const lines = createInterface({ input: process.stdin, output: process.stderr });
  try {
    return (await lines.question(question)).trim();
  } finally {
    lines.close();
  }
}

async function login(args: readonly string[], globals: { url?: string; key?: string }): Promise<number> {
  let values: { url?: string; key?: string; 'sub-account'?: string };
  try {
    values = parseArgs({ args: [...args], strict: true, allowPositionals: false, options: { url: { type: 'string' }, key: { type: 'string' }, 'sub-account': { type: 'string' } } }).values;
  } catch (error) {
    throw new Stop(`${(error as Error).message}\n${USAGE}`, 2);
  }
  const saved = await savedSettings();
  const url = values.url ?? globals.url ?? process.env['MADOS_URL'] ?? ((await ask(`The app's address${saved.url ? ` (${saved.url})` : ''}: `)) || saved.url);
  const key = values.key ?? globals.key ?? process.env['MADOS_API_KEY'] ?? (await ask('Your key (Settings, API keys): '));
  if (!url || !key) throw new Stop('madops login needs the address and a key: give --url and --key, or answer when asked.', 2);
  const subAccountId = values['sub-account'] ?? saved.subAccountId;
  const settings: Settings = { url: apiUrl(url), key, ...(subAccountId ? { subAccountId } : {}) };
  const manifest = await fetchManifest(settings);
  await mkdir(configDir(), { recursive: true, mode: 0o700 });
  await writeFile(configFile(), `${JSON.stringify(settings, null, 2)}\n`, { mode: 0o600 });
  io.out(`Signed in to ${settings.url}: ${manifest.commands.length} commands. Kept in ${configFile()}.`);
  return 0;
}

async function logout(): Promise<number> {
  await rm(configFile(), { force: true });
  await rm(cacheDir(), { recursive: true, force: true });
  io.out('Forgot the address and key.');
  return 0;
}

async function overview(globals: { url?: string; key?: string }, refresh: boolean): Promise<number> {
  io.out(USAGE);
  let settings: Settings;
  try {
    settings = await settingsFrom(globals);
  } catch {
    io.out('\nRun madops login to see the commands.');
    return 0;
  }
  const { manifest } = await loadManifest(settings, refresh);
  io.out(`\n${listing(manifest, []) ?? 'No commands.'}`);
  return 0;
}

async function main(argv: readonly string[]): Promise<number> {
  const globals: { url?: string; key?: string } = {};
  let refresh = false;
  let at = 0;
  for (; at < argv.length; at++) {
    const arg = argv[at] ?? '';
    const [flag, inline] = arg.startsWith('--') && arg.includes('=') ? [arg.slice(0, arg.indexOf('=')), arg.slice(arg.indexOf('=') + 1)] : [arg, undefined];
    if (flag === '--refresh') refresh = true;
    else if (flag === '--url' || flag === '--key') {
      const value = inline ?? argv[++at];
      if (value === undefined || value === '') throw new Stop(`${flag} needs a value.\n${USAGE}`, 2);
      globals[flag === '--url' ? 'url' : 'key'] = value;
    } else break;
  }
  const rest = argv.slice(at);
  const first = rest[0];
  if (first === 'login') return login(rest.slice(1), globals);
  if (first === 'logout') return logout();
  if (first === undefined || first === '--help' || first === '-h' || (first === 'help' && rest.length === 1)) return overview(globals, refresh);

  const asked = first === 'help' ? rest.slice(1) : rest;
  const firstFlag = asked.findIndex((arg) => arg.startsWith('-'));
  const words = firstFlag === -1 ? asked : asked.slice(0, firstFlag);
  const settings = await settingsFrom(globals);
  const loaded = await loadManifest(settings, refresh);
  const known = (m: CliManifest): boolean => m.commands.some((command) => command.words.join(' ') === words.join(' '));
  const manifest = known(loaded.manifest) || loaded.fresh ? loaded.manifest : (await loadManifest(settings, true)).manifest;
  if (first === 'help' || !known(manifest)) {
    const list = listing(manifest, words);
    if (list !== null && (first === 'help' || firstFlag === -1 || asked.includes('--help'))) {
      io.out(list);
      return 0;
    }
    io.err(`Unknown command "${words.join(' ')}".${list === null ? '' : `\n${list}`}\nmadops help lists the commands.`);
    return 2;
  }

  const call = caller(settings);
  return runCli(rest, {
    manifest,
    call: (tool, input, options) => call(tool, manifest.commands.find((command) => command.tool === tool)?.changes ?? true, input, options),
    io: { stdout: io.out, stderr: io.err },
  });
}

try {
  process.exitCode = await main(process.argv.slice(2));
} catch (error) {
  if (error instanceof Stop) {
    io.err(error.message);
    process.exitCode = error.code;
  } else {
    io.err(`Something went wrong: ${error instanceof Error ? error.message : String(error)}`);
    process.exitCode = 1;
  }
}
