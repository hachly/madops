// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHmac, randomBytes } from 'node:crypto';
import type { FakeHttp, HttpAnswer } from './fakes-http.ts';

export interface FakeGraphError {
  status?: number;
  code: number;
  subcode?: number;
  message: string;
  details?: string;
}

export interface FakeGraphMessage {
  path: string;
  token: string;
  body: Record<string, unknown>;
  id?: string;
}

interface Number_ {
  id: string;
  display: string;
  name: string;
  onBizApp: boolean;
  platform: string;
  waba: string;
  pinSet: boolean;
  calls: Map<string, string>;
  fields: Record<string, string>;
}

interface Page {
  id: string;
  name: string;
  token: string;
  tasks: string[];
  instagram: { id: string; username: string } | null;
}

export interface FakeMetaGraph {
  readonly app: { appId: string; appSecret: string };
  readonly messages: FakeGraphMessage[];
  readonly uploads: { path: string; token: string; fileName: string | null }[];
  readonly hidden: Map<string, boolean>;
  readonly registered: Map<string, string>;
  readonly subscribed: Set<string>;
  readonly subscribedFields: Map<string, string[]>;
  leadAd(pageId: string, consentWording?: string): { adId: string; formId: string };
  submitLead(adId: string, answers: Record<string, string>, options?: { at?: number; consent?: boolean }): { leadId: string; body: string; signature: string };
  readonly settings: Map<string, unknown>;
  readonly templates: Map<string, Record<string, unknown>>;
  whatsAppSignIn(input: {
    numbers: { display: string; name?: string; onBizApp?: boolean; platform?: string; pinSet?: boolean; quality?: string; nameStatus?: string; limit?: string }[];
    verification?: string;
  }): { code: string; token: string; waba: string; numbers: { id: string; display: string }[] };
  pagesSignIn(input: { pages: { name: string; tasks?: string[]; instagram?: string }[]; business?: boolean }): { code: string; pages: { id: string; token: string; instagram: string | null }[] };
  media(bytes: Buffer, mimeType: string): string;
  callPermission(numberId: string, user: string, status: 'granted' | 'denied' | 'no_permission'): void;
  person(input: { account: string; firstName?: string; lastName?: string; name?: string; username?: string; picture?: string | { bytes: Buffer; mimeType: string }; consent?: boolean }): string;
  consented(person: string): void;
  attachment(bytes: Buffer, mimeType: string, options?: { redirect?: true | string }): string;
  waIdOf(number: string, waId: string): void;
  failNext(path: string, error: FakeGraphError | 'timeout'): void;
  webhook(body: unknown, secret?: string): { body: string; signature: string };
}

const AD_SCOPES = ['ads_management', 'pages_show_list', 'leads_retrieval', 'pages_manage_metadata'];
const id = () => String(10 ** 14 + Math.floor(Math.random() * 9 * 10 ** 14));

