// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Driver } from './drivers.ts';
import type { FakeRelay } from './fakes-relay.ts';

const CHANNELS: readonly unknown[] = ['whatsapp', 'facebook', 'instagram'];
const SOCIAL_TOOLS: readonly string[] = ['social-accounts.connect', 'social-accounts.invites.connect'];

interface SignedIn {
  code?: string;
  state?: string;
}

export async function backFromRelay(relay: FakeRelay, link: string, code: string): Promise<SignedIn> {
  const page = new URL(link);
  page.searchParams.set('code', code);
  const back = new URL((await relay.fetch(new Request(page))).headers.get('location') ?? 'https://none.invalid/').searchParams;
  return Object.fromEntries(['code', 'state'].flatMap((name) => (back.has(name) ? [[name, back.get(name)]] : [])));
}

interface Connecting {
  channel?: unknown;
  network?: unknown;
  invite?: unknown;
  code?: string;
  state?: string;
  credentials?: SignedIn;
}

export function signsInAtRelay(driver: Driver, relay: FakeRelay): Driver {
  const done = new Map<string, SignedIn>();
  const signIn = async (code: string, tool: string, ask: object, field: string): Promise<SignedIn> => {
    const known = done.get(code);
    if (known) return known;
    const link = await driver.call(tool, ask);
    const url = link.ok ? (link.data as Record<string, string | null | undefined>)[field] : null;
    const signed = typeof url === 'string' ? await backFromRelay(relay, url, code) : {};
    done.set(code, signed);
    return signed;
  };
  return {
    surface: driver.surface,
    async call(tool, input, options) {
      const given = (input ?? {}) as Connecting;
      if (tool === 'channel-accounts.connect' && CHANNELS.includes(given.channel) && given.credentials?.code !== undefined && given.credentials.state === undefined) {
        const signed = await signIn(given.credentials.code, 'channel-accounts.sign-in-link', { channel: given.channel }, 'url');
        return driver.call(tool, { ...given, credentials: { ...given.credentials, ...signed } }, options);
      }
      if (SOCIAL_TOOLS.includes(tool) && String(given.network).startsWith('fake-') && given.code !== undefined && given.state === undefined) {
        const { network, invite } = given;
        const signed = await signIn(given.code, tool, { network, ...(invite === undefined ? {} : { invite }) }, 'signInUrl');
        return driver.call(tool, { ...given, ...signed }, options);
      }
      return driver.call(tool, input, options);
    },
  };
}
