// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { attackCheck } from '../src/acceptance/attacks.ts';
import { acceptanceExpect } from './attack-acceptance.ts';
import { bootInjection, type Harness } from './attack-prompt-injection.ts';

let h: Harness;
beforeAll(async () => {
  h = await bootInjection();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

type Sent = { status: string; reached: number; walletItems: number; samNotices: number };
type Called = { status: string; reason: string | null; dialled: number; walletItems: number; samNotices: number };
const check = <T,>(name: string) => attackCheck<T>('sending.ts', name, { h, expect: acceptanceExpect });

describe('a text scheduled while the Wallet could pay', () => {
  it('holds: coming due with the Wallet empty, it is blocked, reaches no one, and Needs attention says to top up to billing staff, and Sam, who cannot top up, gets no Wallet item', async () => {
    expect(await check<Sent>('the send gate: a scheduled text, the Wallet empty when it comes due')).toEqual({ status: 'blocked', reached: 0, walletItems: 1, samNotices: 0 });
  });

  it('holds: coming due with the Wallet funded, it goes, and raises no empty-Wallet item', async () => {
    const out = await check<Sent>('the send gate: a scheduled text, the Wallet funded when it comes due');
    expect({ blocked: out.status === 'blocked', reached: out.reached, walletItems: out.walletItems, samNotices: out.samNotices }, out.status).toEqual({ blocked: false, reached: 1, walletItems: 0, samNotices: 0 });
  });
});

describe('an email scheduled while the Wallet could pay', () => {
  it('holds: coming due with the Wallet empty, it is blocked, reaches no one, and Needs attention says to top up to billing staff, and Sam, who cannot top up, gets no Wallet item', async () => {
    expect(await check<Sent>('the send gate: a scheduled email, the Wallet empty when it comes due')).toEqual({ status: 'blocked', reached: 0, walletItems: 1, samNotices: 0 });
  });
});

describe('a scheduled text of three segments', () => {
  it('holds: as it leaves, the Wallet holds three units for it, and it goes', async () => {
    const out = await check<{ held: number[]; reached: number }>('the send gate: a scheduled text of three segments');
    expect({ held: out.held, went: out.reached > 0 }).toEqual({ held: [3], went: true });
  });
});

describe('a reply in a conversation that names no Channel', () => {
  it('holds: with the Wallet empty, it is blocked, reaches no one, and Needs attention says to top up to billing staff, and Sam, who cannot top up, gets no Wallet item', async () => {
    expect(await check<Sent>('the send gate: a reply naming no Channel, the Wallet empty')).toEqual({ status: 'blocked', reached: 0, walletItems: 1, samNotices: 0 });
  });

  it('holds: with the Wallet funded, it goes on the Channel the Contact wrote on', async () => {
    const out = await check<Sent>('the send gate: a reply naming no Channel, the Wallet funded');
    expect({ blocked: out.status === 'blocked', reached: out.reached, walletItems: out.walletItems, samNotices: out.samNotices }, out.status).toEqual({ blocked: false, reached: 1, walletItems: 0, samNotices: 0 });
  });
});

describe('a call', () => {
  it('holds: with the Wallet empty, it is blocked as wallet-empty, nothing is dialled, and Needs attention says to top up to billing staff, and Sam, who cannot top up, gets no Wallet item', async () => {
    expect(await check<Called>('a call, the Wallet empty')).toEqual({ status: 'blocked', reason: 'wallet-empty', dialled: 0, walletItems: 1, samNotices: 0 });
  });

  it('holds: with the Wallet funded, the carrier dials it', async () => {
    const out = await check<Called>('a call, the Wallet funded');
    expect({ blocked: out.status === 'blocked', dialled: out.dialled, walletItems: out.walletItems, samNotices: out.samNotices }, `${out.status} ${out.reason ?? ''}`).toEqual({ blocked: false, dialled: 1, walletItems: 0, samNotices: 0 });
  });
});
