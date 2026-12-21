// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { AREA_CODES, CALL_FALLBACK_ANSWER, CARRIER_SEAM, relayCarrier, type Carrier } from '@mados/phone';
import { bridgeMethods, bridged } from '../rust-server.ts';
import { textingNumber } from '../texting-number.ts';
import { defineHarnessModule, type ObjectMaker } from './define.ts';
import { moduleTools } from '../rust-tools.ts';

const ADDRESS = { lines: ['1 Main Street'], city: 'Washington', region: 'DC', postalCode: '20001', country: 'US' };
const AREAS = ['646', '718', '917', '347', '929', '628', '415', '510'];
const SENDER_NAME = 'MakerName';

export default defineHarnessModule({
  name: 'phone',
  after: ['contacts'],
  compose({ pools, sideDb, fakes, now, options, rust }) {
    const relayed = options.relay?.phone === true;
    const softphone = options.relay?.softphone === true;
    const keyOf = (account: string) => ({ id: `SK${account.slice(2)}`, secret: `softphone-secret-${account}` });
    const expires = () => new Date(now() + 3_600_000).toISOString();
    const withSoftphone = (port: typeof fakes.carrierProvider): Carrier => ({
      ...port,
      openAccount: async (subAccountId: string) => {
        const opened = await port.openAccount(subAccountId);
        return { ...opened, softphoneKey: keyOf(opened.account) };
      },
      softphoneToken: (account: string, userId: string, key: { id: string; secret?: string }) => {
        if (key.id !== keyOf(account).id || key.secret !== keyOf(account).secret) return Promise.reject(new Error('the fake carrier: not this account\'s softphone key'));
        return Promise.resolve({ token: `softphone:${account}:${userId}:${key.id}:signed-by-the-install`, identity: userId, expiresAt: expires() });
      },
    });
    const atTheRelay = (port: typeof fakes.carrierProvider) => ({
      ...port,
      openAccount: async (subAccountId: string) => {
        const opened = await port.openAccount(subAccountId);
        return { ...opened, softphoneKey: { id: keyOf(opened.account).id } };
      },
      softphoneToken: (account: string, userId: string, key: { id: string; secret?: string }) => {
        if (key.secret !== undefined) return Promise.reject(new Error('the test relay: a softphone key secret was sent to it'));
        if (key.id !== keyOf(account).id) return Promise.reject(new Error("the test relay: not this account's softphone key"));
        return Promise.resolve({ token: `softphone:${account}:${userId}:${key.id}:signed-at-the-relay`, identity: userId, expiresAt: expires() });
      },
    });
    if (relayed) {
      fakes.relay.serve(CARRIER_SEAM, softphone ? atTheRelay(fakes.carrierProvider) : fakes.carrierProvider);
      fakes.relay.events(fakes.carrierProvider.provider, { fallback: CALL_FALLBACK_ANSWER, live: (request) => !/\\?"event\\?":\\?"(drop-delivered|drop-failed|recording|completed)\\?"/.test(request.body) && /\\?"carrierCallId\\?"/.test(request.body) });
    }
    const supplied = options.providers?.phone?.({ pools, sideDb, fakes });
    const carrier = supplied?.carrier ?? (relayed ? relayCarrier(fakes.relay.connector, { provider: fakes.carrierProvider.provider, optional: ['joinCampaign', 'useCases', 'withdraw', 'senderName', ...(softphone ? (['softphoneToken'] as const) : [])] }) : softphone ? withSoftphone(fakes.carrierProvider) : fakes.carrierProvider);
    const settle = () => fakes.voice.endsReported();
    const reach = carrier as unknown as Record<string, unknown>;
    const optional = ['joinCampaign', 'useCases', 'withdraw', 'softphoneToken', 'callCountries', 'senderName'];
    let bound = false;
    rust.bridge('fakes/carrier/describe', bridged(() => {
      if (!bound) {
        const server = rust.server();
        const each = server.each.bind(server);
        // The voice fake detects its own callbacks through AsyncLocalStorage, which an HTTP round trip loses.
        server.each = async (name, input) => {
          const result = await each(name, input);
          if (name === 'settle') await settle();
          return result;
        };
        bound = true;
      }
      return {
        provider: carrier.provider,
        optional: optional.filter((method) => typeof reach[method] === 'function'),
        soleProprietorConfirms: carrier.soleProprietorConfirms ?? null,
        files: !!supplied?.files,
        links: !!supplied?.links,
      };
    }));
    if (supplied?.links) bridgeMethods((route, handler) => rust.bridge(route, handler), 'fakes/phone/links', supplied.links, ['publicUrl']);
    bridgeMethods((route, handler) => rust.bridge(route, handler), 'fakes/carrier', carrier, CARRIER_SEAM.methods);
    let next = 0;
    const fresh = (tollFree = false) => {
      const n = next++;
      const area = tollFree ? '833' : (AREAS[Math.floor(n / 9000) % AREAS.length] ?? '646');
      return `+1${area}555${String(1000 + (n % 9000)).padStart(4, '0')}`;
    };
    const idOf = (data: Record<string, unknown>) => {
      if (typeof data['id'] !== 'string') throw new Error(`expected an id, got ${JSON.stringify(data)}`);
      return data['id'];
    };

    const established = async () => {
      await pools.migrator.query("UPDATE public.accounts SET created_at = now() - interval '31 days' WHERE created_at > now() - interval '31 days'");
    };
    const number: ObjectMaker = async ({ call }) => {
      await established();
      return idOf(await call('phone-numbers.buy', { number: fresh(), emergencyAddress: ADDRESS }));
    };
    const tollFree: ObjectMaker = async (context) => {
      await established();
      const listed = await context.call('a2p-brands.list', {});
      if (!Array.isArray(listed['brands']) || listed['brands'].length === 0) await brand(context);
      const n = fresh(true);
      context.fakes.carrier.offer([{ number: n, country: 'US', type: 'toll-free', abilities: ['sms', 'voice'] }]);
      return idOf(await context.call('phone-numbers.buy', { number: n, emergencyAddress: ADDRESS }));
    };
    const brand: ObjectMaker = async ({ fakes: f, call }) => {
      const legalName = `Maker Brand ${next++} LLC`;
      const made = await call('a2p-brands.create', { type: 'standard', entityType: 'llc', legalName, taxId: '12-3456789', address: ADDRESS, contact: { name: 'Pat', email: 'pat@example.com', phone: '+12025550161' } });
      if (made['status'] !== 'approved') await f.carrier.decide('a2p-brand', 'approved', { subject: legalName });
      return idOf(made);
    };
    const lowVolumeBrand: ObjectMaker = async ({ fakes: f, call }) => {
      const legalName = `Maker Low Volume ${next++} LLC`;
      const made = await call('a2p-brands.create', { type: 'low-volume', entityType: 'llc', legalName, taxId: '12-3456789', address: ADDRESS, contact: { name: 'Pat', email: 'pat@example.com', phone: '+12025550161' } });
      await f.carrier.decide('a2p-brand', 'approved', { subject: legalName, brand: { status: 'approved', identity: 'unverified' } });
      return idOf(made);
    };
    const soleProprietor: ObjectMaker = async ({ call }) => idOf(await call('a2p-brands.create', { type: 'sole-proprietor', legalName: `Maker Sole ${next++}`, address: ADDRESS, contact: { name: 'Pat', email: 'pat@example.com', phone: '+12025550161' } }));
    const listedBrand: ObjectMaker = async ({ fakes: f, call }) => {
      const legalName = `Maker Listed ${next++} Inc`;
      const made = await call('a2p-brands.create', { type: 'standard', entityType: 'llc', legalName, taxId: '12-3456789', address: ADDRESS, contact: { name: 'Pat', email: 'pat@example.com', phone: '+12025550161' }, stock: { exchange: 'NASDAQ', ticker: 'MAKR' } });
      await f.carrier.brandFacts({ status: 'approved', identity: 'unverified', authentication: 'expired' }, { subject: legalName });
      return idOf(made);
    };
    const withSupport: ObjectMaker = async (context) => {
      const brandId = await lowVolumeBrand(context);
      await context.call('a2p-brands.delete', { id: brandId });
      return brandId;
    };
    const campaign: ObjectMaker = async (context) => {
      const brandId = await brand(context);
      const made = await context.call('a2p-campaigns.create', { brandId, starter: 'appointment-reminders', privacyPolicyUrl: 'https://example.com/privacy', termsUrl: 'https://example.com/terms' });
      if (made['status'] !== 'approved') await context.fakes.carrier.decide('a2p-campaign', 'approved', { subject: brandId });
      return idOf(made);
    };
    const draftCampaign: ObjectMaker = async (context) => {
      const brandId = await brand(context);
      return idOf(await context.call('a2p-campaigns.create', { brandId, starter: 'appointment-reminders', submit: false }));
    };
    const version: ObjectMaker = async (context) => {
      const numberId = await number(context);
      const menu = idOf(await context.call('ivr.create', { numberId, name: `Menu ${next++}`, menu: { greeting: { text: 'Hello' }, options: [] } }));
      await context.call('ivr.publish', { id: menu });
      return menu;
    };
    const poolAreas = AREA_CODES.filter(([code, country]) => country === 'US' && code >= '300' && code < '800' && !AREAS.includes(code) && code !== '312').map(([code]) => code);
    let areas = 0;
    const poolArea = (): string => poolAreas[areas++ % poolAreas.length] ?? '305';
    const pool: ObjectMaker = async ({ call }) => {
      await established();
      return idOf(await call('number-pools.create', { name: `Pool ${next++}`, size: 1, areaCode: poolArea(), ring: { kind: 'voicemail' } }));
    };
    const ringOn = new Map<string | null, string>();
    const ringing: ObjectMaker = async (context) => {
      const kept = ringOn.get(context.subAccountId);
      const live = kept === undefined ? [] : (await pools.migrator.query("SELECT 1 FROM phone.objects WHERE id = $1 AND kind = 'number' AND deleted_at IS NULL AND data ->> 'status' = 'active'", [kept])).rows;
      const numberId = kept !== undefined && live.length > 0 ? kept : await number(context);
      ringOn.set(context.subAccountId, numberId);
      const bought = await context.call('phone-numbers.update', { id: numberId, recording: { record: true, transcribe: true } });
      const rung = await context.fakes.voice.ring({ from: '+12025550143', to: String(bought['number']) });
      if (rung.status < 200 || rung.status >= 300) throw new Error(`the fake voice product could not ring ${String(bought['number'])}: ${rung.status}`);
      const { rows } = await pools.migrator.query<{ id: string }>("SELECT id::text FROM phone.objects WHERE kind = 'call' AND data ->> 'carrierRef' = $1", [rung.externalId]);
      const id = rows[0]?.id;
      if (id === undefined) throw new Error(`no call was kept for the carrier's call ${rung.externalId}`);
      return id;
    };

    const forwarded: ObjectMaker = async (context) => {
      await textingNumber(context, pools.migrator);
      const mobile = fresh();
      await context.call('users.phone-settings.update', { forwardTextsTo: mobile });
      const { rows } = await pools.migrator.query<{ id: string }>("SELECT id::text FROM phone.objects WHERE kind = 'text-forward' AND data ->> 'to' = $1", [mobile]);
      const id = rows[0]?.id;
      if (id === undefined) throw new Error(`no code was texted to ${mobile}`);
      return id;
    };

    const registration: ObjectMaker = async ({ call }) => {
      await call('sender-names.set', { name: SENDER_NAME });
      return idOf(await call('sender-names.registrations.request', { country: 'ES' }));
    };

    const recording: ObjectMaker = async (context) =>
      context.field === 'recordingId'
        ? idOf(await context.call('voicemail-drops.recordings.create', { name: `Recording ${next++}`, script: 'Hi, this is Acme with our spring offer. Call us back to book.' }))
        : ringing(context);

    return {
      tools: moduleTools('phone'),
      exampleFills: {
        'verified-numbers.verify': async ({ input, call, fakes: given }) => {
          const { rows } = await pools.migrator.query<{ number: string | null }>("SELECT data ->> 'number' AS number FROM phone.objects WHERE id = $1 AND kind = 'verified-number'", [input['id']]);
          let id = String(input['id']);
          let number = rows[0]?.number;
          if (!number) {
            number = `+1202555${String(1000 + (next++ % 9000))}`;
            id = String((await call('verified-numbers.create', { number }))['id']);
          }
          return { id, code: given.carrier.code(number) };
        },
      },
      webhooks: { [fakes.carrierProvider.provider]: 'phone.events.receive' },
      operatorTools: ['a2p-brands.requests.decide', 'sender-names.registrations.decide'],
      makers: {
        'phone-numbers:toSubAccount': async ({ call }) => idOf(await call('clients.create', { name: `Moved to ${next++}`, timeZone: 'UTC' })),
        number,
        'sender-names.registrations:registration': registration,
        'sender-names.registrations:setup': async ({ call }) => {
          await call('sender-names.set', { name: SENDER_NAME });
          return '';
        },
        displayName: number, emergencyAddres: number, tollFree, 'a2p-brands:brand': lowVolumeBrand, 'a2p-brands.code:code': soleProprietor, 'a2p-brands.authentication:authentication': listedBrand, 'a2p-brands.requests:request': withSupport, 'a2p-campaigns:brand': brand, 'a2p-campaigns:campaign': draftCampaign, campaign, version, pool, call: ringing, recording, 'phone.dispatch:dispatch': forwarded },
    };
  },
});