export function installMetaGraph(http: FakeHttp, app = { appId: id(), appSecret: randomBytes(16).toString('hex') }): FakeMetaGraph {
  const codes = new Map<string, { kind: 'whatsapp'; token: string } | { kind: 'pages'; token: string }>();
  const businessTokens = new Map<string, string>();
  const userTokens = new Map<string, string[]>();
  const businessOf = new Map<string, string>();
  const numbers = new Map<string, Number_>();
  const verifications = new Map<string, string>();
  const pages = new Map<string, Page>();
  const files = new Map<string, { bytes: Buffer; mime: string }>();
  const failures = new Map<string, FakeGraphError | 'timeout'>();
  const messages: FakeGraphMessage[] = [];
  const uploads: { path: string; token: string; fileName: string | null }[] = [];
  const hidden = new Map<string, boolean>();
  const registered = new Map<string, string>();
  const subscribed = new Set<string>();
  const subscribedFields = new Map<string, string[]>();
  const ads = new Map<string, { pageId: string; formId: string; consentWording?: string }>();
  const leads = new Map<string, { id: string; ad_id: string; form_id: string; created_time: string; field_data: { name: string; values: string[] }[]; custom_disclaimer_responses: { checkbox_key: string; is_checked: boolean }[] }>();
  const settings = new Map<string, unknown>();
  const templates = new Map<string, Record<string, unknown>>();
  const people = new Map<string, { account: string; fields: Record<string, string>; consent: boolean }>();
  const waIds = new Map<string, string>();
  const assets = new Map<string, { bytes: Buffer; mime: string; redirect?: true | string }>();
  const cdn = new Map<string, { bytes: Buffer; mime: string }>();
  const pictures = new Map<string, { bytes: Buffer; mime: string }>();

  const error = (e: FakeGraphError): HttpAnswer => ({
    status: e.status ?? 400,
    body: { error: { message: e.message, type: 'OAuthException', code: e.code, ...(e.subcode === undefined ? {} : { error_subcode: e.subcode }), ...(e.details === undefined ? {} : { error_data: { details: e.details } }), fbtrace_id: 'Atrace' } },
  });
  const bad = (message: string, code = 100) => error({ code, message });

  const tokenOf = (request: Request, url: URL): string | null => {
    const header = request.headers.get('authorization');
    const token = header?.startsWith('Bearer ') ? header.slice(7) : url.searchParams.get('access_token');
    if (token === null || token === undefined) return null;
    const proof = url.searchParams.get('appsecret_proof');
    if (proof !== null && proof !== createHmac('sha256', app.appSecret).update(token).digest('hex')) return null;
    return token;
  };
  const pageByToken = (token: string) => [...pages.values()].find((p) => p.token === token);
  const wabaOfToken = (token: string) => businessTokens.get(token);

  async function form(request: Request): Promise<Record<string, string>> {
    const type = request.headers.get('content-type') ?? '';
    const text = await request.text();
    if (type.includes('application/json')) return Object.fromEntries(Object.entries(JSON.parse(text) as Record<string, unknown>).map(([k, v]) => [k, typeof v === 'string' ? v : JSON.stringify(v)]));
    if (type.includes('multipart/form-data')) {
      const out: Record<string, string> = {};
      for (const m of text.matchAll(/name="([^"]+)"(?:; filename="([^"]*)")?\r\n(?:Content-Type: [^\r]*\r\n)?\r\n([\s\S]*?)\r\n--/g)) out[m[1] ?? ''] = m[2] !== undefined ? `file:${m[2]}` : (m[3] ?? '');
      return out;
    }
    return Object.fromEntries(new URLSearchParams(text));
  }

  http.serve('graph.facebook.com', async (request) => {
    const url = new URL(request.url);
    const path = url.pathname.replace(/^\/v\d+\.\d+/, '');
    for (const [suffix, failure] of failures) {
      if (!path.endsWith(suffix)) continue;
      failures.delete(suffix);
      if (failure === 'timeout') return { timeout: true };
      return error(failure);
    }
    const q = url.searchParams;
    if (path === '/oauth/access_token') {
      if (q.get('client_id') !== app.appId || q.get('client_secret') !== app.appSecret) return bad('Error validating client secret.', 1);
      if (q.get('grant_type') === 'fb_exchange_token') {
        const short = q.get('fb_exchange_token') ?? '';
        const owned = userTokens.get(short);
        if (!owned) return bad('Invalid OAuth access token.', 190);
        const long = `long-${short}`;
        userTokens.set(long, owned);
        return { status: 200, body: { access_token: long, token_type: 'bearer', expires_in: 5_184_000 } };
      }
      const code = codes.get(q.get('code') ?? '');
      if (!code) return bad('This authorization code has been used.', 100);
      codes.delete(q.get('code') ?? '');
      return { status: 200, body: { access_token: code.token, token_type: 'bearer' } };
    }
    if (path === '/debug_token') {
      if (tokenOf(request, url) !== `${app.appId}|${app.appSecret}`) return bad('Invalid app token.', 190);
      const asked = q.get('input_token') ?? '';
      if (userTokens.has(asked)) return { status: 200, body: { data: { app_id: app.appId, is_valid: true, ...(businessOf.has(asked) ? { expires_at: 0 } : { type: 'USER' }), scopes: AD_SCOPES } } };
      const waba = wabaOfToken(asked);
      if (!waba) return { status: 200, body: { data: { is_valid: false } } };
      return { status: 200, body: { data: { app_id: app.appId, is_valid: true, scopes: ['whatsapp_business_management', 'whatsapp_business_messaging'], granular_scopes: [{ scope: 'whatsapp_business_management', target_ids: [waba] }, { scope: 'whatsapp_business_messaging', target_ids: [waba] }] } } };
    }
    const token = tokenOf(request, url);
    if (token === null) return bad('An active access token must be used to query information about the current user.', 2500);
    const parts = path.split('/').filter(Boolean);
    const [first, second] = parts;
    const owned = userTokens.get(token);
    if (owned && path === '/me' && (q.get('fields') ?? '').split(',').includes('client_business_id')) {
      const business = businessOf.get(token);
      if (!business) return bad('(#190) The client_business_id field can only be accessed using a Business Integration System User access token.', 190);
      return { status: 200, body: { id: owned[0], client_business_id: business } };
    }
    const ownAds = [...ads].filter(([, ad]) => owned?.includes(ad.pageId));
    const accountId = owned?.[0];
    if (ownAds.length && accountId) {
      const account = { id: `act_${accountId}`, currency: 'USD', timezone_name: 'UTC', name: 'Test ads', user_tasks: ['MANAGE'] };
      if (path === '/me') return { status: 200, body: { id: accountId } };
      if (path === '/me/permissions') return { status: 200, body: { data: AD_SCOPES.map(permission => ({ permission, status: 'granted' })) } };
      if (path === '/me/adaccounts') return { status: 200, body: { data: [account] } };
      if (path === `/${accountId}/events` && request.method === 'POST') return { status: 200, body: { events_received: 1, messages: [], fbtrace_id: `trace-${id()}` } };
      if (first === account.id) {
        if (second === 'adspixels') return { status: 200, body: { data: [{ id: accountId }] } };
        if (!second) return { status: 200, body: account };
        const data = second === 'ads' ? ownAds.map(([id, ad]) => ({ id, name: 'Test lead ad', effective_status: 'ACTIVE', creative: { object_story_spec: { page_id: ad.pageId, link_data: { call_to_action: { value: { lead_gen_form_id: ad.formId } } } } } })) : [];
        return { status: 200, body: { data } };
      }
    }
    if (first && request.method === 'GET') {
      const lead = leads.get(first);
      const ad = lead ? ads.get(lead.ad_id) : [...ads.values()].find(a => a.formId === first);
      if (ad) {
        if (pageByToken(token)?.id !== ad.pageId) return bad('This lead requires its Page token.', 200);
        if (lead && !second) return { status: 200, body: lead };
        if (!second && first === ad.formId) {
          const checkboxes = ad.consentWording ? [{ key: 'mados_consent', text: ad.consentWording }] : [];
          return { status: 200, body: { legal_content: { custom_disclaimer: { checkboxes } } } };
        }
        if (second === 'leads') return { status: 200, body: { data: [...leads.values()].filter(l => l.form_id === first) } };
      }
    }
    if (path === '/me/accounts') {
      const owned = userTokens.get(token);
      if (!owned) return bad('Invalid OAuth access token.', 190);
      return {
        status: 200,
        body: {
          data: owned.flatMap((pid) => {
            const p = pages.get(pid);
            return p ? [{ id: p.id, name: p.name, access_token: p.token, tasks: p.tasks, ...(p.instagram ? { instagram_business_account: { id: p.instagram.id, username: p.instagram.username } } : {}) }] : [];
          }),
          paging: { cursors: { before: 'b', after: 'a' } },
        },
      };
    }
    if (path === '/me/messages' || path === '/me/message_attachments') {
      const page = pageByToken(token);
      if (!page) return bad('Invalid OAuth access token.', 190);
      if (path === '/me/message_attachments') {
        const f = await form(request);
        uploads.push({ path, token, fileName: f['filedata']?.replace(/^file:/, '') ?? null });
        return { status: 200, body: { attachment_id: id() } };
      }
      const body = JSON.parse(await request.text()) as Record<string, unknown>;
      const mid = `m_${randomBytes(12).toString('hex')}`;
      messages.push({ path: `/${page.id}/messages`, token, body, id: mid });
      const recipient = (body['recipient'] as { id?: unknown } | undefined)?.id;
      return { status: 200, body: { recipient_id: typeof recipient === 'string' ? recipient : '', message_id: mid } };
    }
    if (first !== undefined && numbers.has(first)) {
      const n = numbers.get(first) as Number_;
      if (wabaOfToken(token) !== n.waba && token !== 'system-user-token') return bad('Invalid OAuth access token.', 190);
      if (second === 'register') {
        const f = await form(request);
        if (n.pinSet) return error({ code: 133005, message: 'Two step verification PIN mismatch.' });
        registered.set(n.id, f['pin'] ?? '');
        return { status: 200, body: { success: true } };
      }
      if (second === 'messages') {
        const body = JSON.parse(await request.text()) as Record<string, unknown>;
        const wamid = `wamid.${randomBytes(16).toString('base64url')}`;
        messages.push({ path, token, body, id: wamid });
        return { status: 200, body: { messaging_product: 'whatsapp', contacts: [{ input: body['to'], wa_id: waIds.get(String(body['to'])) ?? body['to'] }], messages: [{ id: wamid }] } };
      }
      if (second === 'media') {
        const f = await form(request);
        uploads.push({ path, token, fileName: f['file']?.replace(/^file:/, '') ?? null });
        return { status: 200, body: { id: id() } };
      }
      if (second === undefined && request.method === 'GET') {
        const asked = (q.get('fields') ?? '').split(',').filter((f) => f !== '');
        const unknown = asked.find((f) => !(f in n.fields) && !['id', 'display_phone_number', 'verified_name'].includes(f));
        if (unknown !== undefined) return bad(`(#100) Tried accessing nonexisting field (${unknown}) on node type (WhatsAppBusinessPhoneNumber)`);
        return { status: 200, body: { id: n.id, ...Object.fromEntries(asked.flatMap((f) => (n.fields[f] === undefined ? [] : [[f, n.fields[f]]]))) } };
      }
      if (second === 'call_permissions') return { status: 200, body: { messaging_product: 'whatsapp', permission: { status: n.calls.get(q.get('user_wa_id') ?? '') ?? 'no_permission' } } };
      if (second === 'settings') {
        settings.set(n.id, JSON.parse(await request.text()) as unknown);
        return { status: 200, body: { success: true } };
      }
    }
    if (first !== undefined && second === undefined && request.method === 'GET' && verifications.has(first)) {
      if (wabaOfToken(token) !== first) return bad('Unsupported get request.', 100);
      return { status: 200, body: { id: first, business_verification_status: verifications.get(first) } };
    }
    if (first !== undefined && second === 'phone_numbers') {
      if (wabaOfToken(token) !== first) return bad('Unsupported get request.', 100);
      return { status: 200, body: { data: [...numbers.values()].filter((n) => n.waba === first).map((n) => ({ id: n.id, display_phone_number: `+${n.display}`, verified_name: n.name, platform_type: n.platform, is_on_biz_app: n.onBizApp })) } };
    }
    if (first !== undefined && second === 'message_templates') {
      if (wabaOfToken(token) !== first) return bad('Unsupported post request.', 100);
      const body = JSON.parse(await request.text()) as Record<string, unknown>;
      const key = `${first}:${String(body['name'])}:${String(body['language'])}`;
      if (templates.has(key)) return error({ code: 100, subcode: 2388024, message: 'Invalid parameter', details: `Content in this language already exists for ${String(body['name'])}.` });
      templates.set(key, body);
      return { status: 200, body: { id: id(), status: 'PENDING', category: body['category'] } };
    }
    if (first !== undefined && second === 'subscribed_apps') {
      if (wabaOfToken(token) !== first && pageByToken(token)?.id !== first) return bad('Unsupported post request.', 100);
      if (request.method === 'GET') return { status: 200, body: { data: subscribed.has(first) ? [{ id: app.appId, subscribed_fields: subscribedFields.get(first) ?? [] }] : [] } };
      const fields = (await form(request))['subscribed_fields'];
      if (fields) subscribedFields.set(first, fields.split(','));
      subscribed.add(first);
      return { status: 200, body: { success: true } };
    }
    if (first !== undefined && files.has(first) && second === undefined) {
      return { status: 200, body: { url: `https://lookaside.fbsbx.com/whatsapp_business/attachments/?mid=${first}`, mime_type: files.get(first)?.mime, id: first } };
    }
    if (first !== undefined && (second === 'comments' || second === 'replies')) {
      if (!pageByToken(token)) return bad('Invalid OAuth access token.', 190);
      const f = await form(request);
      const reply = `${first}_${id()}`;
      messages.push({ path, token, body: f, id: reply });
      return { status: 200, body: { id: reply } };
    }
    if (first !== undefined && second === undefined && request.method === 'GET' && people.has(first)) {
      const person = people.get(first) as { account: string; fields: Record<string, string>; consent: boolean };
      const page = pageByToken(token);
      if (!page || (page.id !== person.account && page.instagram?.id !== person.account)) return bad(`Unsupported get request. Object with ID '${first}' does not exist, cannot be loaded due to missing permissions, or does not support this operation.`);
      if (!person.consent) return error({ code: 230, message: 'User consent is required to access user profile' });
      const asked = (q.get('fields') ?? '').split(',').filter((f) => f !== '');
      return { status: 200, body: { ...Object.fromEntries(asked.flatMap((f) => (person.fields[f] === undefined ? [] : [[f, person.fields[f]]]))), id: first } };
    }
    if (first !== undefined && second === undefined && request.method === 'POST') {
      if (!pageByToken(token)) return bad('Invalid OAuth access token.', 190);
      const f = await form(request);
      hidden.set(first, (f['is_hidden'] ?? f['hide']) === 'true');
      return { status: 200, body: { success: true } };
    }
    return bad(`Unsupported ${request.method.toLowerCase()} request.`, 100);
  });

  http.serve('platform-lookaside.fbsbx.com', (request) => {
    const url = new URL(request.url);
    const picture = url.pathname === '/platform/profilepic/' ? pictures.get(`${url.searchParams.get('psid') ?? ''}:${url.searchParams.get('ext') ?? ''}`) : undefined;
    if (!picture) return { status: 404, body: 'not found' };
    return { status: 200, body: new Uint8Array(picture.bytes), headers: { 'content-type': picture.mime } };
  });

  http.serve('lookaside.fbsbx.com', (request) => {
    const url = new URL(request.url);
    if (url.pathname === '/ig_messaging_cdn/') {
      const assetId = url.searchParams.get('asset_id') ?? '';
      const asset = assets.get(assetId);
      if (!asset || url.searchParams.get('signature') === null) return { status: 404, body: 'not found' };
      if (typeof asset.redirect === 'string') return { status: 302, headers: { location: asset.redirect } };
      if (asset.redirect === true) {
        const signed = randomBytes(12).toString('base64url');
        cdn.set(`${assetId}:${signed}`, { bytes: asset.bytes, mime: asset.mime });
        return { status: 302, headers: { location: `https://scontent.cdninstagram.com/o1/v/t16/f2/m69/${assetId}?_nc_sig=${signed}` } };
      }
      return { status: 200, body: new Uint8Array(asset.bytes), headers: { 'content-type': asset.mime } };
    }
    const file = files.get(url.searchParams.get('mid') ?? '');
    const header = request.headers.get('authorization');
    if (!file || !header?.startsWith('Bearer ') || !businessTokens.has(header.slice(7))) return { status: 404, body: 'not found' };
    return { status: 200, body: new Uint8Array(file.bytes), headers: { 'content-type': file.mime } };
  });

  http.serve('scontent.cdninstagram.com', (request) => {
    const url = new URL(request.url);
    const file = cdn.get(`${url.pathname.split('/').pop() ?? ''}:${url.searchParams.get('_nc_sig') ?? ''}`);
    if (!file) return { status: 403, body: 'URL signature mismatch' };
    return { status: 200, body: new Uint8Array(file.bytes), headers: { 'content-type': file.mime } };
  });

  return {
    app,
    messages,
    uploads,
    hidden,
    registered,
    subscribed,
    subscribedFields,
    leadAd(pageId, consentWording) {
      const adId = id();
      const formId = id();
      ads.set(adId, { pageId, formId, ...(consentWording === undefined ? {} : { consentWording }) });
      return { adId, formId };
    },
    submitLead(adId, answers, options = {}) {
      const ad = ads.get(adId);
      if (!ad) throw new Error('No such lead ad');
      const leadId = id();
      const at = new Date(options.at ?? Date.now());
      leads.set(leadId, { id: leadId, ad_id: adId, form_id: ad.formId, created_time: at.toISOString(),
        field_data: Object.entries(answers).map(([name, value]) => ({ name, values: [value] })),
        custom_disclaimer_responses: options.consent === undefined ? [] : [{ checkbox_key: 'mados_consent', is_checked: options.consent }],
      });
      const post = this.webhook({ object: 'page', entry: [{ id: ad.pageId, changes: [{ field: 'leadgen', value: { leadgen_id: leadId, form_id: ad.formId, page_id: ad.pageId, ad_id: adId, adgroup_id: '100002', created_time: Math.floor(at.getTime() / 1000) } }] }] });
      return { leadId, ...post };
    },
    settings,
    templates,
    whatsAppSignIn(input) {
      const waba = id();
      const token = `EAAbiz${randomBytes(16).toString('hex')}`;
      businessTokens.set(token, waba);
      verifications.set(waba, input.verification ?? 'not_verified');
      const made = input.numbers.map((n) => {
        const fields = { quality_rating: n.quality ?? 'GREEN', name_status: n.nameStatus ?? 'APPROVED', whatsapp_business_manager_messaging_limit: n.limit ?? 'TIER_250' };
        const number: Number_ = { id: id(), display: n.display.replace(/\D/g, ''), name: n.name ?? 'Acme', onBizApp: n.onBizApp === true, platform: n.platform ?? 'NOT_APPLICABLE', waba, pinSet: n.pinSet === true, calls: new Map(), fields };
        numbers.set(number.id, number);
        return { id: number.id, display: number.display };
      });
      const code = `code-${randomBytes(12).toString('hex')}`;
      codes.set(code, { kind: 'whatsapp', token });
      return { code, token, waba, numbers: made };
    },
    pagesSignIn(input) {
      const user = `EAAuser${randomBytes(16).toString('hex')}`;
      const made = input.pages.map((p) => {
        const page: Page = { id: id(), name: p.name, token: `EAApage${randomBytes(16).toString('hex')}`, tasks: p.tasks ?? ['MANAGE', 'MESSAGING'], instagram: p.instagram === undefined ? null : { id: id(), username: p.instagram } };
        pages.set(page.id, page);
        return { id: page.id, token: page.token, instagram: page.instagram?.id ?? null };
      });
      userTokens.set(user, made.map((p) => p.id));
      if (input.business) businessOf.set(user, id());
      const code = `code-${randomBytes(12).toString('hex')}`;
      codes.set(code, { kind: 'pages', token: user });
      return { code, pages: made };
    },
    media(bytes, mimeType) {
      const mediaId = id();
      files.set(mediaId, { bytes, mime: mimeType });
      return mediaId;
    },
    callPermission(numberId, user, status) {
      numbers.get(numberId)?.calls.set(user.replace(/\D/g, ''), status);
    },
    person(input) {
      const personId = id();
      const fields: Record<string, string> = {};
      if (input.firstName !== undefined) fields['first_name'] = input.firstName;
      if (input.lastName !== undefined) fields['last_name'] = input.lastName;
      if (input.name !== undefined) fields['name'] = input.name;
      if (input.username !== undefined) fields['username'] = input.username;
      if (typeof input.picture === 'string') fields['profile_pic'] = input.picture;
      else if (input.picture !== undefined) {
        const ext = randomBytes(8).toString('hex');
        pictures.set(`${personId}:${ext}`, { bytes: input.picture.bytes, mime: input.picture.mimeType });
        fields['profile_pic'] = `https://platform-lookaside.fbsbx.com/platform/profilepic/?psid=${personId}&ext=${ext}`;
      }
      people.set(personId, { account: input.account, fields, consent: input.consent !== false });
      return personId;
    },
    consented(person) {
      const known = people.get(person);
      if (known) known.consent = true;
    },
    waIdOf(number, waId) {
      waIds.set(number.replace(/\D/g, ''), waId);
    },
    attachment(bytes, mimeType, options = {}) {
      const asset = id();
      assets.set(asset, { bytes, mime: mimeType, ...(options.redirect === undefined ? {} : { redirect: options.redirect }) });
      return `https://lookaside.fbsbx.com/ig_messaging_cdn/?asset_id=${asset}&signature=${randomBytes(12).toString('base64url')}`;
    },
    failNext(path, failure) {
      failures.set(path, failure);
    },
    webhook(body, secret = app.appSecret) {
      const text = JSON.stringify(body);
      return { body: text, signature: `sha256=${createHmac('sha256', secret).update(text).digest('hex')}` };
    },
  };
}
