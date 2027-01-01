// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { generateKeyPairSync, randomBytes, sign, type KeyObject } from 'node:crypto';
import type { HttpAnswer } from './fakes-http.ts';
import type { Harness } from './index.ts';

const { publicKey, privateKey } = generateKeyPairSync('ed25519');
const CLIENT = '900000000000000001';
const SECRET = 'discord-client-secret';
const BOT_TOKEN = 'discord-bot-token';
const HOOKS = 'https://hooks.mados.test';

export const DISCORD_ENV = {
  MADOS_DISCORD_CLIENT_ID: CLIENT,
  MADOS_DISCORD_CLIENT_SECRET: SECRET,
  MADOS_DISCORD_PUBLIC_KEY: publicKey.export({ format: 'der', type: 'spki' }).subarray(-32).toString('hex'),
  MADOS_DISCORD_BOT_TOKEN: BOT_TOKEN,
  MADOS_HOOK_BASE: HOOKS,
};

const VIEW = 1024n;
const SEND = 2048n;
const NONCE_MS = 3 * 60_000;

interface Channel {
  id: string;
  name: string;
  type: number;
  parent_id: string | null;
  position: number;
  permission_overwrites: { id: string; type: number; allow: string; deny: string }[];
}
interface Guild {
  id: string;
  name: string;
  in: boolean;
  channels: Channel[];
}
export interface Posted {
  id: string;
  channel: string;
  guild: string;
  text: string;
  pinged: string[];
  buttons: { label: string; url: string }[];
}

export type FakeDiscord = ReturnType<typeof createFakeDiscord>;

