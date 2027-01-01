// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { randomUUID } from 'node:crypto';
import { mkdir, readFile, readdir, rename, rm, writeFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import path from 'node:path';

export interface Settings {
  url: string;
  key: string;
  subAccountId?: string;
}

export class Stop extends Error {
  readonly exit: number;
  readonly kind: string;
  constructor(message: string, exit: number, kind = exit === 2 ? 'usage' : 'network') {
    super(message);
    this.exit = exit;
    this.kind = kind;
  }
}

export function fromEnv(name: 'URL' | 'API_KEY' | 'SUB_ACCOUNT' | 'CONFIG_DIR' | 'CACHE_DIR'): string | undefined {
  return process.env[`MADOPS_${name}`] || process.env[`MADOS_${name}`] || undefined;
}

function folders(chosen: string | undefined, xdg: string, windows: string, fallback: string, inside = ''): [string, ...string[]] {
  if (chosen) return [chosen];
  const base = process.env[xdg] || (process.platform === 'win32' && process.env[windows]) || path.join(homedir(), fallback);
  const tail = base === process.env[windows] ? inside : '';
  return [path.join(base, 'madops', tail), path.join(base, 'mados', tail)];
}

const configFiles = (): [string, ...string[]] =>
  folders(fromEnv('CONFIG_DIR'), 'XDG_CONFIG_HOME', 'APPDATA', '.config').map((folder) => path.join(folder, 'config.json')) as [string, ...string[]];
const cacheDirs = (): [string, ...string[]] => folders(fromEnv('CACHE_DIR'), 'XDG_CACHE_HOME', 'LOCALAPPDATA', '.cache', 'cache');

export const cacheDir = (): string => cacheDirs()[0];

export async function savedSettings(): Promise<Partial<Settings>> {
  for (const file of configFiles()) {
    let text: string;
    try {
      text = await readFile(file, 'utf8');
    } catch (error) {
      if (['ENOENT', 'ENOTDIR'].includes((error as NodeJS.ErrnoException).code ?? '')) continue;
      throw new Stop(`Could not read ${file} (${(error as NodeJS.ErrnoException).code ?? 'unknown'}).`, 1, 'settings');
    }
    let saved: unknown;
    try {
      saved = JSON.parse(text);
    } catch {
      saved = undefined;
    }
    if (saved === null || typeof saved !== 'object') throw new Stop(`${file} is damaged. Run madops login to write it again.`, 1, 'settings');
    const { url, key, subAccountId } = saved as Record<string, unknown>;
    return {
      ...(typeof url === 'string' ? { url } : {}),
      ...(typeof key === 'string' ? { key } : {}),
      ...(typeof subAccountId === 'string' ? { subAccountId } : {}),
    };
  }
  return {};
}

export async function saveSettings(settings: Settings): Promise<string> {
  const [file] = configFiles();
  const draft = `${file}.${randomUUID()}`;
  try {
    await mkdir(path.dirname(file), { recursive: true, mode: 0o700 });
    await writeFile(draft, `${JSON.stringify(settings, null, 2)}\n`, { mode: 0o600, flag: 'wx' });
    await rename(draft, file);
  } catch (error) {
    await rm(draft, { force: true }).catch(() => undefined);
    throw new Stop(`Could not write ${file} (${(error as NodeJS.ErrnoException).code ?? 'unknown'}). Set MADOPS_CONFIG_DIR to a folder you can write to, or use MADOPS_API_KEY instead of madops login.`, 1, 'settings');
  }
  return file;
}

export async function forgetSettings(): Promise<void> {
  for (const file of configFiles()) await rm(file, { force: true });
  for (const folder of cacheDirs()) {
    const names = await readdir(folder).catch(() => []);
    for (const name of names) if (/^manifest-[0-9a-f]+\.json$/.test(name)) await rm(path.join(folder, name), { force: true });
  }
}

const LOCAL = new Set(['localhost', '127.0.0.1', '[::1]']);

export function apiUrl(raw: string): string {
  const given = raw.trim();
  if (!given) throw new Stop('Give the address of your madOps server, or leave out --url and MADOPS_URL for madOps Cloud.', 2);
  const bare = !/^[a-z][a-z0-9+.-]*:\/\//i.test(given);
  let url: URL;
  try {
    url = new URL(bare ? `https://${given}` : given);
    if (!url.hostname || (bare && !/[.:]/.test(given) && given !== 'localhost')) throw new Error('no host');
  } catch {
    throw new Stop(`"${given}" is not a web address. Give the one you open madOps at, such as https://app.youragency.com.`, 2);
  }
  const local = LOCAL.has(url.hostname);
  if (bare && local) url = new URL(`http://${given}`);
  if (url.username || url.password) throw new Stop('The address must not hold a user name or password.', 2);
  if (url.protocol !== 'https:' && !(url.protocol === 'http:' && local)) {
    throw new Stop(`${given} must start with https:// (http:// only for this computer), so the key never crosses the network in clear.`, 2);
  }
  url.search = '';
  url.hash = '';
  return url.href.replace(/\/+$/, '');
}

export function apiKey(raw: string): string {
  const key = raw.trim();
  if (!/^[\x21-\x7e]+$/.test(key)) throw new Stop('That is not a key: it is empty, or has spaces or letters no key has. Copy it again from Settings, API keys.', 2);
  return key;
}
