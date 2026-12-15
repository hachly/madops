// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash, hkdfSync } from 'node:crypto';
import { isIP } from 'node:net';
import { APP_ROLE, MIGRATOR_ROLE } from '@mados/db';

export type Role = 'api' | 'worker' | 'all' | 'migrate';

export interface Config {
  role: Role;
  workflowCodeConcurrency: number;
  port: number;
  environment: string;
  production: boolean;
  database: { app: string; migrator: string; admin: string | null; name: string };
  key(purpose: string): Buffer;
  fileOrigin: string;
  appHosts: readonly string[];
  mcpHost: string | null;
  mcpMovedFrom: readonly string[];
  openaiAppsChallenge: string | null;
  hookBase: string;
  previewOrigin: string | undefined;
  sitesDomain: string | undefined;
  payOrigin: string | undefined;
  linkOrigin: string;
  webRoot: string | null;
  vertex: { project: string; regions: string[] } | null;
  relay: { url: string; key: { id: string; secret: string } } | null;
  relayConnectUrl: string | null;
  zitadel: { url: string; systemKey: string | null; audience: string | null } | null;
  edge: boolean;
  trustedProxies: string[];
  neutralDomain: string | null;
  signupHosts: string[];
  signupNotifyEmail: string | null;
  parkedModules: string[];
  sipCarrierAccounts: string[];
  turnstile?: { siteKey: string; secretKey: string };
  umami: { origin: string; websiteId: string } | null;
  setupTokenSha256: string | null;
  billingOff: boolean;
  selfHosted: boolean;
  env: NodeJS.ProcessEnv;
}

function relayFrom(env: Record<string, string | undefined>): Config['relay'] {
  const url = env['MADOS_RELAY_URL'];
  const key = env['MADOS_RELAY_KEY'];
  if (!url && !key) return null;
  const dot = key?.indexOf('.') ?? -1;
  if (!url || !key || dot < 1 || dot === key.length - 1) throw new Error('MADOS_RELAY_URL and MADOS_RELAY_KEY ("<key id>.<secret>") are set together or not at all');
  return { url, key: { id: key.slice(0, dot), secret: key.slice(dot + 1) } };
}

function list(value: string | undefined): string[] {
  return (value ?? '').split(',').map((s) => s.trim()).filter((s) => s !== '');
}

function mcpHost(env: NodeJS.ProcessEnv): string | null {
  const value = env['MADOS_MCP_HOST']?.trim().toLowerCase() ?? '';
  if (value === '') return null;
  if (!/^(?=.{1,253}$)[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)+$/.test(value)) throw new Error(`MADOS_MCP_HOST: ${value} is not a host name`);
  return value;
}

function neutralDomain(env: NodeJS.ProcessEnv, production: boolean): string | null {
  const value = env['MADOS_NEUTRAL_DOMAIN']?.trim().toLowerCase() ?? '';
  if (value === '') {
    if (production) throw new Error('MADOS_NEUTRAL_DOMAIN is not set: neutral Brand hosts, their links and fallback mail need a domain this deployment holds');
    return null;
  }
  if (!/^(?=.{1,253}$)[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)+$/.test(value)) throw new Error(`MADOS_NEUTRAL_DOMAIN: ${value} is not a domain name`);
  return value;
}

const CLIENT_HOSTS = ['MADOS_SITES_DOMAIN', 'MADOS_PREVIEW_ORIGIN', 'MADOS_WEB_SITES_DOMAIN', 'MADOS_WEB_PREVIEW_DOMAIN', 'MADOS_EDITOR_DOMAIN'] as const;

function checkClientHosts(env: NodeJS.ProcessEnv, production: boolean): void {
  if (!production) return;
  for (const name of CLIENT_HOSTS) {
    const value = env[name]?.trim().toLowerCase() ?? '';
    if (value === '') throw new Error(`${name} is not set: in production every host an Agency's clients see must be one this deployment names, under its neutral domain`);
    if (/mados|madops|localhost/i.test(value)) throw new Error(`${name}: ${value} names madOps, madOS or localhost, which an Agency's clients must never see`);
  }
}