export function createFakeDiscord(h: Harness) {
  const guilds = new Map<string, Guild>();
  const codes = new Map<string, string | null>();
  const posted: (Posted & { nonce: string; at: number })[] = [];
  let ids = 1000;
  let losing = 0;
  let failing = 0;
  let slowing = 0;
  let tokenTaken = true;
  let trouble: HttpAnswer | null = null;
  const next = () => `${800_000_000_000_000_000n + BigInt(++ids)}`;
  const refuse = (status: number, code: number, message: string): HttpAnswer => ({ status, body: { code, message } });
  const byChannel = (id: string) => [...guilds.values()].map((guild) => ({ guild, channel: guild.channels.find((c) => c.id === id) })).find((one) => one.channel !== undefined);
  const missing = (channel: Channel, bit: bigint) => channel.permission_overwrites.some((rule) => (BigInt(rule.deny) & bit) !== 0n);

  const pings = (message: { content: string; allowed_mentions?: { parse?: string[] } }): string[] => {
    const kinds: [string, RegExp][] = [['everyone', /@everyone|@here/g], ['roles', /<@&\d+>/g], ['users', /<@!?\d+>/g]];
    return kinds.flatMap(([kind, found]) => (message.allowed_mentions?.parse?.includes(kind) ?? message.allowed_mentions === undefined) ? [...message.content.matchAll(found)].map((m) => m[0]) : []);
  };

  const post = async (request: Request, guild: Guild, channel: Channel): Promise<HttpAnswer> => {
    if (missing(channel, SEND)) return refuse(403, 50013, 'Missing Permissions');
    if (failing > 0) {
      failing--;
      return { status: 500, body: {} };
    }
    if (losing === 0 && slowing > 0) {
      slowing--;
      return { status: 429, headers: { 'retry-after': '1' }, body: { message: 'You are being rate limited.', retry_after: 1, global: false } };
    }
    const message = (await request.json()) as { content: string; nonce?: string; enforce_nonce?: boolean; allowed_mentions?: { parse?: string[] }; components?: { components: { label: string; url: string; type: number; style: number }[] }[] };
    if (message.content.trim() === '') return refuse(400, 50006, 'Cannot send an empty message');
    if (message.content.length > 2000 || (message.nonce ?? '').length > 25) return refuse(400, 50035, 'Invalid Form Body');
    let made = message.enforce_nonce ? posted.find((one) => one.nonce === message.nonce && one.channel === channel.id && one.at > h.clock.now() - NONCE_MS) : undefined;
    if (!made) {
      made = { id: next(), channel: channel.id, guild: guild.id, text: message.content, pinged: pings(message), buttons: (message.components ?? []).flatMap((row) => row.components.map(({ label, url }) => ({ label, url }))), nonce: message.nonce ?? '', at: h.clock.now() };
      posted.push(made);
    }
    if (losing > 0) {
      losing--;
      return { refuse: true };
    }
    return { status: 200, body: { id: made.id, channel_id: channel.id, content: made.text } };
  };

  h.fakes.http.serve('discord.com', async (request) => {
    const path = new URL(request.url).pathname.replace(/^\/api\/v10/, '');
    if (path === '/oauth2/token') {
      const form = new URLSearchParams(await request.text());
      if (form.get('client_id') !== CLIENT || form.get('client_secret') !== SECRET) return { status: 401, body: { error: 'invalid_client' } };
      const code = form.get('code') ?? '';
      const guild = codes.get(code);
      if (guild === undefined) return { status: 400, body: { error: 'invalid_grant' } };
      codes.delete(code);
      const added = guild === null ? undefined : guilds.get(guild);
      return { status: 200, body: { token_type: 'Bearer', access_token: `person-${randomBytes(6).toString('hex')}`, expires_in: 604800, refresh_token: 'person-refresh', scope: '', ...(added ? { guild: { id: added.id, name: added.name } } : {}) } };
    }
    if (trouble) return trouble;
    if (!tokenTaken || request.headers.get('authorization') !== `Bot ${BOT_TOKEN}`) return refuse(401, 0, '401: Unauthorized');
    if (path === '/users/@me') return { status: 200, body: { id: CLIENT, bot: true } };
    const leaving = /^\/users\/@me\/guilds\/(\d+)$/.exec(path);
    if (leaving && request.method === 'DELETE') {
      const guild = guilds.get(leaving[1]!);
      if (!guild?.in) return refuse(404, 10004, 'Unknown Guild');
      guild.in = false;
      return { status: 204 };
    }
    const inGuild = /^\/guilds\/(\d+)(\/channels|\/members\/\d+)?$/.exec(path);
    if (inGuild) {
      const guild = guilds.get(inGuild[1]!);
      if (!guild) return refuse(404, 10004, 'Unknown Guild');
      if (!guild.in) return refuse(403, 50001, 'Missing Access');
      if (inGuild[2] === '/channels') return { status: 200, body: guild.channels };
      if (inGuild[2]) return { status: 200, body: { user: { id: CLIENT }, roles: ['77'] } };
      return { status: 200, body: { id: guild.id, name: guild.name, roles: [{ id: guild.id, permissions: '0' }, { id: '77', permissions: String(VIEW | SEND) }] } };
    }
    const inChannel = /^\/channels\/(\d+)(\/messages)?$/.exec(path);
    const found = inChannel ? byChannel(inChannel[1]!) : undefined;
    if (!found?.channel) return refuse(404, 10003, 'Unknown Channel');
    if (!found.guild.in || missing(found.channel, VIEW)) return refuse(403, 50001, 'Missing Access');
    if (inChannel?.[2] && request.method === 'POST') return post(request, found.guild, found.channel);
    return { status: 200, body: { ...found.channel, guild_id: found.guild.id } };
  });

  return {
    posted,
    in: (guild: string) => guilds.get(guild)?.in === true,
    guild(name: string, channels: readonly string[] = ['sales', 'alerts']): string {
      const id = next();
      guilds.set(id, { id, name, in: false, channels: channels.map((channel, position) => ({ id: next(), name: channel, type: 0, parent_id: null, position, permission_overwrites: [] })) });
      return id;
    },
    channel: (guild: string, name: string) => guilds.get(guild)!.channels.find((c) => c.name === name)!,
    addChannel(guild: string, channel: Partial<Channel> & { name: string }): string {
      const id = next();
      guilds.get(guild)!.channels.push({ id, type: 0, parent_id: null, position: 50, permission_overwrites: [], ...channel });
      return id;
    },
    deleteChannel(guild: string, name: string) {
      const one = guilds.get(guild)!;
      one.channels = one.channels.filter((c) => c.name !== name);
    },
    close(guild: string, name: string, bit: 'view' | 'send') {
      this.channel(guild, name).permission_overwrites = [{ id: CLIENT, type: 1, allow: '0', deny: String(bit === 'view' ? VIEW : SEND) }];
    },
    open(guild: string, name: string) {
      this.channel(guild, name).permission_overwrites = [];
    },
    approve(guild: string | null): string {
      const code = `code-${randomBytes(8).toString('hex')}`;
      if (guild !== null) guilds.get(guild)!.in = true;
      codes.set(code, guild);
      return code;
    },
    kick(guild: string) {
      guilds.get(guild)!.in = false;
    },
    loseAnswers(times: number) {
      losing = times;
    },
    failPosts(times: number) {
      failing = times;
    },
    slowPosts(times: number) {
      slowing = times;
    },
    answer(always: HttpAnswer | null) {
      trouble = always;
    },
    takeToken(yes: boolean) {
      tokenTaken = yes;
    },
    async interact(event: object, { key = privateKey, at = h.clock.now(), sent }: { key?: KeyObject; at?: number; sent?: string } = {}): Promise<Response> {
      const body = JSON.stringify(event);
      const timestamp = String(Math.floor(at / 1000));
      const signature = sign(null, Buffer.from(timestamp + body), key).toString('hex');
      return h.api.fetch(new Request(`${HOOKS}/discord/interactions`, { method: 'POST', body: sent ?? body, headers: { 'content-type': 'application/json', 'x-signature-timestamp': timestamp, 'x-signature-ed25519': signature } }));
    },
  };
}

const running = new WeakMap<Harness, FakeDiscord>();

export function discordOf(h: Harness): FakeDiscord {
  const discord = running.get(h) ?? createFakeDiscord(h);
  running.set(h, discord);
  return discord;
}
