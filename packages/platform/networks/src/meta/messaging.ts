// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash, createHmac, randomBytes } from 'node:crypto';
import type { Network } from '@mados/code-runtime';
import { WHATSAPP_ERRORS } from '@mados/shared/whatsapp';
import { failedAfterWrite, type SendProvider, type SendRequest, type SendResult } from '@mados/engine';
import type pg from 'pg';
import { Trouble, Unreached, callerFor, obj, str, type Answer } from '../http.ts';
import { exchangeCode, grantedScopes, graphError, graphOf, graphTrouble, isRateLimit, isRevoked, longLived, said, type Graph, type GraphCall, type GraphError, type MetaApp } from './graph.ts';
import { readPost, type MetaPost } from './posts.ts';
import { numberStore, sendStore, type NumberStore, type SendStore } from './store.ts';

export type MetaChannel = 'whatsapp' | 'facebook' | 'instagram';
export const META_CHANNELS: readonly MetaChannel[] = ['whatsapp', 'facebook', 'instagram'];

const LABEL: Readonly<Record<MetaChannel, string>> = { whatsapp: 'WhatsApp', facebook: 'Messenger', instagram: 'Instagram' };

export interface MetaAccount {
  channel: MetaChannel;
  name: string;
  address: string | null;
  externalId: string;
  displayName: string | null;
  abilities: string[];
  webhookSecret: string;
  key: string;
  businessApp?: boolean;
  quality?: MetaQuality;
  standing?: MetaStanding;
}

export interface MetaQuality {
  rating: 'high' | 'medium' | 'low';
  messagingLimit: number | null;
}

export interface MetaStanding {
  nameStatus: 'approved' | 'available-without-review' | 'pending-review' | 'declined' | 'expired' | 'none' | null;
  nameRejection: string | null;
  businessVerification: 'verified' | 'pending' | 'not-verified' | 'rejected' | 'expired' | 'revoked' | 'ineligible' | 'failed' | null;
}

const QUALITY: Readonly<Record<string, MetaQuality['rating']>> = { GREEN: 'high', YELLOW: 'medium', RED: 'low' };
const NAME_STATUS: Readonly<Record<string, NonNullable<MetaStanding['nameStatus']>>> = {
  APPROVED: 'approved',
  AVAILABLE_WITHOUT_REVIEW: 'available-without-review',
  PENDING_REVIEW: 'pending-review',
  DECLINED: 'declined',
  EXPIRED: 'expired',
  NONE: 'none',
};
const VERIFICATION: Readonly<Record<string, NonNullable<MetaStanding['businessVerification']>>> = {
  verified: 'verified',
  pending: 'pending',
  pending_need_more_info: 'pending',
  pending_submission: 'pending',
  not_verified: 'not-verified',
  rejected: 'rejected',
  expired: 'expired',
  revoked: 'revoked',
  ineligible: 'ineligible',
  failed: 'failed',
};

function tierLimit(value: unknown): number | null {
  const tier = typeof value === 'string' ? /^TIER_(\d+)(K)?$/i.exec(value) : null;
  return tier ? Number(tier[1]) * (tier[2] ? 1000 : 1) : null;
}

export type MetaConnectResult = { ok: true; accounts: MetaAccount[]; offered: { channel: MetaChannel; name: string; externalId: string }[] } | { ok: false; reason: string };

export interface MediaSource {
  id?: string;
  url?: string;
  fileName?: string;
  contentType?: string;
}

export interface MetaTemplate {
  name: string;
  language: string;
  category: 'utility' | 'marketing' | 'authentication';
  header: { kind: 'text' | 'image' | 'video' | 'document'; text?: string | undefined } | null;
  body: string;
  variables: readonly { name: string; sample?: string | undefined }[];
  buttons: readonly { kind: 'reply' | 'url' | 'phone' | 'opt-out'; text: string; value?: string | undefined }[];
  cards: readonly unknown[];
}

export interface MetaProfile {
  firstName: string | null;
  lastName: string | null;
  pictureUrl: string | null;
  username?: string;
  followerCount?: number;
  verified?: boolean;
  followsBusiness?: boolean;
  businessFollows?: boolean;
}

const INSTAGRAM_MORE = 'follower_count,is_verified_user,is_user_follow_business,is_business_follow_user';

export type TemplateAnswer = { ok: true; status: 'pending' | 'approved' | 'rejected'; reason: string | null } | { ok: false; reason: string };

export interface MetaConnector {
  connect(credentials: Readonly<Record<string, string>>, options: { name: string | null; includeLinked: boolean }): Promise<MetaConnectResult>;
  hideComment?(request: { account: string; commentId: string; hidden: boolean; key?: string }): Promise<{ success: true }>;
  media(request: { account: string; source: MediaSource; key?: string; maxBytes?: number }): Promise<{ fileName: string; contentType: string; contentBase64: string } | null>;
  profile?(request: { account: string; person: string; key?: string }): Promise<MetaProfile | null>;
  post?(request: { account: string; postId: string; key?: string; commentId?: string }): Promise<MetaPost | null>;
  submitTemplate?(request: { account: string; key?: string; template: MetaTemplate }): Promise<TemplateAnswer>;
}

export interface MetaMessagingOptions {
  leadgen?: boolean;
  app: MetaApp;
  network: Network;
  system: pg.Pool;
  pinKey: Buffer;
  onError: (error: unknown) => void;
}

export interface MetaMessaging {
  readonly app: MetaApp;
  readonly connectors: Readonly<Record<MetaChannel, MetaConnector>>;
  readonly provider: SendProvider;
  readonly sends: SendStore;
  readonly numbers: NumberStore;
  readonly graph: Graph;
  subscribePage(request: { channel: 'facebook' | 'instagram'; account: string; key: string }): Promise<{ fields: readonly string[]; refused: string | null }>;
}

export const META_PAGE_FIELDS: readonly string[] = ['messages', 'messaging_postbacks', 'message_deliveries', 'message_reads', 'message_echoes', 'message_reactions', 'message_edits', 'feed'];
export const META_PAGE_LEAD_FIELDS: readonly string[] = [...META_PAGE_FIELDS, 'leadgen'];
const PAGE_FIELDS_BEFORE: readonly string[] = ['messages', 'messaging_postbacks', 'message_deliveries', 'message_reads', 'message_echoes', 'feed'];

