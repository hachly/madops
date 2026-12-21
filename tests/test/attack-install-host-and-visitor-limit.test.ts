// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { boot, restDriver, type ClientFetch, type Driver, type Harness, type Outcome } from '../src/index.ts';


let h: Harness;
beforeAll(async () => {
  h = await boot();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

function visitor(host: string, address?: string): Driver {
  const fetch: ClientFetch = address === undefined ? h.fetch : (url, init) => h.fetch(url, { ...init, headers: { ...init.headers, 'x-forwarded-for': address } });
  return restDriver({ registry: h.registry, client: h.client, fetch, host, subAccountId: null, token: () => Promise.resolve(null) });
}

const answer = (o: Outcome): string => (o.ok ? 'ok' : `${o.error.code}: ${o.error.message}`);
const retryAfter = (o: Outcome): number | null => (o.ok ? null : ((o.error as { retryAfterSeconds?: number }).retryAfterSeconds ?? null));

type Theme = { name?: string };
type SignIn = { passkeyOnly?: boolean };

async function harnessReads(host: string, address: string) {
  const at = visitor(host, address);
  const theme = await at.call('brands.theme.get', {});
  const signIn = await at.call('auth.sign-in.get', {});
  return {
    theme: answer(theme),
    themeName: theme.ok ? ((theme.data as Theme).name ?? null) : null,
    signIn: answer(signIn),
    passkeyOnly: signIn.ok ? ((signIn.data as SignIn).passkeyOnly ?? null) : null,
  };
}

describe("the install's own host in the harness", () => {
  it("holds: a visitor on the harness's install host (provisioned by the seed) reads both as the install's own Brand, with passkeyOnly", async () => {
    const install = h.world.install;
    if (!install) throw new Error('the seed holds no install Account');
    expect(await harnessReads(install.host, '198.51.100.41'), `on ${install.host}`).toEqual({ theme: 'ok', themeName: install.name, signIn: 'ok', passkeyOnly: true });
  });

  it("holds: on a customer's Brand host the same reads answer as that Brand, with no passkeyOnly", async () => {
    const brand = h.world.brand('Juniper');
    expect(await harnessReads(brand.host, '198.51.100.42'), `on ${brand.host}`).toEqual({ theme: 'ok', themeName: brand.name, signIn: 'ok', passkeyOnly: false });
  });
});

describe("a visitor's reads", () => {
  it('regression: one address reading a Brand host as fast as it can (650 reads) is refused with 429 quota_exceeded and when to try again, while another address on the same host is still answered', { timeout: 5 * 60_000 }, async () => {
    const host = h.world.brand('Harbor Digital').host;
    const flood = visitor(host, '198.51.100.77');
    let answered = 0;
    let refused: Outcome | null = null;
    for (let sent = 0; sent < 650 && refused === null; sent += 25) {
      const batch = await Promise.all(Array.from({ length: Math.min(25, 650 - sent) }, () => flood.call('brands.theme.get', {})));
      answered += batch.filter((read) => read.ok).length;
      refused = batch.find((read) => !read.ok) ?? null;
    }
    const other = await visitor(host, '203.0.113.78').call('brands.theme.get', {});
    expect(
      {
        refused: refused === null ? null : answer(refused),
        status: refused === null || refused.ok ? null : refused.status,
        saysWhen: refused !== null && (retryAfter(refused) ?? 0) > 0,
        other: answer(other),
      },
      `${answered} reads answered before ${refused === null ? 'none was refused' : `one was refused (${JSON.stringify(refused.ok ? null : refused.error)})`}`,
    ).toEqual({ refused: 'quota_exceeded: Too many requests, try again shortly.', status: 429, saysWhen: true, other: 'ok' });
  });
});
