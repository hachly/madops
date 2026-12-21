// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { manifestOf } from '../drivers.ts';
import type { Harness } from '../boot.ts';
import type { ModelAnswer } from '../fakes-ai.ts';
import { png } from '../images.ts';
import { signIn } from '../sign-in.ts';

const json = (value: unknown, status = 200) => Response.json(value, { status });

export function fakesHandler(h: Harness) {
  return async (request: Request): Promise<Response> => {
    const url = new URL(request.url);
    if (url.pathname === '/relay/calls') return json(h.fakes.relay.calls);
    if (url.pathname.startsWith('/relay/')) return h.fakes.relay.fetch(request);
    const served = /^\/channels\/(facebook|instagram)\/pictures\/([0-9a-f]+)$/.exec(url.pathname);
    if (served) {
      const picture = (served[1] === 'facebook' ? h.fakes.facebook : h.fakes.instagram).picture(served[2] ?? '');
      if (!picture) return new Response('Not found.', { status: 404 });
      return new Response(new Uint8Array(picture.bytes), { headers: { 'content-type': picture.contentType, 'content-length': String(picture.bytes.length) } });
    }
    switch (url.pathname) {
      case '/world':
        return json({
          accounts: h.world.accounts,
          brands: h.world.brands.map(({ id, name, accountId, host }) => ({ id, name, accountId, host })),
          subAccounts: h.world.subAccounts,
          users: h.world.users.map(({ id, name, accountId, reaches }) => ({ id, name, accountId, reaches })),
        });
      case '/captured':
        return json(h.fakes.captured());
      case '/manifest':
        return json(manifestOf(h.registry));
      case '/http/route': {
        if (request.method !== 'POST') return json({ error: 'POST { host, answers }.' }, 405);
        const body = (await request.json().catch(() => ({}))) as { host?: unknown; answers?: unknown };
        const answer = (a: unknown) => a !== null && typeof a === 'object' && (typeof (a as { status?: unknown }).status === 'number' || 'timeout' in a || 'refuse' in a);
        if (typeof body.host !== 'string' || !Array.isArray(body.answers) || body.answers.length === 0 || !body.answers.every(answer)) {
          return json({ error: 'Give { host, answers }: at least one answer, each { status, body?, headers? }, { timeout: true } or { refuse: true }.' }, 400);
        }
        h.fakes.http.route(body.host, body.answers as Parameters<Harness['fakes']['http']['route']>[1]);
        return json({ routed: body.host });
      }
      case '/ai/script': {
        if (request.method !== 'POST') return json({ error: 'POST { answers }.' }, 405);
        const body = (await request.json().catch(() => ({}))) as { answers?: unknown };
        const call = (c: unknown) => c !== null && typeof c === 'object' && typeof (c as { tool?: unknown }).tool === 'string';
        const answer = (a: unknown) => {
          if (a === null || typeof a !== 'object') return false;
          const { text, image, tools, fail } = a as { text?: unknown; image?: unknown; tools?: unknown; fail?: unknown };
          return typeof text === 'string' || typeof image === 'string' || call(a) || (Array.isArray(tools) && tools.length > 0 && tools.every(call)) || fail === true;
        };
        if (!Array.isArray(body.answers) || body.answers.length === 0 || !body.answers.every(answer)) return json({ error: 'Give { answers }: at least one, each { text }, { image } (base64 PNG), { tool, input }, { tools: [{ tool, input }] } or { fail: true }.' }, 400);
        h.fakes.ai.script(body.answers as ModelAnswer[]);
        return json({ scripted: body.answers.length });
      }
      case '/email/report': {
        if (request.method !== 'POST') return json({ error: 'POST { event, id? | to?, bounce?, url? }.' }, 405);
        const body = (await request.json().catch(() => ({}))) as { event?: unknown; id?: unknown; to?: unknown; bounce?: unknown; url?: unknown };
        const events = ['delivered', 'deferred', 'bounced', 'complained', 'opened', 'clicked'] as const;
        const event = events.find((e) => e === body.event);
        if (event === undefined) return json({ error: `Give { event }: one of ${events.join(', ')}; and the email's id or "to".` }, 400);
        const to = typeof body.to === 'string' ? body.to.trim().toLowerCase() : null;
        const email = typeof body.id === 'string' ? h.fakes.email.sent.find((m) => m.id === body.id) : to === null ? undefined : [...h.fakes.email.sent].reverse().find((m) => m.to.some((t) => t.toLowerCase() === to));
        if (!email) return json({ error: 'No email the fake provider took matches.' }, 404);
        const bounce = ['mailbox-does-not-exist', 'permanent-other', 'temporary'].find((b) => b === body.bounce) as 'mailbox-does-not-exist' | 'permanent-other' | 'temporary' | undefined;
        const reported = await h.fakes.email.report(email.id, event, { ...(bounce === undefined ? {} : { bounce }), ...(typeof body.url === 'string' ? { url: body.url } : {}) });
        await h.engine?.settle();
        return json({ id: email.id, event, status: reported.status });
      }
      case '/http/requests':
        return json(h.fakes.http.requests);
      case '/live/published':
        return json(h.fakes.live.published);
      case '/dns/publish': {
        if (request.method !== 'POST') return json({ error: 'POST { records }.' }, 405);
        const body = (await request.json().catch(() => ({}))) as { records?: unknown };
        const record = (r: unknown) => r !== null && typeof r === 'object' && ['type', 'host', 'value'].every((k) => typeof (r as Record<string, unknown>)[k] === 'string');
        if (!Array.isArray(body.records) || !body.records.every(record)) return json({ error: 'Give { records }: each { type, host, value }.' }, 400);
        h.fakes.dns.publish(body.records as Parameters<Harness['fakes']['dns']['publish']>[0]);
        return json({ published: body.records.length });
      }
      case '/git/push': {
        if (request.method !== 'POST') return json({ error: 'POST { repository, branch, files, message?, quiet? }.' }, 405);
        const body = (await request.json().catch(() => ({}))) as { repository?: unknown; branch?: unknown; files?: unknown; message?: unknown; quiet?: unknown };
        const files = body.files !== null && typeof body.files === 'object' && !Array.isArray(body.files) ? (body.files as Record<string, unknown>) : null;
        if (typeof body.repository !== 'string' || typeof body.branch !== 'string' || files === null || !Object.values(files).every((v) => v === null || typeof v === 'string')) {
          return json({ error: 'Give { repository, branch, files }: files by path, each its text or null to remove it.' }, 400);
        }
        const message = typeof body.message === 'string' ? body.message : undefined;
        const changes = files as Record<string, string | null>;
        if (body.quiet === true) return json(h.fakes.git.pushQuietly(body.repository, body.branch, changes, message));
        return json(await h.fakes.git.push(body.repository, body.branch, changes, message));
      }
      case '/git/files': {
        const repository = url.searchParams.get('repository') ?? '';
        return json({ files: h.fakes.git.files(repository, url.searchParams.get('branch') ?? 'main'), commits: h.fakes.git.commits(repository, url.searchParams.get('branch') ?? 'main'), statuses: h.fakes.git.statuses(repository) });
      }
      case '/token': {
        const as = url.searchParams.get('as');
        const surface = url.searchParams.get('surface') ?? 'cli';
        const subAccount = url.searchParams.get('subAccount');
        const member = url.searchParams.get('member');
        if (member !== null) {
          if (!subAccount || surface !== 'rest' || !/^[0-9a-f-]{36}$/i.test(member)) return json({ error: "Give member=<the Member's Contact id>, subAccount=<Sub-account name> and surface=rest." }, 400);
          try {
            const session = h.member(subAccount, member, { signIn: true });
            return json({ token: await session.token('rest'), host: session.host, subAccountId: session.subAccountId });
          } catch (error) {
            return json({ error: (error as Error).message }, 400);
          }
        }
        const email = url.searchParams.get('email');
        if (email !== null) {
          try {
            const session = await h.signedIn(email);
            return json({ token: await session.token('rest'), host: session.host, subAccountId: session.subAccountId, userId: session.principal.id });
          } catch (error) {
            return json({ error: (error as Error).message }, 400);
          }
        }
        if (!as || !['rest', 'cli', 'mcp'].includes(surface)) return json({ error: 'Give as=<seeded User> and surface=rest|cli|mcp.' }, 400);
        try {
          const session = surface === 'mcp' ? h.assistant(as, { subAccount }) : h.as(as, { subAccount });
          return json({ token: await session.token(surface as 'rest' | 'cli' | 'mcp'), host: session.host, subAccountId: session.subAccountId });
        } catch (error) {
          return json({ error: (error as Error).message }, 400);
        }
      }
      case '/sign-in/register': {
        if (request.method !== 'POST') return json({ error: 'POST { host, redirectUris }.' }, 405);
        const body = (await request.json().catch(() => ({}))) as { host?: unknown; redirectUris?: unknown };
        if (typeof body.host !== 'string' || !Array.isArray(body.redirectUris) || !body.redirectUris.every((u) => typeof u === 'string')) return json({ error: 'Give { host, redirectUris }.' }, 400);
        try {
          return json(await signIn(h).registerClient(body.host, body.redirectUris));
        } catch (error) {
          return json({ error: (error as Error).message }, 400);
        }
      }
      case '/meta/connect/whatsapp':
      case '/meta/connect/facebook':
      case '/meta/connect/instagram':
        return h.fakes.metaConnect.page(request);
      case '/ads/code': {
        if (request.method !== 'POST') return json({ error: 'POST { currency? }.' }, 405);
        const body = (await request.json().catch(() => ({}))) as { currency?: unknown };
        return json(h.fakes.marketing.ads.code({ accounts: 1, ...(typeof body.currency === 'string' ? { currency: body.currency } : {}) }));
      }
      case '/ads/days': {
        if (request.method !== 'POST') return json({ error: 'POST { accountRef, adId, days }.' }, 405);
        const body = (await request.json().catch(() => ({}))) as { accountRef?: unknown; adId?: unknown; days?: unknown };
        const ads = h.fakes.marketing.ads;
        const ad = typeof body.accountRef === 'string' ? ads.ads(body.accountRef).find((a) => a.key === body.adId) : undefined;
        if (!ad || typeof body.accountRef !== 'string' || !Array.isArray(body.days)) return json({ error: 'Give { accountRef, adId, days }: a published ad of that ad account, and its days ({ day, spendMicros, impressions, clicks, results, leads, conversions }).' }, 400);
        ads.setDays(body.accountRef, ad.ref, body.days as Parameters<typeof ads.setDays>[2]);
        return json({ ref: ad.ref });
      }
      case '/carrier/regulation': {
        if (request.method !== 'POST') return json({ error: 'POST { country, type, rules }.' }, 405);
        const body = (await request.json().catch(() => ({}))) as { country?: unknown; type?: unknown; rules?: unknown };
        const types = ['local', 'mobile', 'toll-free'] as const;
        const type = types.find((t) => t === body.type);
        if (typeof body.country !== 'string' || type === undefined || body.rules === undefined) return json({ error: 'Give { country, type: local|mobile|toll-free, rules }: rules as BundleRequirements (fields, documents, nameField, addressIn), or null for none.' }, 400);
        h.fakes.carrier.regulation(body.country, type, body.rules as Parameters<typeof h.fakes.carrier.regulation>[2]);
        return json({ ok: true });
      }
      case '/carrier/offer': {
        if (request.method !== 'POST') return json({ error: 'POST { numbers }.' }, 405);
        const body = (await request.json().catch(() => ({}))) as { numbers?: unknown };
        if (!Array.isArray(body.numbers)) return json({ error: 'Give { numbers }: each { number, country, type: local|mobile|toll-free, abilities, region?, locality? }.' }, 400);
        h.fakes.carrier.offer(body.numbers as Parameters<typeof h.fakes.carrier.offer>[0]);
        return json({ ok: true });
      }
      case '/carrier/decide': {
        if (request.method !== 'POST') return json({ error: 'POST { kind, outcome, reason?, field?, subject?, brand? }.' }, 405);
        const body = (await request.json().catch(() => ({}))) as { kind?: unknown; outcome?: unknown; reason?: unknown; field?: unknown; subject?: unknown; brand?: unknown };
        const kinds = ['regulatory-bundle', 'a2p-brand', 'a2p-campaign', 'toll-free', 'port-in', 'display-name', 'emergency-address'] as const;
        const outcomes = ['approved', 'rejected', 'suspended', 'expired'] as const;
        const kind = kinds.find((k) => k === body.kind);
        const outcome = outcomes.find((o) => o === body.outcome);
        if (kind === undefined || outcome === undefined) return json({ error: `Give { kind, outcome }: kind one of ${kinds.join(', ')}, outcome one of ${outcomes.join(', ')}; reason, field and subject as the carrier gives them.` }, 400);
        const text = (value: unknown) => (typeof value === 'string' && value !== '' ? value : undefined);
        const [reason, field, subject] = [text(body.reason), text(body.field), text(body.subject)];
        const brand = kind === 'a2p-brand' && typeof body.brand === 'object' && body.brand !== null ? (body.brand as NonNullable<Parameters<typeof h.fakes.carrier.decide>[2]>['brand']) : undefined;
        try {
          return json(await h.fakes.carrier.decide(kind, outcome, { ...(reason === undefined ? {} : { reason }), ...(field === undefined ? {} : { field }), ...(subject === undefined ? {} : { subject }), ...(brand === undefined ? {} : { brand }) }));
        } catch (error) {
          return json({ error: (error as Error).message }, 400);
        }
      }
      case '/voice/ring':
      case '/voice/answer':
      case '/voice/talk':
      case '/voice/hangup': {
        if (request.method !== 'POST') return json({ error: 'POST a JSON body.' }, 405);
        const body = (await request.json().catch(() => ({}))) as { from?: unknown; to?: unknown; callId?: unknown; seconds?: unknown; words?: unknown };
        const voice = h.fakes.voice;
        if (url.pathname === '/voice/ring') {
          if (typeof body.from !== 'string' || typeof body.to !== 'string') return json({ error: 'Give { from, to }: the caller and one of the Sub-account’s numbers.' }, 400);
          const rang = await voice.ring({ from: body.from, to: body.to });
          return json({ status: rang.status, callId: rang.externalId ?? null });
        }
        const call = typeof body.callId === 'string' ? voice.calls.find((c) => c.id === body.callId) : voice.calls.at(-1);
        if (!call) return json({ error: 'The fake carrier has no such call.' }, 404);
        if (url.pathname === '/voice/answer') {
          const answered = await voice.answer(call.id);
          return json({ status: answered.status, callId: call.id });
        }
        if (url.pathname === '/voice/talk') {
          if (typeof body.words === 'string') await voice.say(call.id, 'contact', body.words);
          const talked = await voice.talk(call.id, typeof body.seconds === 'number' ? body.seconds : 30);
          return json({ status: talked.status, callId: call.id });
        }
        const ended = await voice.hangup(call.id);
        return json({ status: ended.status, callId: call.id });
      }
      case '/social/sign-in': {
        if (request.method !== 'POST') return json({ error: 'POST { network, name? }.' }, 405);
        const body = (await request.json().catch(() => ({}))) as { network?: unknown; name?: unknown };
        const apis = h.fakes.socialApis;
        const networks = { 'google-ads': apis.googleAds, instagram: apis.instagram, tiktok: apis.tiktok, youtube: apis.youtube, facebook: apis.facebook, threads: apis.threads, linkedin: apis.linkedin, x: apis.x, pinterest: apis.pinterest } as const;
        const network = typeof body.network === 'string' && body.network in networks ? networks[body.network as keyof typeof networks] : null;
        if (!network) return json({ error: `Give { network, name? }: network one of ${Object.keys(networks).join(', ')}.` }, 400);
        const made = network.account(typeof body.name === 'string' && body.name.trim() !== '' ? { name: body.name } : {});
        return json({ code: made.code, ref: made.ref });
      }
      case '/social/networks': {
        if (request.method !== 'POST') return json({ error: 'POST { names }.' }, 405);
        const body = (await request.json().catch(() => ({}))) as { names?: unknown };
        const names = body.names === null ? null : Array.isArray(body.names) && body.names.every((n) => typeof n === 'string') ? body.names : undefined;
        if (names === undefined) return json({ error: 'Give { names }: the networks available, by name, or null for every one.' }, 400);
        h.fakes.marketing.available.names = names;
        return json({ names });
      }
      case '/social/media': {
        if (request.method !== 'POST') return json({ error: 'POST { name, bytes, contentType }.' }, 405);
        const body = (await request.json().catch(() => ({}))) as { name?: unknown; bytes?: unknown; contentType?: unknown };
        if (typeof body.name !== 'string' || !/^[\w.-]{1,80}$/.test(body.name) || typeof body.bytes !== 'number' || body.bytes < 1 || body.bytes > 5_000_000 || typeof body.contentType !== 'string') {
          return json({ error: 'Give { name, bytes, contentType }: a file name, its size (1 to 5,000,000 bytes) and its type.' }, 400);
        }
        return json({ url: h.fakes.socialApis.media(body.name, Math.floor(body.bytes), body.contentType) });
      }
      case '/channels/sign-in': {
        if (request.method !== 'POST') return json({ error: 'POST { channel, name, address?, kind?, linked? }.' }, 405);
        const body = (await request.json().catch(() => ({}))) as { channel?: unknown; name?: unknown; address?: unknown; kind?: unknown; linked?: unknown };
        if (body.channel === 'telegram' && typeof body.name === 'string' && body.name.trim()) return json({ token: h.fakes.telegram.token(body.name) });
        const networks = { whatsapp: h.fakes.whatsapp, facebook: h.fakes.facebook, instagram: h.fakes.instagram, tiktok: h.fakes.tiktok } as const;
        const network = typeof body.channel === 'string' && body.channel in networks ? networks[body.channel as keyof typeof networks] : null;
        const kinds = ['business', 'professional', 'personal'] as const;
        const kindOf = (value: unknown) => kinds.find((k) => k === value);
        if (!network || typeof body.name !== 'string' || body.name.trim() === '') {
          return json({ error: `Give { channel, name }: channel one of ${Object.keys(networks).join(', ')}, the account's cast name; address, kind and linked (names of accounts offered with it) as the network has them.` }, 400);
        }
        const linked = Array.isArray(body.linked) ? body.linked.filter((n): n is string => typeof n === 'string').map((n) => ({ name: n, kind: 'professional' as const })) : [];
        const kind = kindOf(body.kind);
        const code = network.signIn({ name: body.name, ...(typeof body.address === 'string' ? { address: body.address } : {}), ...(kind ? { kind } : {}), ...(linked.length ? { linked } : {}) });
        return json({ code });
      }
      case '/channels/whatsapp/change': {
        if (request.method !== 'POST') return json({ error: 'POST { account, field, value }.' }, 405);
        const body = (await request.json().catch(() => ({}))) as { account?: unknown; field?: unknown; value?: unknown };
        if (typeof body.account !== 'string' || typeof body.field !== 'string' || typeof body.value !== 'object' || body.value === null) {
          return json({ error: "Give { account, field, value }: the number's cast name, Meta's webhook field and its value." }, 400);
        }
        return json(await h.fakes.whatsapp.change(body.account, body.field, body.value as Record<string, unknown>));
      }
      case '/channels/receive': {
        if (request.method !== 'POST') return json({ error: 'POST { channel, account, from, body }.' }, 405);
        const body = (await request.json().catch(() => ({}))) as { channel?: unknown; account?: unknown; from?: unknown; name?: unknown; picture?: unknown; body?: unknown };
        const channels = { whatsapp: h.fakes.whatsapp, facebook: h.fakes.facebook, instagram: h.fakes.instagram, telegram: h.fakes.telegram, tiktok: h.fakes.tiktok } as const;
        const channel = typeof body.channel === 'string' && body.channel in channels ? channels[body.channel as keyof typeof channels] : null;
        if (!channel || typeof body.account !== 'string' || typeof body.from !== 'string' || typeof body.body !== 'string') {
          return json({ error: `Give { channel, account, from, body }: channel one of ${Object.keys(channels).join(', ')}, the account's cast name, the sender and the text.` }, 400);
        }
        const given = typeof body.picture === 'object' && body.picture !== null ? (body.picture as { contentType?: unknown; contentBase64?: unknown }) : null;
        const picture =
          body.picture === true
            ? { contentType: 'image/png', contentBase64: png(96, 96).toString('base64') }
            : given !== null && typeof given.contentType === 'string' && typeof given.contentBase64 === 'string'
              ? { contentType: given.contentType, contentBase64: given.contentBase64 }
              : undefined;
        const received = await channel.receive({ account: body.account, from: body.from, body: body.body, ...(typeof body.name === 'string' ? { name: body.name } : {}), ...(picture === undefined ? {} : { picture }) });
        return json(received);
      }
      case '/channels/raw': {
        if (request.method !== 'POST') return json({ error: 'POST { channel, account, body }.' }, 405);
        const given = (await request.json().catch(() => ({}))) as { channel?: unknown; account?: unknown; body?: unknown };
        const channels = { whatsapp: h.fakes.whatsapp, facebook: h.fakes.facebook, instagram: h.fakes.instagram } as const;
        const channel = typeof given.channel === 'string' && given.channel in channels ? channels[given.channel as keyof typeof channels] : null;
        if (!channel || typeof given.account !== 'string' || typeof given.body !== 'object' || given.body === null) return json({ error: `Give { channel, account, body }: channel one of ${Object.keys(channels).join(', ')}, the account's cast name, and Meta's body.` }, 400);
        return json({ status: await channel.raw(given.account, given.body) });
      }
      case '/channels/file': {
        if (request.method !== 'POST') return json({ error: 'POST { channel, contentType, contentBase64 }.' }, 405);
        const given = (await request.json().catch(() => ({}))) as { channel?: unknown; contentType?: unknown; contentBase64?: unknown };
        if (typeof given.contentType !== 'string' || typeof given.contentBase64 !== 'string') return json({ error: 'Give { channel, contentType, contentBase64 }.' }, 400);
        const bytes = Buffer.from(given.contentBase64, 'base64');
        if (given.channel === 'whatsapp') return json({ id: h.fakes.whatsapp.file(bytes, given.contentType) });
        if (given.channel === 'facebook' || given.channel === 'instagram') return json({ url: h.fakes[given.channel].file(bytes, given.contentType) });
        return json({ error: 'channel is whatsapp, facebook or instagram.' }, 400);
      }
      case '/mailbox/consent':
      case '/mailbox/deliver':
      case '/mailbox/write':
      case '/mailbox/held': {
        if (request.method !== 'POST') return json({ error: 'POST { provider, address, ... }.' }, 405);
        const body = (await request.json().catch(() => ({}))) as { provider?: unknown; address?: unknown; from?: unknown; to?: unknown; subject?: unknown; text?: unknown; inReplyTo?: unknown };
        const provider = body.provider === 'gmail' ? h.fakes.gmail : body.provider === 'outlook' ? h.fakes.outlook : null;
        if (!provider || typeof body.address !== 'string') return json({ error: 'Give { provider: "gmail" | "outlook", address }.' }, 400);
        if (url.pathname === '/mailbox/consent') return json({ code: provider.consent(body.address) });
        if (url.pathname === '/mailbox/held') return json({ inbox: provider.inbox(body.address), sent: provider.sent(body.address), watching: provider.watching(body.address), grants: provider.grants(body.address) });
        const subject = typeof body.subject === 'string' ? body.subject : '';
        const text = typeof body.text === 'string' ? body.text : '';
        const inReplyTo = typeof body.inReplyTo === 'string' ? { inReplyTo: body.inReplyTo } : {};
        if (url.pathname === '/mailbox/deliver') {
          if (typeof body.from !== 'string') return json({ error: 'Give the sender in "from".' }, 400);
          return json(await provider.deliver(body.address, { from: body.from, subject, text, ...inReplyTo }));
        }
        if (typeof body.to !== 'string') return json({ error: 'Give the recipient in "to".' }, 400);
        return json(await provider.write(body.address, { to: body.to, subject, text, ...inReplyTo }));
      }
      case '/imap/account':
      case '/imap/deliver':
      case '/imap/held': {
        if (request.method !== 'POST') return json({ error: 'POST { address, ... }.' }, 405);
        const body = (await request.json().catch(() => ({}))) as { address?: unknown; from?: unknown; subject?: unknown; text?: unknown };
        if (typeof body.address !== 'string') return json({ error: 'Give { address }.' }, 400);
        const imap = h.fakes.imap;
        if (url.pathname === '/imap/account') return json(await imap.account(body.address));
        if (url.pathname === '/imap/held') {
          return json({ inbox: await imap.folder(body.address, 'INBOX'), sent: await imap.folder(body.address, 'Sent'), submitted: imap.submitted(body.address), sessions: imap.sessions(body.address), idling: imap.idling(body.address) });
        }
        if (typeof body.from !== 'string') return json({ error: 'Give the sender in "from".' }, 400);
        return json(await imap.deliver(body.address, { from: body.from, subject: typeof body.subject === 'string' ? body.subject : '', text: typeof body.text === 'string' ? body.text : '' }));
      }
      case '/import-sources/business': {
        if (request.method !== 'POST') return json({ error: 'POST { source, business, access }.' }, 405);
        const body = (await request.json().catch(() => ({}))) as { source?: unknown; business?: unknown; access?: unknown };
        const sources = Object.keys(h.fakes.importSources.sources);
        const business = body.business as { id?: unknown; name?: unknown } | undefined;
        const access = body.access as { token?: unknown; parentToken?: unknown; parentId?: unknown } | undefined;
        const reached = typeof access?.token === 'string' || (typeof access?.parentToken === 'string' && typeof access.parentId === 'string');
        if (typeof body.source !== 'string' || !sources.includes(body.source) || typeof business?.id !== 'string' || typeof business.name !== 'string' || !reached) {
          return json({ error: `Give { source (${sources.join(' or ')}), business: { id, name, ... }, access: { token } or { parentToken, parentId } }.` }, 400);
        }
        type Add = Parameters<Harness['fakes']['importSources']['addBusiness']>;
        const added = h.fakes.importSources.addBusiness(body.source as Add[0], body.business as Add[1], body.access as Add[2]);
        return json({ added: added.id });
      }
      default:
        return json({ error: 'Not found. Try /world, /captured, /token, /manifest, /http/route, /http/requests, /ai/script, /live/published, /dns/publish, /carrier/regulation, /carrier/offer, /voice/ring, /voice/answer, /voice/talk, /voice/hangup, /channels/sign-in, /channels/receive, /channels/raw, /channels/file or /mailbox/consent, /mailbox/deliver, /mailbox/write, /mailbox/held, /imap/account, /imap/deliver, /imap/held, /import-sources/business, /git/push, /git/files, /ads/code, /ads/days.' }, 404);
    }
  };
}