function fieldsRefused(e: GraphError): boolean {
  if (e.status < 400 || e.status >= 500 || e.status === 429 || isRevoked(e) || isRateLimit(e) || e.subcode === 33) return false;
  return e.code === 100 || e.code === 10 || e.code === 200 || /subscribed_fields/i.test(e.message);
}

function reasonOf(error: unknown, label: string): string {
  if (error instanceof Trouble) return error.message;
  if (error instanceof Unreached) return `${label} could not be reached: ${error.message}`;
  return `${label} failed: ${error instanceof Error ? error.message : String(error)}`;
}

const META_ID = /^[0-9]{1,30}$/;
const digits = (number: string): string => number.replace(/\D/g, '');

const MESSENGER_WINDOW = 2018278;

function sendFailure(channel: MetaChannel, e: GraphError): SendResult {
  const label = LABEL[channel];
  const code = e.code === undefined ? String(e.status) : String(e.code);
  if (isRevoked(e)) return { status: 'refused', reason: `${label} no longer accepts this account's sign-in (${said(e)}, code ${code}); reconnect it.`, code: 'revoked' };
  if (e.code === 131056) return { status: 'throttled', retryAfterSeconds: e.retryAfterSeconds ?? 10 };
  if (isRateLimit(e)) return { status: 'throttled', retryAfterSeconds: e.retryAfterSeconds ?? 60 };
  if (e.code === 131016 || e.code === 133004 || e.code === 1200) return { status: 'unavailable', retryAfterSeconds: e.retryAfterSeconds ?? 30 };
  if (failedAfterWrite({ graphCode: e.code, status: e.status }) || e.code === 131000) return { status: 'uncertain' };
  if (channel === 'whatsapp' && e.code !== undefined && WHATSAPP_ERRORS[e.code] !== undefined) return { status: 'refused', reason: `${WHATSAPP_ERRORS[e.code] ?? ''} (${said(e)})`, code };
  if (channel !== 'whatsapp') {
    if (e.subcode === MESSENGER_WINDOW) return { status: 'refused', reason: `${label}'s reply window is closed for this person: ${said(e)}`, code };
    if (e.code === 551 || e.subcode === 1545041) return { status: 'refused', reason: `This person is not available on ${label} right now.`, code };
    if (e.subcode === 2018001) return { status: 'refused', reason: `${label} has no such person for this account.`, code };
    if (e.code === 100 && e.subcode === 33) return { status: 'refused', reason: said(e), code: '100' };
  }
  return { status: 'refused', reason: `${label} refused the message: ${said(e)}`, code };
}