function trustedProxies(env: NodeJS.ProcessEnv): string[] {
  const named = [...(env['K_SERVICE'] ? ['169.254.0.0/16'] : []), ...list(env['MADOS_TRUSTED_PROXIES'])];
  for (const entry of named) {
    const [address = '', bits] = entry.split('/');
    const family = isIP(address);
    const max = family === 4 ? 32 : 128;
    if (family === 0 || (bits !== undefined && !(/^[0-9]{1,3}$/.test(bits) && Number(bits) <= max))) throw new Error(`MADOS_TRUSTED_PROXIES: ${entry} is not an address or a CIDR range`);
  }
  return named;
}

function required(env: NodeJS.ProcessEnv, name: string): string {
  const value = env[name];
  if (value === undefined || value === '') throw new Error(`${name} is not set`);
  return value;
}

function setupTokenSha256(env: NodeJS.ProcessEnv): string | null {
  const token = env['MADOS_SETUP_TOKEN']?.trim() ?? '';
  if (token === '') return null;
  if (token.length < 32) throw new Error('MADOS_SETUP_TOKEN must be at least 32 characters (make one with openssl rand -hex 32)');
  return createHash('sha256').update(token, 'utf8').digest('hex');
}

function umamiFrom(env: NodeJS.ProcessEnv): Config['umami'] {
  const host = env['MADOS_UMAMI_HOST']?.trim().toLowerCase() ?? '';
  const websiteId = env['MADOS_UMAMI_WEBSITE_ID']?.trim().toLowerCase() ?? '';
  if (host === '' && websiteId === '') return null;
  if (!/^([a-z0-9]([a-z0-9-]*[a-z0-9])?\.)+[a-z]{2,}$/.test(host)) throw new Error('MADOS_UMAMI_HOST is a host name, such as stats.example.com, set with MADOS_UMAMI_WEBSITE_ID');
  if (!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(websiteId)) throw new Error("MADOS_UMAMI_WEBSITE_ID is the website's id as Umami shows it, set with MADOS_UMAMI_HOST");
  return { origin: `https://${host}`, websiteId };
}

function roleUrl(env: NodeJS.ProcessEnv, role: string, password: string, name: string): string {
  const socket = env['MADOS_DB_SOCKET'];
  const auth = `${encodeURIComponent(role)}:${encodeURIComponent(password)}`;
  if (socket) return `postgres://${auth}@localhost:5432/${encodeURIComponent(name)}?host=${encodeURIComponent(socket)}`;
  const host = env['MADOS_DB_HOST'] ?? '127.0.0.1';
  const port = env['MADOS_DB_PORT'] ?? '5432';
  return `postgres://${auth}@${host}:${port}/${encodeURIComponent(name)}`;
}

