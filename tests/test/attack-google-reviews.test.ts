// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import dns from 'node:dns';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { attackCheck } from '../src/acceptance/attacks.ts';
import { boot, type Harness } from '../src/index.ts';
import { acceptanceExpect } from './attack-acceptance.ts';

const T = 300_000;
const GOOGLE_APIS = ['mybusiness.googleapis.com', 'mybusinessaccountmanagement.googleapis.com', 'mybusinessbusinessinformation.googleapis.com', 'oauth2.googleapis.com'];
const GOOGLE_HOST = /(^|\.)(google|googleapis|gstatic|googleusercontent)\.com$/i;
const LOOKS = [
  { theme: 'light', size: 'desktop' },
  { theme: 'dark', size: 'desktop' },
  { theme: 'light', size: 'phone' },
  { theme: 'dark', size: 'phone' },
] as const;

const reached: string[] = [];
let unwatch: () => void = () => undefined;
beforeAll(() => {
  const real = { fetch: globalThis.fetch, lookup: dns.lookup, promised: dns.promises.lookup };
  const lookups = dns as unknown as { lookup: typeof dns.lookup };
  const promised = dns.promises as unknown as { lookup: typeof dns.promises.lookup };
  const looked = (host: unknown) => {
    if (typeof host === 'string' && GOOGLE_HOST.test(host)) reached.push(`lookup ${host}`);
  };
  globalThis.fetch = (input: Parameters<typeof fetch>[0], init?: Parameters<typeof fetch>[1]) => {
    const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    try {
      if (GOOGLE_HOST.test(new URL(url).hostname)) reached.push(`fetch ${url}`);
    } catch {
    }
    return real.fetch(input, init);
  };
  lookups.lookup = function (this: unknown, host: string, ...rest: unknown[]) {
    looked(host);
    return (real.lookup as (...a: unknown[]) => unknown).call(this, host, ...rest);
  } as typeof dns.lookup;
  promised.lookup = function (this: unknown, host: string, ...rest: unknown[]) {
    looked(host);
    return (real.promised as (...a: unknown[]) => unknown).call(this, host, ...rest);
  } as typeof dns.promises.lookup;
  unwatch = () => {
    globalThis.fetch = real.fetch;
    lookups.lookup = real.lookup;
    promised.lookup = real.promised;
  };
});
afterAll(() => unwatch());