function multipart(fields: Readonly<Record<string, string>>, file: { field: string; name: string; contentType: string; bytes: Uint8Array }): { body: Uint8Array; contentType: string } {
  const boundary = `----mados${randomBytes(12).toString('hex')}`;
  const quote = (s: string) => s.replace(/["\r\n\\]/g, '_');
  const parts: Buffer[] = [];
  for (const [name, value] of Object.entries(fields)) parts.push(Buffer.from(`--${boundary}\r\nContent-Disposition: form-data; name="${quote(name)}"\r\n\r\n${value}\r\n`, 'utf8'));
  parts.push(Buffer.from(`--${boundary}\r\nContent-Disposition: form-data; name="${quote(file.field)}"; filename="${quote(file.name)}"\r\nContent-Type: ${file.contentType}\r\n\r\n`, 'utf8'));
  parts.push(Buffer.from(file.bytes));
  parts.push(Buffer.from(`\r\n--${boundary}--\r\n`, 'utf8'));
  return { body: Buffer.concat(parts), contentType: `multipart/form-data; boundary=${boundary}` };
}

type WhatsAppKind = 'image' | 'video' | 'audio' | 'document';
function whatsAppKind(contentType: string): WhatsAppKind {
  const t = contentType.toLowerCase().split(';')[0]?.trim() ?? '';
  if (t === 'image/jpeg' || t === 'image/png') return 'image';
  if (t === 'video/mp4' || t === 'video/3gpp') return 'video';
  if (['audio/aac', 'audio/mp4', 'audio/mpeg', 'audio/amr', 'audio/ogg'].includes(t)) return 'audio';
  return 'document';
}

type AttachmentKind = 'image' | 'video' | 'audio' | 'file';
function attachmentKind(contentType: string): AttachmentKind {
  const t = contentType.toLowerCase();
  if (t.startsWith('image/')) return 'image';
  if (t.startsWith('video/')) return 'video';
  if (t.startsWith('audio/')) return 'audio';
  return 'file';
}

const MAX_TEXT: Readonly<Record<MetaChannel, number>> = { whatsapp: 4096, facebook: 2000, instagram: 1000 };

export const META_SEND_TIMEOUT_MS = 20_000;

const MEDIA_HOSTS = [/(^|\.)fbcdn\.net$/, /(^|\.)fbsbx\.com$/, /(^|\.)cdninstagram\.com$/, /(^|\.)facebook\.com$/];
const isMediaHost = (host: string): boolean => MEDIA_HOSTS.some((pattern) => pattern.test(host.toLowerCase()));
const MAX_MEDIA_BYTES = 25 * 1024 * 1024;
const MEDIA_HOPS = 3;
const MEDIA_TIMEOUT_MS = 60_000;

function unread(label: string, host: string, hops: number, why: string, token?: string): Error {
  const after = hops === 0 ? '' : ` after ${hops} redirect${hops === 1 ? '' : 's'}`;
  return new Error(`${label}'s file was not read from ${host}${after}: ${withoutSecrets(why, token)}`);
}

function withoutSecrets(text: string, token?: string): string {
  const named = token === undefined || token === '' ? text : text.split(token).join('…');
  return named
    .replace(/\bhttps?%3A%2F%2F[^\s"'<>]*/gi, 'an address')
    .replace(/\b[a-z][a-z0-9+.-]*:\/\/[^\s"'<>]+/gi, (address) => hostOf(address) ?? 'an address')
    .replace(/\bBearer\s+[^\s"']+/gi, 'Bearer …')
    .replace(/\baccess_token=[^\s&"']*/gi, 'access_token=…')
    .replace(/\?[^\s"']*/g, '');
}

function hostOf(address: string): string | null {
  try {
    return new URL(address).hostname;
  } catch {
    return null;
  }
}

async function mediaGet(network: Network, label: string, first: URL, token: string | undefined, maxBytes: number): Promise<{ answer: Answer; hops: number; host: string }> {
  const deadline = performance.now() + MEDIA_TIMEOUT_MS;
  let at = first;
  for (let hops = 0; ; hops++) {
    const host = at.hostname;
    const left = Math.ceil(deadline - performance.now());
    if (left <= 0) throw unread(label, host, hops, 'it did not answer in time.');
    const seen: { location: string | null } = { location: null };
    const noting: Network = {
      lookup: (name) => inTime(network.lookup(name), left),
      send: async (address, request) => {
        const response = await network.send(address, request);
        seen.location = response.status >= 300 && response.status < 400 ? response.headers.get('location') : null;
        return response;
      },
    };
    const headers: Record<string, string> = { accept: '*/*', ...(hops === 0 && token !== undefined ? { authorization: `Bearer ${token}` } : {}) };
    try {
      const answer = await callerFor(noting, [host])({ method: 'GET', url: at.href, headers, maxBytes, timeoutMs: left });
      return { answer, hops, host };
    } catch (error) {
      if (seen.location === null) throw unread(label, host, hops, error instanceof Error ? error.message : String(error), token);
    }
    if (hops >= MEDIA_HOPS) throw unread(label, first.hostname, hops, `it redirected more than ${MEDIA_HOPS} times.`);
    let next: URL;
    try {
      next = new URL(seen.location, at);
    } catch {
      throw unread(label, host, hops, 'it redirected to something that is not a web address.');
    }
    if (next.protocol !== 'https:') throw unread(label, host, hops, `it redirected to ${next.hostname} over ${next.protocol.replace(/:$/, '')}, not https.`);
    if (next.username !== '' || next.password !== '') throw unread(label, host, hops, `it redirected to ${next.hostname} with a user name or password in the address.`);
    if (!isMediaHost(next.hostname)) throw unread(label, host, hops, `it redirected to ${next.hostname}, which is not one of Meta's media hosts.`);
    if (token !== undefined && token !== '' && carries(next.href, token)) throw unread(label, host, hops, `it redirected to ${next.hostname} with the account's key in the address.`, token);
    at = next;
  }
}

function specificType(type: string | undefined): string | null {
  const bare = (type ?? '').split(';')[0]?.trim().toLowerCase() ?? '';
  return bare === '' || bare.endsWith('/octet-stream') ? null : bare;
}

function carries(address: string, token: string): boolean {
  if (address.includes(token)) return true;
  try {
    return decodeURIComponent(address).includes(token);
  } catch {
    return false;
  }
}

function inTime<T>(work: Promise<T>, ms: number): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('The name was not looked up in time.')), ms);
    work.then(
      (value) => {
        clearTimeout(timer);
        resolve(value);
      },
      (error: unknown) => {
        clearTimeout(timer);
        reject(error instanceof Error ? error : new Error(String(error)));
      },
    );
  });
}

type Staged = { at: number; state: 'pending' } | { at: number; state: 'ready'; id: string } | { at: number; state: 'failed'; reason: string; code: string | undefined };
const STAGED_KEEP_MS = 6 * 3_600_000;
const STAGING_RETRY_SECONDS = 2;

function bearer(request: SendRequest): string | null {
  const header = Object.entries(request.headers ?? {}).find(([name]) => name.toLowerCase() === 'authorization')?.[1];
  const m = header === undefined ? null : /^Bearer\s+(\S+)$/i.exec(header);
  return m?.[1] ?? null;
}

export function metaMessaging(options: MetaMessagingOptions): MetaMessaging {
  const { app, network, system, onError } = options;
  const graph = graphOf(network, app);
  const fields = options.leadgen ? META_PAGE_LEAD_FIELDS : META_PAGE_FIELDS;
  const older = options.leadgen ? [...PAGE_FIELDS_BEFORE, 'leadgen'] : PAGE_FIELDS_BEFORE;
  const sends = sendStore(system);
  const numbers = numberStore(system);
  const secret = () => randomBytes(32).toString('hex');
  const pinOf = (phoneNumberId: string): string => String(createHmac('sha256', options.pinKey).update(phoneNumberId).digest().readUInt32BE(0) % 1_000_000).padStart(6, '0');

  async function connectWhatsApp(credentials: Readonly<Record<string, string>>): Promise<MetaConnectResult> {
    const label = LABEL.whatsapp;
    const code = credentials['code'];
    if (code === undefined || code === '') return { ok: false, reason: 'WhatsApp connects through its sign-in (Embedded Signup); its code is missing.' };
    const named = { waba: credentials['wabaId'], number: credentials['phoneNumberId'] };
    if ((named.waba !== undefined && !META_ID.test(named.waba)) || (named.number !== undefined && !META_ID.test(named.number))) return { ok: false, reason: 'The WhatsApp account or number the sign-in named is not an id WhatsApp gives.' };
    try {
      const { token } = await exchangeCode(graph, app, code, label, credentials['redirectUri']);
      const wabas =
        named.waba !== undefined
          ? [named.waba]
          : [...new Set((await grantedScopes(graph, app, token, label)).filter((g) => g.scope === 'whatsapp_business_management' || g.scope === 'whatsapp_business_messaging').flatMap((g) => g.targets))].filter((id) => META_ID.test(id));
      if (wabas.length === 0) return { ok: false, reason: 'The sign-in shared no WhatsApp Business account. Sign in again and choose the account and number to connect.' };
      const found: { waba: string; id: string; display: string; name: string | null; businessApp: boolean; cloud: boolean }[] = [];
      for (const waba of wabas) {
        const got = await graph.object(
          { method: 'GET', path: `/${waba}/phone_numbers`, token, query: { fields: 'id,display_phone_number,verified_name,platform_type,is_on_biz_app', limit: '100' }, timeoutMs: 30_000 },
          label,
          "reading the account's numbers",
        );
        for (const n of Array.isArray(got['data']) ? got['data'].map(obj) : []) {
          const id = str(n['id']);
          const display = str(n['display_phone_number']);
          if (id === undefined || display === undefined || !META_ID.test(id) || (named.number !== undefined && id !== named.number)) continue;
          found.push({ waba, id, display: digits(display), name: str(n['verified_name']) ?? null, businessApp: n['is_on_biz_app'] === true, cloud: str(n['platform_type']) === 'CLOUD_API' });
        }
      }
      if (found.length === 0) return { ok: false, reason: 'The sign-in shared no WhatsApp number we can connect. Sign in again and add a number.' };
      for (const waba of new Set(found.map((n) => n.waba))) await graph.object({ method: 'POST', path: `/${waba}/subscribed_apps`, token, timeoutMs: 30_000 }, label, "subscribing to the account's messages");
      for (const n of found) {
        if (n.businessApp || n.cloud) continue;
        const answer = await graph.request({ method: 'POST', path: `/${n.id}/register`, token, json: { messaging_product: 'whatsapp', pin: pinOf(n.id) }, timeoutMs: 30_000 });
        const failed = graphError(answer);
        if (failed === null) continue;
        if (failed.code === 133005) return { ok: false, reason: `+${n.display} has a two-step verification PIN set elsewhere: turn it off in WhatsApp Manager, then connect it again.` };
        return { ok: false, reason: `WhatsApp did not register +${n.display} for sending: ${said(failed)}` };
      }
      await numbers.keep(found.map((n) => ({ phoneNumberId: n.id, wabaId: n.waba, displayNumber: n.display })));
      for (const n of found.filter((f) => f.businessApp)) {
        for (const sync of ['smb_app_state_sync', 'history']) {
          const asked = await graph.request({ method: 'POST', path: `/${n.id}/smb_app_data`, token, json: { messaging_product: 'whatsapp', sync_type: sync }, timeoutMs: 30_000 }).catch((error: unknown) => {
            onError(error);
            return null;
          });
          const failed = asked === null ? null : graphError(asked);
          if (failed !== null) onError(new Error(`WhatsApp did not start the ${sync} import for +${n.display}: ${said(failed)}`));
        }
      }
      const verified = new Map<string, MetaStanding['businessVerification']>();
      for (const waba of new Set(found.map((n) => n.waba))) verified.set(waba, await businessVerification(token, waba));
      const standings = new Map<string, { quality: MetaQuality | null; standing: MetaStanding }>();
      for (const n of found) standings.set(n.id, await numberStanding(token, n.id, verified.get(n.waba) ?? null));
      const accounts: MetaAccount[] = found.map((n) => ({
        channel: 'whatsapp',
        name: n.name ?? `+${n.display}`,
        address: `+${n.display}`,
        externalId: n.id,
        displayName: n.name,
        abilities: ['messages', 'templates', 'calls'],
        webhookSecret: secret(),
        key: token,
        ...(standings.get(n.id)?.quality ? { quality: standings.get(n.id)?.quality as MetaQuality } : {}),
        ...(standings.get(n.id) ? { standing: (standings.get(n.id) as { standing: MetaStanding }).standing } : {}),
        ...(n.businessApp ? { businessApp: true } : {}),
      }));
      return { ok: true, accounts, offered: [] };
    } catch (error) {
      return { ok: false, reason: reasonOf(error, label) };
    }
  }

  async function businessVerification(token: string, waba: string): Promise<MetaStanding['businessVerification']> {
    const answer = await graph.request({ method: 'GET', path: `/${waba}`, token, query: { fields: 'business_verification_status' }, timeoutMs: 15_000 }).catch(() => null);
    if (answer === null || graphError(answer) !== null) return null;
    return VERIFICATION[(str(obj(answer.json())['business_verification_status']) ?? '').toLowerCase()] ?? null;
  }

  async function numberStanding(token: string, id: string, businessVerification: MetaStanding['businessVerification']): Promise<{ quality: MetaQuality | null; standing: MetaStanding }> {
    const read = async (fields: string): Promise<Record<string, unknown>> => {
      const answer = await graph.request({ method: 'GET', path: `/${id}`, token, query: { fields }, timeoutMs: 15_000 }).catch(() => null);
      return answer === null || graphError(answer) !== null ? {} : obj(answer.json());
    };
    const got = await read('quality_rating,name_status');
    const limit = await read('whatsapp_business_manager_messaging_limit');
    const rating = QUALITY[(str(got['quality_rating']) ?? '').toUpperCase()] ?? null;
    return {
      quality: rating === null ? null : { rating, messagingLimit: tierLimit(limit['whatsapp_business_manager_messaging_limit']) },
      standing: { nameStatus: NAME_STATUS[(str(got['name_status']) ?? '').toUpperCase()] ?? null, nameRejection: null, businessVerification },
    };
  }

  async function subscribePage(target: string, token: string, label: string, name: string): Promise<{ fields: readonly string[]; refused: string | null }> {
    const path = `/${target}/subscribed_apps`;
    const subscribed = await graph.request({ method: 'POST', path, token, form: { subscribed_fields: fields.join(',') }, timeoutMs: 30_000 });
    const refused = graphError(subscribed);
    if (refused === null) return { fields, refused: null };
    if (!fieldsRefused(refused)) throw graphTrouble(refused, label, `subscribing ${name} to its messages`);
    await graph.object({ method: 'POST', path, token, form: { subscribed_fields: older.join(',') }, timeoutMs: 30_000 }, label, `subscribing ${name} to its messages`);
    return { fields: older, refused: said(refused) };
  }

  async function connectPages(channel: 'facebook' | 'instagram', credentials: Readonly<Record<string, string>>, includeLinked: boolean): Promise<MetaConnectResult> {
    const label = LABEL[channel];
    const code = credentials['code'];
    if (code === undefined || code === '') return { ok: false, reason: `${label} connects through Facebook's sign-in; its code is missing.` };
    try {
      const short = await exchangeCode(graph, app, code, label, credentials['redirectUri']);
      const user = await longLived(graph, app, short.token, label);
      const pages: { id: string; name: string; token: string; ig: { id: string; username: string | null; name: string | null } | null }[] = [];
      let after: string | undefined;
      for (let page = 0; page < 20; page++) {
        const got = await graph.object(
          { method: 'GET', path: '/me/accounts', token: user, query: { fields: 'id,name,access_token,tasks,instagram_business_account{id,username,name}', limit: '100', ...(after === undefined ? {} : { after }) }, timeoutMs: 30_000 },
          label,
          'reading the Pages shared',
        );
        for (const p of Array.isArray(got['data']) ? got['data'].map(obj) : []) {
          const id = str(p['id']);
          const token = str(p['access_token']);
          const tasks = Array.isArray(p['tasks']) ? p['tasks'].filter((t): t is string => typeof t === 'string') : null;
          if (id === undefined || token === undefined || !META_ID.test(id) || (tasks !== null && !tasks.includes('MESSAGING') && !tasks.includes('MANAGE'))) continue;
          const ig = obj(p['instagram_business_account']);
          const igId = str(ig['id']);
          pages.push({ id, name: str(p['name']) ?? id, token, ig: igId !== undefined && META_ID.test(igId) ? { id: igId, username: str(ig['username']) ?? null, name: str(ig['name']) ?? null } : null });
        }
        after = Array.isArray(got['data']) && got['data'].length > 0 ? str(obj(obj(got['paging'])['cursors'])['after']) : undefined;
        if (after === undefined || str(obj(got['paging'])['next']) === undefined) break;
      }
      if (pages.length === 0) return { ok: false, reason: 'The sign-in shared no Page this person can answer messages for. Sign in again and choose the Pages to connect.' };
      if (channel === 'instagram' && !pages.some((p) => p.ig !== null)) {
        return { ok: false, reason: 'None of the Pages shared has a professional Instagram account linked. Link the Instagram account to its Facebook Page (a personal account must switch to a professional one first), then sign in again.' };
      }
      for (const p of pages) {
        if (channel === 'instagram' && !includeLinked && p.ig === null) continue;
        const { refused } = await subscribePage(p.id, p.token, label, p.name);
        if (refused !== null) onError(new Error(`${label}: ${p.name} took no reactions or edits (${refused}); subscribed to its messages without them.`));
      }
      const facebook: MetaAccount[] = pages.map((p) => ({ channel: 'facebook', name: p.name, address: null, externalId: p.id, displayName: p.name, abilities: ['messages', 'comments'], webhookSecret: secret(), key: p.token }));
      const instagram: MetaAccount[] = pages.flatMap((p) =>
        p.ig === null
          ? []
          : [{ channel: 'instagram' as const, name: p.ig.username ?? p.ig.name ?? p.ig.id, address: p.ig.username === null ? null : `@${p.ig.username}`, externalId: p.ig.id, displayName: p.ig.name ?? p.ig.username, abilities: ['messages', 'comments'], webhookSecret: secret(), key: p.token }],
      );
      const [mine, linked] = channel === 'facebook' ? [facebook, instagram] : [instagram, facebook];
      return { ok: true, accounts: includeLinked ? [...mine, ...linked] : mine, offered: linked.map((a) => ({ channel: a.channel, name: a.name, externalId: a.externalId })) };
    } catch (error) {
      return { ok: false, reason: reasonOf(error, label) };
    }
  }

  function hider(channel: 'facebook' | 'instagram'): NonNullable<MetaConnector['hideComment']> {
    return async (request) => {
      const fail = (code: string, message: string) => Object.assign(new Error(message), { code });
      if (request.key === undefined || request.key === '') throw fail('190', `${LABEL[channel]} has no sign-in for this account here; reconnect it.`);
      const answer = await graph.request({ method: 'POST', path: `/${encodeURIComponent(request.commentId)}`, token: request.key, form: channel === 'facebook' ? { is_hidden: String(request.hidden) } : { hide: String(request.hidden) } });
      const failed = graphError(answer);
      if (failed === null) return { success: true as const };
      if (isRevoked(failed)) throw fail('190', said(failed));
      throw fail(String(failed.code ?? answer.status), said(failed));
    };
  }

  async function media(channel: MetaChannel, request: { account: string; source: MediaSource; key?: string; maxBytes?: number }): Promise<{ fileName: string; contentType: string; contentBase64: string } | null> {
    let url = request.source.url;
    let contentType = request.source.contentType;
    const token = channel === 'whatsapp' ? request.key : undefined;
    if (request.source.id !== undefined) {
      if (token === undefined || !META_ID.test(request.source.id)) return null;
      const got = await graph.object({ method: 'GET', path: `/${request.source.id}`, token, query: { phone_number_id: request.account } }, LABEL[channel], 'reading a file the person sent').catch((error: unknown) => {
        throw unread(LABEL[channel], 'graph.facebook.com', 0, error instanceof Error ? error.message : String(error), token);
      });
      url = str(got['url']);
      contentType = str(got['mime_type']) ?? contentType;
    }
    if (url === undefined) return null;
    const label = LABEL[channel];
    let first: URL;
    try {
      first = new URL(url);
    } catch {
      throw new Error(`${label}'s file has an address that is not a web address.`);
    }
    if (!isMediaHost(first.hostname)) throw unread(label, first.hostname, 0, "it is not one of Meta's media hosts.");
    const maxBytes = request.maxBytes !== undefined && request.maxBytes > 0 ? Math.min(request.maxBytes, MAX_MEDIA_BYTES) : MAX_MEDIA_BYTES;
    const { answer, hops, host } = await mediaGet(network, label, first, token, maxBytes);
    if (answer.status < 200 || answer.status >= 300) throw unread(label, host, hops, `it answered ${answer.status}.`);
    const named = specificType(contentType) ?? specificType(request.source.contentType);
    if (named !== null && named !== 'text/html' && /^\s*text\/html\b/i.test(answer.headers.get('content-type') ?? '')) throw unread(label, host, hops, `it answered a web page, not the ${named} file named.`);
    const type = contentType ?? answer.headers.get('content-type') ?? 'application/octet-stream';
    const ext = /\/([a-z0-9.+-]{1,10})/i.exec(type)?.[1] ?? 'bin';
    return { fileName: request.source.fileName ?? `${request.source.id ?? 'file'}.${ext}`, contentType: type, contentBase64: Buffer.from(answer.bytes).toString('base64') };
  }

  async function profile(channel: 'facebook' | 'instagram', request: { account: string; person: string; key?: string }): Promise<MetaProfile | null> {
    const token = request.key;
    if (token === undefined || token === '' || !META_ID.test(request.person)) return null;
    const ask = async (fields: string) => {
      const answer = await graph.request({ method: 'GET', path: `/${request.person}`, token, query: { fields }, timeoutMs: 10_000 });
      const failed = graphError(answer);
      if (failed !== null && (answer.status >= 500 || isRateLimit(failed) || failed.code === 1 || failed.code === 2)) throw new Error(`${LABEL[channel]} did not answer for a person's profile: ${said(failed)}`);
      return answer;
    };
    const basic = channel === 'facebook' ? 'first_name,last_name,profile_pic' : 'name,username,profile_pic';
    let answer = await ask(channel === 'facebook' ? basic : `${basic},${INSTAGRAM_MORE}`);
    const refused = graphError(answer);
    if (channel === 'instagram' && refused !== null && !isRevoked(refused)) answer = await ask(basic);
    if (graphError(answer) !== null) return null;
    const got = obj(answer.json());
    const text = (value: unknown): string | null => {
      const t = str(value)?.trim();
      return t === undefined || t === '' ? null : t;
    };
    const picture = text(got['profile_pic']);
    const pictureUrl = picture !== null && /^https:\/\//.test(picture) ? picture : null;
    if (channel === 'facebook') return { firstName: text(got['first_name']), lastName: text(got['last_name']), pictureUrl };
    const username = text(got['username']);
    const followers = got['follower_count'];
    const flag = (value: unknown) => (typeof value === 'boolean' ? value : undefined);
    const more = {
      ...(username === null ? {} : { username }),
      ...(typeof followers === 'number' && Number.isInteger(followers) && followers >= 0 ? { followerCount: followers } : {}),
      ...(flag(got['is_verified_user']) === undefined ? {} : { verified: got['is_verified_user'] as boolean }),
      ...(flag(got['is_user_follow_business']) === undefined ? {} : { followsBusiness: got['is_user_follow_business'] as boolean }),
      ...(flag(got['is_business_follow_user']) === undefined ? {} : { businessFollows: got['is_business_follow_user'] as boolean }),
    };
    return { firstName: text(got['name']), lastName: null, pictureUrl, ...more };
  }

  async function submitTemplate(request: { account: string; key?: string; template: MetaTemplate }): Promise<TemplateAnswer> {
    const t = request.template;
    if (request.key === undefined || request.key === '') return { ok: false, reason: 'WhatsApp has no sign-in for this number here; reconnect it.' };
    if (t.category === 'authentication') return { ok: false, reason: 'Authentication templates take WhatsApp\'s one-time code buttons; make them in WhatsApp Manager for now.' };
    if (t.cards.length > 0) return { ok: false, reason: 'Carousel templates cannot be sent for review from here yet; make them in WhatsApp Manager.' };
    if (t.header !== null && t.header.kind !== 'text') return { ok: false, reason: 'Templates with a picture, video or document header cannot be sent for review from here yet; make them in WhatsApp Manager.' };
    if (t.header !== null && /\{\{/.test(t.header.text ?? '')) return { ok: false, reason: 'A header with a variable cannot be sent for review from here yet.' };
    const number = await numbers.byId(request.account);
    if (number === null) return { ok: false, reason: 'This number is not known as a WhatsApp number here; reconnect it.' };
    const used = [...new Set([...t.body.matchAll(/\{\{\s*([A-Za-z0-9_]+)\s*\}\}/g)].map((m) => m[1] ?? ''))];
    const positional = used.every((name) => /^\d+$/.test(name));
    const sample = (name: string) => t.variables.find((v) => v.name === name)?.sample ?? name;
    let body = t.body;
    let example: Record<string, unknown> | null = null;
    if (used.length > 0 && positional) {
      const order = [...used].sort((a, b) => Number(a) - Number(b));
      body = t.body.replace(/\{\{\s*(\d+)\s*\}\}/g, (_all, name: string) => `{{${order.indexOf(name) + 1}}}`);
      example = { body_text: [order.map(sample)] };
    } else if (used.length > 0) {
      example = { body_text_named_params: used.map((name) => ({ param_name: name, example: sample(name) })) };
      body = t.body.replace(/\{\{\s*([A-Za-z0-9_]+)\s*\}\}/g, (_all, name: string) => `{{${name}}}`);
    }
    const components: Record<string, unknown>[] = [];
    if (t.header !== null) components.push({ type: 'HEADER', format: 'TEXT', text: t.header.text ?? '' });
    components.push({ type: 'BODY', text: body, ...(example === null ? {} : { example }) });
    if (t.buttons.length > 0) {
      components.push({
        type: 'BUTTONS',
        buttons: t.buttons.map((b) => (b.kind === 'url' ? { type: 'URL', text: b.text, url: b.value ?? '' } : b.kind === 'phone' ? { type: 'PHONE_NUMBER', text: b.text, phone_number: b.value ?? '' } : { type: 'QUICK_REPLY', text: b.text })),
      });
    }
    const answer = await graph.request({
      method: 'POST',
      path: `/${number.wabaId}/message_templates`,
      token: request.key,
      json: { name: t.name, language: t.language, category: t.category.toUpperCase(), ...(used.length > 0 && !positional ? { parameter_format: 'NAMED' } : {}), components },
      timeoutMs: 30_000,
    });
    const failed = graphError(answer);
    if (failed !== null) {
      if (/already exists/i.test(said(failed)) || /already exists/i.test(failed.message)) return { ok: true, status: 'pending', reason: null };
      return { ok: false, reason: `WhatsApp refused the template: ${said(failed)}` };
    }
    const status = (str(obj(answer.json())['status']) ?? 'PENDING').toUpperCase();
    return status === 'APPROVED' ? { ok: true, status: 'approved', reason: null } : status === 'REJECTED' ? { ok: true, status: 'rejected', reason: 'WhatsApp rejected the template at once.' } : { ok: true, status: 'pending', reason: null };
  }

  const staged = new Map<string, Staged>();
  const stageKey = (channel: MetaChannel, account: string, content: string) => `${channel}:${account}:${createHash('sha256').update(content).digest('hex')}`;

  function stage(channel: MetaChannel, account: string, token: string, file: { fileName: string; contentType: string; contentBase64: string }, key: string, now: number): void {
    staged.set(key, { at: now, state: 'pending' });
    const bytes = Buffer.from(file.contentBase64, 'base64');
    const call: GraphCall =
      channel === 'whatsapp'
        ? (() => {
            const body = multipart({ messaging_product: 'whatsapp', type: file.contentType }, { field: 'file', name: file.fileName, contentType: file.contentType, bytes });
            return { method: 'POST', path: `/${account}/media`, token, bytes: body.body, contentType: body.contentType, timeoutMs: 120_000 };
          })()
        : (() => {
            const body = multipart({ message: JSON.stringify({ attachment: { type: attachmentKind(file.contentType), payload: { is_reusable: true } } }) }, { field: 'filedata', name: file.fileName, contentType: file.contentType, bytes });
            return { method: 'POST', path: '/me/message_attachments', token, ...(channel === 'instagram' ? { query: { platform: 'instagram' } } : {}), bytes: body.body, contentType: body.contentType, timeoutMs: 120_000 };
          })();
    void graph
      .request(call)
      .then((answer) => {
        const failed = graphError(answer);
        const id = str(obj(answer.json())[channel === 'whatsapp' ? 'id' : 'attachment_id']);
        if (failed === null && id !== undefined) staged.set(key, { at: now, state: 'ready', id });
        else staged.set(key, { at: now, state: 'failed', reason: failed === null ? `${LABEL[channel]} gave no id for ${file.fileName}.` : `${LABEL[channel]} did not take ${file.fileName}: ${said(failed)}`, code: failed === null ? undefined : isRevoked(failed) ? 'revoked' : failed.code === undefined ? undefined : String(failed.code) });
      })
      .catch((error: unknown) => {
        staged.delete(key);
        onError(error);
      });
  }

  function stagedIds(channel: MetaChannel, account: string, token: string, files: readonly { fileName: string; contentType: string; contentBase64: string }[]): string[] | null | { reason: string; code: string | undefined } {
    const now = performance.now();
    for (const [key, entry] of staged) if (now - entry.at > STAGED_KEEP_MS) staged.delete(key);
    const ids: string[] = [];
    let waiting = false;
    for (const file of files) {
      const key = stageKey(channel, account, file.contentBase64);
      const entry = staged.get(key);
      if (entry === undefined) {
        stage(channel, account, token, file, key, now);
        waiting = true;
      } else if (entry.state === 'pending') waiting = true;
      else if (entry.state === 'failed') {
        staged.delete(key);
        return { reason: entry.reason, code: entry.code };
      } else ids.push(entry.id);
    }
    return waiting ? null : ids;
  }

  function partsOf(channel: MetaChannel, request: SendRequest, ids: readonly string[]): GraphCall[] {
    const files = request.media ?? [];
    const text = request.body.trim() === '' ? null : request.body;
    if (channel === 'whatsapp') {
      const base = { messaging_product: 'whatsapp', recipient_type: 'individual', to: digits(request.to), biz_opaque_callback_data: request.ref };
      const path = `/${request.account ?? ''}/messages`;
      if (request.template !== undefined) {
        const variables = Object.entries(request.template.variables);
        const positional = variables.every(([name]) => /^\d+$/.test(name));
        const parameters = positional
          ? variables.sort(([a], [b]) => Number(a) - Number(b)).map(([, value]) => ({ type: 'text', text: value }))
          : variables.map(([name, value]) => ({ type: 'text', parameter_name: name, text: value }));
        const template = { name: request.template.name, language: { code: request.template.language ?? 'en' }, ...(parameters.length > 0 ? { components: [{ type: 'body', parameters }] } : {}) };
        return [{ method: 'POST', path, json: { ...base, type: 'template', template } }];
      }
      const parts: GraphCall[] = [];
      let captioned = false;
      files.forEach((file, i) => {
        const kind = whatsAppKind(file.contentType);
        const caption = !captioned && text !== null && kind !== 'audio' ? { caption: text } : {};
        if ('caption' in caption) captioned = true;
        parts.push({ method: 'POST', path, json: { ...base, type: kind, [kind]: { id: ids[i], ...caption, ...(kind === 'document' ? { filename: file.fileName } : {}) } } });
      });
      if (text !== null && !captioned) parts.unshift({ method: 'POST', path, json: { ...base, type: 'text', text: { body: text, preview_url: /https?:\/\//i.test(text) } } });
      return parts;
    }
    if (request.reply === 'public') {
      return [{ method: 'POST', path: channel === 'facebook' ? `/${encodeURIComponent(request.to)}/comments` : `/${encodeURIComponent(request.to)}/replies`, form: { message: request.body } }];
    }
    const comment = request.reply === 'private' ? request.answers?.providerId : undefined;
    const recipient = comment !== undefined ? { comment_id: comment } : { id: request.to };
    const kind = request.tag !== undefined && comment === undefined ? { messaging_type: 'MESSAGE_TAG', tag: request.tag } : { messaging_type: 'RESPONSE' };
    const metadata = channel === 'facebook' ? { metadata: request.ref } : {};
    const parts: GraphCall[] = [];
    if (text !== null) parts.push({ method: 'POST', path: '/me/messages', json: { recipient, ...kind, message: { text, ...metadata } } });
    files.forEach((file, i) => {
      if (comment !== undefined && parts.length > 0) return;
      parts.push({ method: 'POST', path: '/me/messages', json: { recipient, ...kind, message: { attachment: { type: attachmentKind(file.contentType), payload: { attachment_id: ids[i] } }, ...metadata } } });
    });
    return parts;
  }

  const idOf = (channel: MetaChannel, request: SendRequest, body: Record<string, unknown>): string | undefined => {
    if (channel === 'whatsapp') return str(obj(Array.isArray(body['messages']) ? body['messages'][0] : null)['id']);
    if (request.reply === 'public') return str(body['id']);
    return str(body['message_id']);
  };

  const provider: SendProvider = {
    timeoutMs: META_SEND_TIMEOUT_MS,
    retryWithoutReceipt: false,
    async send(request, sendOptions) {
      const channel = request.channel as MetaChannel;
      if (!META_CHANNELS.includes(channel)) return { status: 'refused', reason: `${request.channel} is not one of Meta's Channels.` };
      const label = LABEL[channel];
      const token = bearer(request);
      const account = request.account;
      if (token === null || account === undefined || !META_ID.test(account)) return { status: 'refused', reason: `${label} has no sign-in for this account here; reconnect it.` };
      const files = request.media ?? [];
      if (request.body.length > MAX_TEXT[channel]) return { status: 'refused', reason: `${label} takes up to ${MAX_TEXT[channel].toLocaleString('en-US')} characters in a message; this one has ${request.body.length.toLocaleString('en-US')}.` };
      if (channel === 'instagram' && files.some((f) => attachmentKind(f.contentType) === 'file' && f.contentType.split(';')[0]?.trim().toLowerCase() !== 'application/pdf')) {
        return { status: 'refused', reason: 'Instagram takes pictures, videos, audio and PDFs in messages, not other files.' };
      }
      if (request.reply === 'public' && files.length > 0) return { status: 'refused', reason: `A public reply to a comment on ${label} carries text only.` };
      if (request.template === undefined && request.body.trim() === '' && files.length === 0) return { status: 'refused', reason: 'The message is empty.' };
      let ids: string[] = [];
      if (files.length > 0 && request.template === undefined) {
        const got = stagedIds(channel, account, token, files);
        if (got === null) return { status: 'unavailable', retryAfterSeconds: STAGING_RETRY_SECONDS };
        if (!Array.isArray(got)) return { status: 'refused', reason: got.reason, ...(got.code === undefined ? {} : { code: got.code }) };
        ids = got;
      }
      const parts = partsOf(channel, request, ids);
      const partial = (confirmed: number): SendResult => ({
        status: 'refused',
        reason: `${label} confirmed only ${confirmed} of ${parts.length} parts. Check which parts arrived before sending again`,
      });
      try {
        await sends.asked(request.ref, channel, account, parts.length > 1);
      } catch (error) {
        onError(error);
        return { status: 'not_written' };
      }
      let first: string | undefined;
      let recipient: string | undefined;
      for (const [i, part] of parts.entries()) {
        let refused = false;
        const guarded = graphOf(
          {
            lookup: (host) => network.lookup(host),
            send: (address, outgoing) => {
              if (!sendOptions.mayWrite()) {
                refused = true;
                return Promise.reject(new Error('the send may no longer be written'));
              }
              return network.send(address, outgoing);
            },
          },
          app,
        );
        let answer: Answer;
        try {
          answer = await guarded.request({ ...part, token, timeoutMs: sendOptions.timeoutMs });
        } catch (error) {
          if (i > 0) {
            onError(new Error(`${label}: part ${i + 1} of message ${request.ref} did not go: ${error instanceof Error ? error.message : String(error)}`));
            return partial(i);
          }
          if (refused || (error instanceof Unreached && error.before)) return { status: 'not_written' };
          return { status: 'uncertain' };
        }
        const failed = graphError(answer);
        if (failed !== null) {
          if (i === 0) return sendFailure(channel, failed);
          onError(new Error(`${label}: part ${i + 1} of message ${request.ref} was refused: ${said(failed)}`));
          return partial(i);
        }
        if (i === 0) {
          first = idOf(channel, request, obj(answer.json()));
          if (request.reply === 'private') recipient = str(obj(answer.json())['recipient_id']);
          if (channel === 'whatsapp') {
            const contacts = obj(answer.json())['contacts'];
            const waId = str(obj(Array.isArray(contacts) ? contacts[0] : null)['wa_id']);
            if (waId !== undefined && /^[1-9]\d{6,14}$/.test(waId) && waId !== digits(request.to)) recipient = `+${waId}`;
          }
          if (first !== undefined) await sends.named(request.ref, account, first).catch(onError);
        }
        const partId = request.reply === 'public' ? undefined : idOf(channel, request, obj(answer.json()));
        if (partId !== undefined) await sends.part(account, partId, request.ref).catch(onError);
      }
      if (parts.length > 1) await sends.complete(request.ref, account).catch(onError);
      return { status: 'sent', ...(first === undefined ? {} : { providerId: first }), ...(recipient === undefined ? {} : { recipient }) };
    },
    lookup: (ref, options) => sends.lookup(ref, options?.attemptAt),
  };

  const connectors: Record<MetaChannel, MetaConnector> = {
    whatsapp: { connect: (credentials) => connectWhatsApp(credentials), media: (request) => media('whatsapp', request), submitTemplate: (request) => submitTemplate(request) },
    facebook: { connect: (credentials, { includeLinked }) => connectPages('facebook', credentials, includeLinked), hideComment: hider('facebook'), media: (request) => media('facebook', request), profile: (request) => profile('facebook', request), post: (request) => readPost(graph, 'facebook', request) },
    instagram: { connect: (credentials, { includeLinked }) => connectPages('instagram', credentials, includeLinked), hideComment: hider('instagram'), media: (request) => media('instagram', request), profile: (request) => profile('instagram', request), post: (request) => readPost(graph, 'instagram', request) },
  };

  return {
    app,
    connectors,
    provider,
    sends,
    numbers,
    graph,
    subscribePage: ({ channel, account, key }) => {
      if (channel === 'facebook' && !META_ID.test(account)) return Promise.reject(new Error(`${LABEL[channel]}: ${account} is not an id Meta gives a Page.`));
      return subscribePage(channel === 'facebook' ? account : 'me', key, LABEL[channel], channel === 'facebook' ? `Page ${account}` : `the Page of Instagram account ${account}`);
    },
  };
}