export function readConfig(env: NodeJS.ProcessEnv, role: Role): Config {
  const siteKey = env['MADOS_TURNSTILE_SITE_KEY']?.trim();
  const secretKey = env['MADOS_TURNSTILE_SECRET_KEY']?.trim();
  if (Boolean(siteKey) !== Boolean(secretKey)) throw new Error('Set MADOS_TURNSTILE_SITE_KEY and MADOS_TURNSTILE_SECRET_KEY together.');
  const production = env['NODE_ENV'] === 'production';
  const name = env['MADOS_DB_NAME'] ?? 'mados';
  const app = env['DATABASE_APP_URL'] ?? roleUrl(env, APP_ROLE, required(env, 'MADOS_DB_APP_PASSWORD'), name);
  const migrator = env['DATABASE_MIGRATOR_URL'] ?? roleUrl(env, MIGRATOR_ROLE, required(env, 'MADOS_DB_MIGRATOR_PASSWORD'), name);
  const adminPassword = env['MADOS_DB_ADMIN_PASSWORD'];
  const admin = env['DATABASE_URL'] ?? (adminPassword ? roleUrl(env, env['MADOS_DB_ADMIN_USER'] ?? 'mados_admin', adminPassword, 'postgres') : null);

  const seedText = env['MADOS_KEY_SEED'];
  if (production && !seedText) throw new Error('MADOS_KEY_SEED is not set: every signed link would change with each restart');
  const seed = seedText ? Buffer.from(seedText, 'base64') : Buffer.from('mados development key seed: never for production');
  if (seedText && seed.length < 32) throw new Error('MADOS_KEY_SEED must be at least 32 bytes, base64');

  const workflowCodeConcurrency = Number(env['MADOS_WORKFLOW_CODE_CONCURRENCY'] ?? 4);
  if (!Number.isSafeInteger(workflowCodeConcurrency) || workflowCodeConcurrency < 1) throw new Error('MADOS_WORKFLOW_CODE_CONCURRENCY must be a positive integer');

  checkClientHosts(env, production);
  const fileOrigin = env['MADOS_FILE_ORIGIN'] ?? 'http://localhost:8080';
  const vertexProject = env['VERTEX_PROJECT'];
  const zitadelUrl = env['ZITADEL_URL'];
  return {
    role,
    workflowCodeConcurrency,
    port: Number(env['PORT'] ?? 8080),
    environment: env['MADOS_ENVIRONMENT'] ?? 'local',
    production,
    database: { app, migrator, admin, name },
    key: (purpose) => Buffer.from(hkdfSync('sha256', seed, Buffer.alloc(0), `mados:${purpose}`, 32)),
    fileOrigin,
    appHosts: list(env['MADOS_APP_HOSTS']),
    mcpHost: mcpHost(env),
    mcpMovedFrom: list(env['MADOS_MCP_MOVED_FROM']).map((h) => h.toLowerCase()),
    openaiAppsChallenge: env['MADOS_OPENAI_APPS_CHALLENGE']?.trim() || null,
    hookBase: env['MADOS_HOOK_BASE'] ?? fileOrigin,
    previewOrigin: env['MADOS_PREVIEW_ORIGIN'],
    sitesDomain: env['MADOS_SITES_DOMAIN'],
    payOrigin: env['MADOS_PAY_ORIGIN'],
    linkOrigin: env['MADOS_LINK_ORIGIN'] ?? fileOrigin,
    webRoot: env['MADOS_WEB_ROOT'] ?? null,
    vertex: vertexProject ? { project: vertexProject, regions: list(env['VERTEX_REGIONS'] || 'global') } : null,
    relay: relayFrom(env),
    relayConnectUrl: env['MADOS_RELAY_CONNECT_URL']?.trim() || null,
    zitadel: zitadelUrl ? { url: zitadelUrl, systemKey: env['ZITADEL_SYSTEM_API_KEY'] || null, audience: env['ZITADEL_AUDIENCE'] || null } : null,
    edge: env['MADOS_EDGE'] === 'on',
    trustedProxies: trustedProxies(env),
    neutralDomain: neutralDomain(env, production),
    ...(siteKey && secretKey ? { turnstile: { siteKey, secretKey } } : {}),
    signupHosts: list(env['MADOS_SIGNUP_HOSTS']).map((h) => h.toLowerCase()),
    signupNotifyEmail: env['MADOS_SIGNUP_NOTIFY_EMAIL']?.trim() || null,
    parkedModules: list(env['MADOS_PARKED_MODULES']).map((m) => m.toLowerCase()),
    sipCarrierAccounts: list(env['MADOS_SIP_CARRIER_ACCOUNTS']).map((a) => a.toLowerCase()),
    umami: umamiFrom(env),
    setupTokenSha256: setupTokenSha256(env),
    billingOff: (env['MADOS_BILLING'] ?? 'off') === 'off',
    selfHosted: env['MADOS_ENVIRONMENT'] === 'selfhost',
    env,
  };
}
