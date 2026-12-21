// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { spawnSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';

const ROOT = path.resolve(import.meta.dirname, '../..');
const COMPOSE = path.join(ROOT, 'selfhost/compose.yaml');
const GOOGLE_COMPOSE = path.join(ROOT, 'selfhost/compose.google.yaml');
const GOOGLE_HOST_FILE = 'MADOS_GOOGLE_CREDENTIALS_FILE';
const EXAMPLE = readFileSync(path.join(ROOT, 'selfhost/.env.example'), 'utf8');
const COMPOSE_TEXT = readFileSync(COMPOSE, 'utf8');

const SET_IN_EXAMPLE = [...EXAMPLE.matchAll(/^([A-Z][A-Z0-9_]*)=/gm)].map((m) => m[1] ?? '');
const DOCUMENTED = [...EXAMPLE.matchAll(/^# ([A-Z][A-Z0-9_]*)=/gm)].map((m) => m[1] ?? '').filter((name) => name !== GOOGLE_HOST_FILE);
const PROVIDER_BLOCK = /^x-provider-env: &provider-env\n((?: {2}.*\n|\n)*)/m.exec(COMPOSE_TEXT)?.[1] ?? '';
const PASSED = [...PROVIDER_BLOCK.matchAll(/^ {2}([A-Z][A-Z0-9_]*):/gm)].map((m) => m[1] ?? '');
const BY_NAME = [...PROVIDER_BLOCK.matchAll(/^ {2}([A-Z][A-Z0-9_]*):\s*$/gm)].map((m) => m[1] ?? '');
const APP_DEFAULTED = ['MADOS_SIGNUP_HOSTS'];
const REQUIRED = [...new Set([...COMPOSE_TEXT.matchAll(/\$\{([A-Z][A-Z0-9_]*):\?/g)].map((m) => m[1] ?? ''))];

const NOT_THE_APPS = ['POSTGRES_PASSWORD', 'ZITADEL_MASTERKEY', 'ZITADEL_DB_PASSWORD', 'ZITADEL_ADMIN_PASSWORD', 'MADOS_FIRST_RUN_OWNER_PASSWORD'];

let dir: string;
beforeAll(() => {
  dir = mkdtempSync(path.join(tmpdir(), 'attack-selfhost-compose-'));
});
afterAll(() => {
  rmSync(dir, { recursive: true, force: true });
});

const canary = (name: string) => `canary${randomBytes(6).toString('hex')}${name.toLowerCase().replace(/_/g, '')}`;

function envFile(extra: Record<string, string> = {}, without: readonly string[] = []): { file: string; values: Record<string, string> } {
  const values: Record<string, string> = {};
  for (const name of SET_IN_EXAMPLE) {
    if (without.includes(name)) continue;
    values[name] = name === 'MADOS_APP_HOST' ? 'localhost' : name === 'MADOS_BIND_ADDRESS' ? '127.0.0.1' : name === 'MADOS_NEUTRAL_DOMAIN' ? 'agencies.example' : canary(name);
  }
  const file = path.join(dir, `env-${randomBytes(4).toString('hex')}`);
  const lines = [...Object.entries(values).map(([k, v]) => `${k}=${v}`), ...Object.entries(extra).map(([k, v]) => `${k}=${v}`)];
  writeFileSync(file, `${lines.join('\n')}\n`);
  return { file, values };
}

interface Rendered {
  status: number | null;
  stderr: string;
  services: Record<string, { environment?: Record<string, string | null>; env_file?: unknown; image?: string; ports?: { host_ip: string; target: number; protocol: string; published: string }[]; secrets?: { source: string; target: string }[]; volumes?: { source: string }[] }>;
  secrets: Record<string, { file?: string }>;
  configs: Record<string, { content?: string }>;
  networks: Record<string, { internal?: boolean }>;
}

function render(file: string, shell: Record<string, string> = {}, ...overlays: string[]): Rendered {
  const out = spawnSync('docker', ['compose', '-f', COMPOSE, ...overlays.flatMap((overlay) => ['-f', overlay]), '--env-file', file, 'config', '--format', 'json'], {
    encoding: 'utf8',
    env: { PATH: process.env['PATH'] ?? '/usr/bin:/bin', HOME: dir, DOCKER_CONFIG: path.join(dir, '.docker'), ...shell },
  });
  if (out.error) throw new Error(`docker compose could not run here: ${out.error.message}`);
  const config = out.status === 0 ? JSON.parse(out.stdout) as Omit<Rendered, 'stderr' | 'status'> : undefined;
  const services = config?.services ?? {};
  for (const service of Object.values(services)) {
    for (const [k, v] of Object.entries(service.environment ?? {})) if (typeof v === 'string' && service.environment) service.environment[k] = v.replaceAll('$$', '$');
  }
  return { status: out.status, stderr: out.stderr, services, secrets: config?.secrets ?? {}, configs: config?.configs ?? {}, networks: config?.networks ?? {} };
}

describe('selfhost/compose.yaml, as Docker Compose reads it', () => {
  it('passes a provider setting set in selfhost/.env as written, gives one not set no value, and never passes a name it does not list', () => {
    const password = `pa$$ w0rd #${randomBytes(3).toString('hex')}`;
    const { file } = envFile({ MADOS_SMTP_HOST: 'smtp.baysidedental.example', MADOS_SMTP_PASSWORD: `'${password}'`, MADOS_SMTP_FROM: 'no-reply@baysidedental.example', TWILIO_ACCOUNT_SID: 'AC0123', MADOS_NOT_A_SETTING: 'canaryundeclared', MADOS_SMTP_HOSTNAME: 'canarylookalike' });
    const r = render(file);
    expect(r.status, r.stderr).toBe(0);
    const app = r.services['app']?.environment ?? {};
    expect(app['MADOS_SMTP_HOST']).toBe('smtp.baysidedental.example');
    expect(app['MADOS_SMTP_PASSWORD']).toBe(password);
    expect(app['MADOS_SMTP_FROM']).toBe('no-reply@baysidedental.example');
    expect(app['TWILIO_ACCOUNT_SID']).toBe('AC0123');
    expect(BY_NAME).toEqual(PASSED);
    for (const name of DOCUMENTED.filter((n) => !['MADOS_SMTP_HOST', 'MADOS_SMTP_PASSWORD', 'MADOS_SMTP_FROM', 'TWILIO_ACCOUNT_SID', ...APP_DEFAULTED].includes(n))) {
      expect(app[name], name).toBeNull();
    }
    expect(Object.keys(app)).not.toContain('MADOS_NOT_A_SETTING');
    expect(Object.keys(app)).not.toContain('MADOS_SMTP_HOSTNAME');
    expect(Object.values(app).some((v) => v === 'canaryundeclared' || v === 'canarylookalike')).toBe(false);
    for (const name of ['app', 'migrate', 'first-run']) expect(PASSED.every((n) => n in (r.services[name]?.environment ?? {})), name).toBe(true);
  });

  it('no service reads selfhost/.env whole, and none of Postgres\'s or sign-in\'s own secrets is in any value of the app\'s environment', () => {
    const { file, values } = envFile({ MADOS_SMTP_HOST: 'smtp.baysidedental.example', MADOS_SMTP_FROM: 'no-reply@baysidedental.example' });
    const r = render(file);
    expect(r.status, r.stderr).toBe(0);
    expect(Object.entries(r.services).filter(([, s]) => s.env_file !== undefined).map(([name]) => name)).toEqual([]);
    expect(COMPOSE_TEXT).not.toMatch(/^\s*env_file\s*:/m);
    const app = Object.values(r.services['app']?.environment ?? {}).filter((v): v is string => typeof v === 'string');
    for (const name of NOT_THE_APPS) {
      const secret = values[name];
      expect(secret, `${name} is in .env.example`).toBeDefined();
      expect(app.filter((v) => v.includes(secret ?? '')), name).toEqual([]);
    }
    expect(r.services['postgres']?.environment?.['POSTGRES_PASSWORD']).toBe(values['POSTGRES_PASSWORD']);
    expect(r.services['zitadel']?.environment?.['ZITADEL_MASTERKEY']).toBe(values['ZITADEL_MASTERKEY']);
    for (const step of ['migrate', 'first-run']) {
      expect(r.services[step]?.environment?.['MADOS_DB_ADMIN_PASSWORD'], step).toBe(values['POSTGRES_PASSWORD']);
      expect(r.services[step]?.environment?.['MADOS_DB_ZITADEL_PASSWORD'], step).toBe(values['ZITADEL_DB_PASSWORD']);
      expect(Object.values(r.services[step]?.environment ?? {}), step).not.toContain(values['ZITADEL_MASTERKEY']);
      expect(Object.values(r.services[step]?.environment ?? {}), step).not.toContain(values['ZITADEL_ADMIN_PASSWORD']);
    }
    expect(r.services['first-run']?.environment?.['MADOS_FIRST_RUN_OWNER_PASSWORD']).toBe(values['MADOS_FIRST_RUN_OWNER_PASSWORD']);
  });

  it('uses Google credentials only with the optional overlay and grants the file only to the app', () => {
    const marker = canary('synthetic_google_document');
    const hostFile = path.join(dir, 'dummy credentials.json');
    writeFileSync(hostFile, JSON.stringify({ fake: marker }));
    expect(EXAMPLE).toContain(`# ${GOOGLE_HOST_FILE}=`);
    const { file } = envFile({ [GOOGLE_HOST_FILE]: hostFile });
    const ordinary = render(file);
    expect(ordinary.status, ordinary.stderr).toBe(0);
    expect(ordinary.secrets).not.toHaveProperty('google_credentials');
    expect(ordinary.services['app']?.environment).not.toHaveProperty('GOOGLE_APPLICATION_CREDENTIALS');

    const withFile = render(file, {}, GOOGLE_COMPOSE);
    expect(withFile.status, withFile.stderr).toBe(0);
    expect(withFile.secrets['google_credentials']?.file).toBe(hostFile);
    const target = withFile.services['app']?.environment?.['GOOGLE_APPLICATION_CREDENTIALS'];
    expect(target).toBe('/run/secrets/google_credentials');
    for (const [service, settings] of Object.entries(withFile.services)) {
      const mounts = (settings.secrets ?? []).filter((secret) => secret.source === 'google_credentials');
      if (service === 'app') {
        expect(mounts.map((secret) => path.posix.resolve('/run/secrets', secret.target))).toEqual([target]);
      } else {
        expect(mounts, service).toEqual([]);
        expect(settings.environment ?? {}, service).not.toHaveProperty('GOOGLE_APPLICATION_CREDENTIALS');
      }
      expect(settings.volumes?.some((volume) => volume.source === hostFile) ?? false, service).toBe(false);
      const env = settings.environment ?? {};
      expect(env, service).not.toHaveProperty(GOOGLE_HOST_FILE);
      expect(JSON.stringify(env), service).not.toContain(hostFile);
      expect(JSON.stringify(env), service).not.toContain(marker);
    }
    for (const missing of [envFile().file, envFile({ [GOOGLE_HOST_FILE]: '' }).file]) {
      const refused = render(missing, {}, GOOGLE_COMPOSE);
      expect(refused.status).not.toBe(0);
      expect(refused.stderr).toContain(GOOGLE_HOST_FILE);
    }
  });

  it('rooms use the public signaling URL for participants and the private control address for the app; voice is a second opt-in', () => {
    const address = '192.0.2.22';
    const host = 'rtc.example.test';
    const signingKey = canary('worker_event');
    const redisPassword = canary('room_store');
    const credentials = path.join(dir, 'voice credentials.json');
    writeFileSync(credentials, '{}');
    const { file } = envFile({
      MADOS_LIVEKIT_NODE_IP: address, MADOS_LIVEKIT_HOST: host, MADOS_LIVEKIT_REDIS_PASSWORD: redisPassword,
      LIVEKIT_API_KEY: canary('room_key'), LIVEKIT_API_SECRET: canary('room_secret'), VOICE_EVENT_SECRET: signingKey,
      GOOGLE_CLOUD_PROJECT: 'synthetic-voice', [GOOGLE_HOST_FILE]: credentials,
    });
    const overlay = (name: string) => path.join(ROOT, 'selfhost', name);
    const rooms = overlay('compose.livekit.yaml');
    const voice = overlay('compose.voice.yaml');
    const ordinary = render(file);
    expect(ordinary.status, ordinary.stderr).toBe(0);
    expect(ordinary.services).not.toHaveProperty('livekit');
    const hosted = render(file, {}, rooms);
    expect(hosted.status, hosted.stderr).toBe(0);
    expect(hosted.services).not.toHaveProperty('voice-worker');
    expect(hosted.services).not.toHaveProperty('sip');
    expect(hosted.services['app']?.environment).toMatchObject({ LIVEKIT_URL: `wss://${host}`, LIVEKIT_API_URL: 'http://livekit:7880' });
    expect(hosted.services['livekit']?.ports?.map((port) => [port.host_ip, port.target, port.protocol, port.published])).toEqual([
      ['127.0.0.1', 7881, 'tcp', '7881'], ['127.0.0.1', 7882, 'udp', '7882'],
    ]);
    expect(hosted.configs['livekit-server']?.content).toContain(address);
    expect(hosted.networks['livekit-store']?.internal).toBe(true);
    expect(hosted.services['livekit-redis']?.ports ?? []).toEqual([]);

    const full = render(file, {}, rooms, voice);
    expect(full.status, full.stderr).toBe(0);
    expect(full.services['app']?.environment?.['VOICE_WORKER_URL']).toBe('http://voice-worker:8080');
    expect(full.services['voice-worker']?.environment).toMatchObject({
      LIVEKIT_URL: 'ws://livekit:7880', VOICE_EVENT_SECRET: signingKey, VOICE_EVENTS_URL: 'http://app:8080/live-ai-agents/rooms/receive',
    });
    expect(full.services['voice-worker']?.ports ?? []).toEqual([]);
    expect(full.services['voice-worker']?.environment).not.toHaveProperty('GOOGLE_APPLICATION_CREDENTIALS');
    expect(full.services).not.toHaveProperty('sip-setup');
    for (const name of ['livekit', 'livekit-redis', 'sip']) expect(full.services[name]?.image, name).toMatch(/@sha256:[a-f0-9]{64}$/);
    const ports = full.services['sip']?.ports ?? [];
    expect(ports.every((port) => port.host_ip === '127.0.0.1' && port.published === String(port.target))).toBe(true);
    expect(ports.filter((port) => port.protocol === 'tcp').map((port) => port.target)).toEqual([5060]);
    expect(ports.filter((port) => port.protocol === 'udp').map((port) => port.target)).toEqual([5060, ...Array.from({ length: 100 }, (_, i) => 10000 + i)]);
    const withCredentials = render(file, {}, rooms, voice, overlay('compose.voice-google.yaml'));
    expect(withCredentials.status, withCredentials.stderr).toBe(0);
    expect(withCredentials.secrets['google_credentials']?.file).toBe(credentials);
    expect(Object.entries(withCredentials.services).filter(([, svc]) => svc.secrets?.some((mount) => mount.source === 'google_credentials')).map(([name]) => name)).toEqual(['voice-worker']);
    expect(withCredentials.services['voice-worker']?.environment?.['GOOGLE_APPLICATION_CREDENTIALS']).toBe('/run/secrets/google_credentials');
    expect(JSON.stringify(full.services['caddy']?.environment)).not.toContain(signingKey);
    expect(JSON.stringify(full.services['app']?.environment)).not.toContain(redisPassword);
  });

  it('stops, naming it, without each value it requires', () => {
    expect([...REQUIRED].sort()).toEqual([
      'LIVE_TOKEN_SECRET',
      'MADOS_DB_APP_PASSWORD',
      'MADOS_DB_MIGRATOR_PASSWORD',
      'MADOS_KEY_SEED',
      'MADOS_NEUTRAL_DOMAIN',
      'MADOS_SECRETS_KEYS',
      'POSTGRES_PASSWORD',
      'ZITADEL_ADMIN_PASSWORD',
      'ZITADEL_DB_PASSWORD',
      'ZITADEL_MASTERKEY',
      'ZITADEL_SYSTEM_API_KEY',
      'ZITADEL_SYSTEM_API_PUBLIC_KEY',
    ]);
    for (const name of REQUIRED) {
      const { file } = envFile({}, [name]);
      const r = render(file);
      expect(r.status, `${name} left out`).not.toBe(0);
      expect(r.stderr, name).toContain(name);
    }
    const { file } = envFile({ MADOS_KEY_SEED: '' }, ['MADOS_KEY_SEED']);
    const r = render(file);
    expect(r.status).not.toBe(0);
    expect(r.stderr).toContain('MADOS_KEY_SEED');
  });

  it('documents in selfhost/.env.example every provider setting it passes, and passes every one documented there', () => {
    expect(PASSED.length).toBeGreaterThan(100);
    expect(PASSED.filter((name) => !DOCUMENTED.includes(name) && !SET_IN_EXAMPLE.includes(name))).toEqual([]);
    const appOwn = new Set(Object.keys(render(envFile().file).services['app']?.environment ?? {}));
    expect(DOCUMENTED.filter((name) => !appOwn.has(name))).toEqual([]);
  });
});