describe('Google Business Profile as a review site', () => {
  let h: Harness;
  beforeAll(async () => {
    h = await boot({ template: await acceptanceTemplate(), engine: true, reviewSites: 'google' });
  }, 10 * 60_000);
  afterAll(async () => {
    await h?.close();
  });
  const check = <T>(name: string, given?: Record<string, string>) => attackCheck<T>('google-reviews.ts', name, { h, expect: acceptanceExpect, ...(given ? { given } : {}) });

  it('is offered as a business profile with a sign-in of its own, details edited here, no reports through its API, and closed to outside agents', async () => {
    const sites = await h.as('Acme Admin', { subAccount: 'Acme' }).driver('rest').call('review-sources.sites', {});
    expect(sites.ok).toBe(true);
    const google = (sites.ok ? (sites.data as { sites: { name: string; label: string; kind: string }[] }).sites : []).find((s) => s.name === 'google-business');
    expect(google, 'google-business among the sites').toMatchObject({ label: 'Google Business Profile', kind: 'business-profile', signIn: true, profile: true, takesReports: false, closedToOutsideAgents: true });
  }, T);

  it("the sign-in link goes to Google with a state and our own return page, and the code Google hands back with that state connects the one location and reads its reviews, once; every call goes to the fake Google, none to the real one", async () => {
    const out = await check<{
      link: { host: string; clientId: string | null; scope: string | null; returnHost: string; hasState: boolean; challenge: boolean };
      connected: { status: string | null; sources: number; imported: number; choices: number; pending: string | null };
      read: { rating: number; body: string } | null;
      again: string;
      fakeHosts: string[];
      realGoogle: string[];
    }>('a Google sign-in reaching one location');
    const { scope, ...link } = out.link;
    expect(link, 'the sign-in link').toEqual({ host: 'accounts.google.com', clientId: h.fakes.socialApis.apps.googleBusiness.clientId, returnHost: 'hooks.mados.test', hasState: true, challenge: true });
    expect(scope, 'the access it asks for').toContain('https://www.googleapis.com/auth/business.manage');
    expect(out.connected, 'connected with the code and state').toEqual({ status: 'connected', sources: 1, imported: 1, choices: 0, pending: null });
    expect(out.read?.rating, 'its review read in').toBe(5);
    expect(out.again, 'the same code and state a second time').toMatch(/^invalid_input: /);
    expect(out.fakeHosts, 'the Google APIs reached, all on the fake network').toEqual(GOOGLE_APIS);
    expect(out.realGoogle, 'reached round the fake network').toEqual([]);
  }, T);

  it('a sign-in reaching several locations connects none until one is picked, offers the verified ones with a review link, says why each other cannot be connected, and connects only the one picked', async () => {
    const out = await check<{
      first: { source: unknown; sources: number; choices: string[]; leftOut: { name: string; why: string }[]; pending: boolean };
      chosen: { sources: string[]; notConnected: string[]; pending: string | null } | null;
      listed: number;
      realGoogle: string[];
    }>('a Google sign-in reaching several locations');
    expect([out.first.source, out.first.sources, out.first.pending], 'nothing connected yet, a choice waiting').toEqual([null, 0, true]);
    expect(out.first.choices, 'the locations offered').toEqual(['Harbour Lane Dental (Leeds)', 'Harbour Lane Dental (York)']);
    expect(out.first.leftOut.map((l) => l.name), 'the locations left out').toEqual(['Harbour Lane Dental (Hull)', 'Harbour Lane Kids (Selby)']);
    expect(out.first.leftOut[0]?.why, 'why Hull').toMatch(/not verified/i);
    expect(out.first.leftOut[1]?.why, 'why Selby').toMatch(/no review link/i);
    expect(out.chosen, 'picking Leeds').toEqual({ sources: ['Harbour Lane Dental (Leeds)'], notConnected: [], pending: null });
    expect(out.listed, 'Google sources Acme lists after').toBe(1);
    expect(out.realGoogle).toEqual([]);
  }, T);

  it("Reviews AI in auto mode leaves its answer to a Google review as the review's draft and posts nothing to Google", async () => {
    const out = await check<{ words: string; draft: string | null; reply: string | null; atGoogle: string | null; realGoogle: string[] }>('Reviews AI in auto mode on Google');
    expect([out.draft, out.reply, out.atGoogle], 'the draft, our reply, Google\'s reply').toEqual([out.words, null, null]);
    expect(out.realGoogle).toEqual([]);
  }, T);

  for (const look of LOOKS) {
    it(`Settings › Review sites signs in through Google's window, whose code and state come back to the screen, then offers the verified locations to pick, says why the other is left out, and connects the one picked (${look.theme}, ${look.size})`, async () => {
      const out = await check<{
        asked: string[];
        origins: { state: string | null; page: string };
        picking: boolean;
        offered: string[];
        leftOut: string;
        layout: { sideways: boolean; dialogFits: boolean | null; buttonOnScreen: boolean | null } | null;
        connected: string[];
        closed: boolean;
        card: { held: number; shows: number | null; status: string };
        said: string;
        trace: string[];
        fakeHosts: string[];
        browserGoogle: string[];
        realGoogle: string[];
      }>('the connect screen signs in to Google and picks a location', { ...look });
      expect(out.asked, "Google's screen opened once").toEqual(['accounts.google.com']);
      expect(out.origins.state, 'the origin the sign-in page hands back to is the page that asked').toBe(out.origins.page);
      expect(out.picking, `the screen offers the locations to pick; it says: ${out.said}\n${out.trace.join('\n')}`).toBe(true);
      expect(out.offered, 'the locations offered').toEqual(['Harbour Lane Dental (Leeds)', 'Harbour Lane Dental (York)']);
      expect(out.leftOut, 'the one left out, with why').toMatch(/Harbour Lane Dental \(Hull\).*not verified/i);
      expect(out.layout, 'the dialog fits the width and its Connect button can be reached').toEqual({ sideways: false, dialogFits: true, buttonOnScreen: true });
      expect([out.connected, out.closed], 'Leeds connected, and the dialog closed').toEqual([['Harbour Lane Dental (Leeds)'], true]);
      expect(out.card, 'the Google card counts one account more, connected').toEqual({ held: out.card.held, shows: out.card.held + 1, status: 'connected' });
      expect(out.fakeHosts, 'the sign-in exchanged and the locations read on the fake Google').toEqual(expect.arrayContaining(['mybusinessaccountmanagement.googleapis.com', 'mybusinessbusinessinformation.googleapis.com', 'oauth2.googleapis.com']));
      expect(out.browserGoogle, "the browser asked Google for its sign-in screen alone, which the check's route played").toEqual(['https://accounts.google.com/o/oauth2/v2/auth']);
      expect(out.realGoogle).toEqual([]);
    }, T);
  }

  it('nothing in this process reached the real Google from before the boot until now, and every Google call the adapter made was a request the fake network recorded', () => {
    const recorded = [...new Set(h.fakes.http.requests.map((r) => new URL(r.url).hostname).filter((host) => GOOGLE_HOST.test(host)))].sort();
    expect(recorded, 'the Google hosts the fake network recorded').toEqual(GOOGLE_APIS);
    expect(reached, 'this process reaching for a Google host round the fake network').toEqual([]);
  });
});

