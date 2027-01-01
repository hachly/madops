// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomBytes } from 'node:crypto';
import { firstRunAccount } from '@mados/account';
import { createRelayLink, type RelayLink, type RelayLinkState } from '@mados/platform-module';
import type { BootOptions } from './boot.ts';
import type { HarnessModuleDeps } from './modules/define.ts';

export const RELAY_HOOK_BASE = 'https://hooks.harness.example';

export function serverRelays(relay: BootOptions['relay']): RelayLinkState['providers'] | null {
  if (relay?.settings) return {};
  const phone = relay?.phone === true || relay?.texts === true;
  const email = relay?.email === true;
  const networks = [relay?.mailboxes, relay?.channels, relay?.calendars, relay?.social].includes(true);
  const others = [relay?.rooms, relay?.payments].includes(true);
  return phone || email || networks || others ? { ai: false, phone, email, networks } : null;
}

export const relays = (relay: BootOptions['relay'], provider: keyof RelayLinkState['providers']): boolean => (serverRelays(relay) ?? { [provider]: false })[provider] !== false;

const links = new WeakMap<object, RelayLink>();

export function harnessRelayLink({ pools, fakes, options, onError, now }: Pick<HarnessModuleDeps, 'pools' | 'fakes' | 'options' | 'onError' | 'now'>): RelayLink {
  const made = links.get(fakes);
  if (made) return made;
  const link = createRelayLink({
    migrator: pools.migrator,
    get defaultUrl() {
      return fakes.relay.url;
    },
    fixed: serverRelays(options.relay) ? { url: fakes.relay.url, key: fakes.relay.key } : null,
    fetch: (request) => (request.url.startsWith(`${fakes.relay.url.replace(/\/+$/, '')}/`) ? fakes.relay.fetch(request) : Promise.reject(new TypeError(`fetch failed: no relay answers at ${new URL(request.url).origin}`))),
    key: randomBytes(32),
    async firstAccount() {
      const first = await firstRunAccount(pools.migrator);
      if (first !== null || options.empty) return first;
      const { rows } = await pools.migrator.query<{ id: string }>("SELECT id::text FROM accounts WHERE kind <> 'install' ORDER BY (kind = 'agency') DESC, created_at, name LIMIT 1");
      return rows[0]?.id ?? null;
    },
    own: { ai: true },
    hookBase: RELAY_HOOK_BASE,
    now,
    onError: (error) => onError('relay connection', error),
  });
  links.set(fakes, link);
  return link;
}