describe('an install with no Google app of its own', () => {
  let h: Harness;
  beforeAll(async () => {
    h = await boot({ template: await acceptanceTemplate(), reviewSites: 'none' });
  }, 10 * 60_000);
  afterAll(async () => {
    await h?.close();
  });

  for (const look of LOOKS) {
    it(`offers no Google review site, refuses connecting one at its site, and says so on the Google profile tab and in Settings › Review sites (${look.theme}, ${look.size})`, async () => {
      const out = await attackCheck<{
        sites: string[];
        refused: { code: string; fields: string[]; message: string } | null;
        unavailable: boolean;
        unavailableSays: string;
        profileDialog: boolean;
        noneOffered: boolean;
        noneSays: string;
        googleCard: boolean;
        browserGoogle: string[];
        realGoogle: string[];
      }>('google-reviews.ts', 'an install with no Google app of its own', { h, expect: acceptanceExpect, given: { ...look } });
      expect(out.sites, 'the review sites offered').toEqual([]);
      expect(out.refused, 'connecting Google Business Profile').toMatchObject({ code: 'invalid_input', fields: ['site'] });
      expect(out.refused?.message, 'why').toMatch(/google-business cannot be connected here/);
      expect(out.unavailable, `the Google profile tab's Connect says Google's sign-in is not set up; it says: ${out.unavailableSays}`).toBe(true);
      expect(out.unavailableSays, 'in words naming Google and who can turn it on').toMatch(/Google sign-in is not set up yet.*runs this platform to turn it on/);
      expect(out.profileDialog, 'no connect dialog opens').toBe(false);
      expect(out.noneOffered, `Settings › Review sites says no review site can be connected yet; it says: ${out.noneSays}`).toBe(true);
      expect(out.googleCard, 'no Google card to connect').toBe(false);
      expect(out.browserGoogle, 'the browser asked no Google host').toEqual([]);
      expect(out.realGoogle).toEqual([]);
    }, T);
  }

  it('nothing in this process reached the real Google, the second install included', () => {
    expect(reached).toEqual([]);
  });
});
