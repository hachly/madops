// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { callerFor, obj, str, Trouble } from '@mados/networks';
import type { Network } from '@mados/code-runtime';
import { api, copyAnswer, bearer, claimsOf, json, list, tokensOf, troubleOf } from './http.ts';
import type { Access, Driver, Granted, OurEvent, OutsideEvent, Read, Watch } from './types.ts';

export interface MicrosoftApp {
  clientId: string;
  clientSecret: string;
  tenant?: string | undefined;
}

export const MICROSOFT_HOSTS = ['login.microsoftonline.com', 'graph.microsoft.com'] as const;
const GRAPH = 'https://graph.microsoft.com/v1.0';
export const OUTLOOK_SCOPES = ['offline_access', 'openid', 'User.Read', 'Calendars.ReadWrite'] as const;
const CONSUMER_TENANT = '9188040d-6c67-4c5b-b112-36a304b66dad';
const SUBSCRIPTION_MS = 4_200 * 60_000;
const MAX_PAGES = 40;
const PREFER = 'IdType="ImmutableId", outlook.timezone="UTC"';
const PROPERTY_SET = '{8d6f0c41-5b2e-4c8a-9a51-2f7d3c6e1b94}';
export const REF_PROPERTY = `String ${PROPERTY_SET} Name bookingRef`;
const AT_PROPERTY = `String ${PROPERTY_SET} Name bookingAt`;
const LINK_PROPERTY = `String ${PROPERTY_SET} Name bookingLink`;

export interface MicrosoftOptions {
  app: MicrosoftApp;
  network: Network;
  now: () => number;
  notifyUrl: string;
  lifecycleUrl: string;
  clientState(ref: string): string;
}

const utc = (iso: string) => ({ dateTime: new Date(Date.parse(iso)).toISOString().replace(/Z$/, ''), timeZone: 'UTC' });

function instantOf(value: unknown): string | null {
  const at = str(obj(value)['dateTime']);
  if (at === undefined) return null;
  const ms = Date.parse(/[zZ]|[+-]\d\d:\d\d$/.test(at) ? at : `${at}Z`);
  return Number.isFinite(ms) ? new Date(ms).toISOString() : null;
}

const property = (event: Record<string, unknown>, id: string) =>
  str(
    list(event['singleValueExtendedProperties'])
      .map(obj)
      .find((p) => str(p['id'])?.toLowerCase() === id.toLowerCase())?.['value'],
  );

function signIn(options: MicrosoftOptions, scopes: readonly string[], kind: 'calendar' | 'video') {
  const { app, now } = options;
  const caller = callerFor(options.network, MICROSOFT_HOSTS);
  const base = `https://login.microsoftonline.com/${encodeURIComponent(app.tenant ?? 'common')}/oauth2/v2.0`;
  const form = (extra: Record<string, string>) => ({ client_id: app.clientId, client_secret: app.clientSecret, scope: scopes.join(' '), ...extra });
  const approvalUrl = (state: string, redirectUri: string, challenge: string) =>
    `${base}/authorize?${new URLSearchParams({
      client_id: app.clientId,
      response_type: 'code',
      redirect_uri: redirectUri,
      response_mode: 'query',
      scope: scopes.join(' '),
      state,
      code_challenge: challenge,
      code_challenge_method: 'S256',
      prompt: 'select_account',
    }).toString()}`;
  async function grant(code: string, redirectUri: string, verifier: string): Promise<Granted> {
    const body = await json(caller, { method: 'POST', url: `${base}/token`, form: form({ code, redirect_uri: redirectUri, grant_type: 'authorization_code', code_verifier: verifier }) }, 'Microsoft sign-in');
    const tokens = tokensOf(body, now(), 'Microsoft sign-in');
    if (tokens.refresh === undefined) throw new Trouble('refused', 'Microsoft sign-in: no refresh token');
    const claims = claimsOf(tokens.idToken);
    if (kind === 'video' && claims['tid'] === CONSUMER_TENANT) throw new Trouble('refused', 'Microsoft sign-in: Teams meetings need a work or school account');
    const me = await json(caller, { method: 'GET', url: `${GRAPH}/me?$select=id`, headers: { authorization: bearer(tokens.access) } }, 'Microsoft account');
    const id = str(me['id']) ?? str(claims['oid']);
    if (id === undefined) throw new Trouble('refused', 'Microsoft sign-in: no account id');
    return { sealed: tokens.refresh, providerUserId: id, access: { header: bearer(tokens.access), until: tokens.until } };
  }
  async function access(sealed: string): Promise<Access> {
    const body = await json(caller, { method: 'POST', url: `${base}/token`, form: form({ refresh_token: sealed, grant_type: 'refresh_token' }) }, 'Microsoft token refresh');
    const tokens = tokensOf(body, now(), 'Microsoft token refresh');
    return { header: bearer(tokens.access), until: tokens.until, ...(tokens.refresh !== undefined && tokens.refresh !== sealed ? { rotated: tokens.refresh } : {}) };
  }
  return { caller, approvalUrl, grant, access };
}

export function outlookCalendar(options: MicrosoftOptions): Driver {
  const { caller, approvalUrl, grant, access } = signIn(options, OUTLOOK_SCOPES, 'calendar');
  const headers = (auth: string) => ({ authorization: auth, prefer: PREFER });
  const expand = `$expand=${encodeURIComponent(`singleValueExtendedProperties($filter=id eq '${REF_PROPERTY}' or id eq '${AT_PROPERTY}')`)}`;
  const body = (event: OurEvent) => ({
    subject: event.title,
    start: utc(event.start),
    end: utc(event.end),
    showAs: 'busy',
    singleValueExtendedProperties: [
      { id: REF_PROPERTY, value: event.ourId },
      { id: AT_PROPERTY, value: `${event.start}/${event.end}` },
    ],
  });
  async function ours(auth: string, calendarId: string, ourId: string): Promise<string | null> {
    const filter = `singleValueExtendedProperties/Any(ep: ep/id eq '${REF_PROPERTY}' and ep/value eq '${ourId.replace(/'/g, "''")}')`;
    const answer = await caller({ method: 'GET', url: `${GRAPH}/me/calendars/${encodeURIComponent(calendarId)}/events?$filter=${encodeURIComponent(filter)}&$select=id&$top=1`, headers: headers(auth) });
    if (answer.status === 404) return null;
    if (answer.status < 200 || answer.status >= 300) throw troubleOf(answer, 'Microsoft event lookup', 'calendar');
    return str(obj(list(obj(answer.json())['value'])[0])['id']) ?? null;
  }
  async function placesOf(auth: string, eventId: string): Promise<{ places: Record<string, unknown>[]; mark: string }> {
    const link = `$expand=${encodeURIComponent(`singleValueExtendedProperties($filter=id eq '${LINK_PROPERTY}')`)}`;
    const answer = await caller({ method: 'GET', url: `${GRAPH}/me/events/${encodeURIComponent(eventId)}?$select=location,locations&${link}`, headers: headers(auth) });
    if (answer.status < 200 || answer.status >= 300) {
      const trouble = troubleOf(answer, 'Microsoft event read');
      if (trouble.kind === 'revoked' || trouble.kind === 'throttled' || trouble.kind === 'unavailable') throw trouble;
      throw new Trouble('unavailable', `${trouble.message}; the event is left as it is until it can be read`, { code: trouble.code });
    }
    const event = obj(answer.json());
    const listed = list(event['locations']).map(obj);
    const one = obj(event['location']);
    const places = listed.length > 0 ? listed : str(one['displayName']) || str(one['locationUri']) ? [one] : [];
    return { places, mark: property(event, LINK_PROPERTY) ?? '' };
  }
  function placeChange(now: { places: Record<string, unknown>[]; mark: string }, link: string): { place?: { locations: Record<string, unknown>[] } | { location: { displayName: string } }; mark?: { id: string; value: string } } {
    if (link === now.mark) return {};
    const ourEntry = (p: Record<string, unknown>) => now.mark !== '' && (str(p['locationUri']) === now.mark || str(p['displayName']) === now.mark);
    const kept = now.places.filter((p) => !ourEntry(p));
    const next = link === '' ? kept : [...kept, { displayName: link, locationUri: link }];
    const changed = link !== '' || kept.length !== now.places.length;
    const place = !changed ? undefined : next.length === 0 ? { location: { displayName: '' } } : { locations: next };
    return { ...(place === undefined ? {} : { place }), mark: { id: LINK_PROPERTY, value: link } };
  }

  return {
    name: 'outlook',
    kind: 'calendar',
    approvalUrl,
    grant,
    access,
    async calendars(auth) {
      const found = await json(caller, { method: 'GET', url: `${GRAPH}/me/calendars?$select=id,name,isDefaultCalendar,canEdit&$top=100`, headers: headers(auth) }, 'Microsoft calendar list');
      const items = list(found['value']).map(obj).filter((c) => str(c['id']) !== undefined);
      items.sort((a, b) => Number(b['isDefaultCalendar'] === true) - Number(a['isDefaultCalendar'] === true));
      return items.map((c) => ({ id: str(c['id']) ?? '', name: str(c['name']) ?? 'Calendar' }));
    },
    async read(auth, calendarIds, from, to): Promise<Read> {
      const busy: OutsideEvent[] = [];
      const copies: OutsideEvent[] = [];
      for (const calendarId of calendarIds) {
        const select = '$select=id,subject,start,end,showAs,isCancelled,responseStatus';
        let url: string | undefined = `${GRAPH}/me/calendars/${encodeURIComponent(calendarId)}/calendarView?startDateTime=${encodeURIComponent(from)}&endDateTime=${encodeURIComponent(to)}&${select}&${expand}&$top=500`;
        for (let n = 0; n < MAX_PAGES && url !== undefined; n++) {
          const answer = await caller({ method: 'GET', url, headers: headers(auth), maxBytes: 16 * 1024 * 1024, timeoutMs: 30_000 });
          if (answer.status === 404) break;
          if (answer.status < 200 || answer.status >= 300) throw troubleOf(answer, 'Microsoft calendar view');
          const found = obj(answer.json());
          for (const e of list(found['value']).map(obj)) {
            const id = str(e['id']);
            const start = instantOf(e['start']);
            const end = instantOf(e['end']);
            if (id === undefined || start === null || end === null || e['isCancelled'] === true) continue;
            if (property(e, REF_PROPERTY) !== undefined) {
              const [wroteStart, wroteEnd] = (property(e, AT_PROPERTY) ?? '').split('/');
              if (Date.parse(wroteStart ?? '') !== Date.parse(start) || Date.parse(wroteEnd ?? '') !== Date.parse(end)) copies.push({ id, calendarId, start, end, copy: 'moved' });
              continue;
            }
            if (e['showAs'] === 'free' || obj(e['responseStatus'])['response'] === 'declined') continue;
            busy.push({ id, calendarId, start, end, title: str(e['subject']) ?? null });
          }
          const next = str(found['@odata.nextLink']);
          url = next?.startsWith(`${GRAPH}/`) ? next : undefined;
        }
      }
      return { busy, copies };
    },
    async push(auth, calendarId, event, again) {
      const found = again ? await ours(auth, calendarId, event.ourId) : null;
      if (found !== null) {
        const { mark, place } = placeChange(await placesOf(auth, found), event.videoUrl ?? '');
        const write = body(event);
        const update = { ...write, ...place, singleValueExtendedProperties: [...write.singleValueExtendedProperties, ...(mark === undefined ? [] : [mark])] };
        copyAnswer(await caller({ method: 'PATCH', url: `${GRAPH}/me/events/${encodeURIComponent(found)}`, headers: headers(auth), json: update }), 'Microsoft event update', 'event');
        return { eventId: found };
      }
      const link = event.videoUrl ? { location: { displayName: event.videoUrl, locationUri: event.videoUrl } } : {};
      const write = body(event);
      const create = { ...write, ...link, singleValueExtendedProperties: [...write.singleValueExtendedProperties, ...(event.videoUrl ? [{ id: LINK_PROPERTY, value: event.videoUrl }] : [])], transactionId: event.ourId };
      const answer = await caller({ method: 'POST', url: `${GRAPH}/me/calendars/${encodeURIComponent(calendarId)}/events`, headers: headers(auth), json: create });
      const made = copyAnswer(answer, 'Microsoft event create', 'calendar');
      const id = str(obj(made.json())['id']);
      if (id === undefined) throw new Trouble('refused', 'Microsoft answered no event id');
      return { eventId: id };
    },
    async remove(auth, calendarId, ourId) {
      const found = await ours(auth, calendarId, ourId);
      if (found === null) return;
      await api(caller, { method: 'DELETE', url: `${GRAPH}/me/events/${encodeURIComponent(found)}`, headers: headers(auth) }, 'Microsoft event delete', (s) => (s >= 200 && s < 300) || s === 404);
    },
    watchEach: 'sign-in',
    async watch(auth, _calendarId, ref, old): Promise<Watch> {
      const expiresAt = options.now() + SUBSCRIPTION_MS;
      const expirationDateTime = new Date(expiresAt).toISOString();
      if (old !== null) {
        const renewed = await caller({ method: 'PATCH', url: `${GRAPH}/subscriptions/${encodeURIComponent(old.id)}`, headers: { authorization: auth }, json: { expirationDateTime } });
        if (renewed.status >= 200 && renewed.status < 300) return { id: old.id, resourceId: null, expiresAt };
        if (renewed.status !== 404) throw troubleOf(renewed, 'Microsoft subscription renewal');
      }
      const made = await json(
        caller,
        {
          method: 'POST',
          url: `${GRAPH}/subscriptions`,
          headers: headers(auth),
          json: { changeType: 'created,updated,deleted', notificationUrl: options.notifyUrl, lifecycleNotificationUrl: options.lifecycleUrl, resource: 'me/events', expirationDateTime, clientState: options.clientState(ref) },
        },
        'Microsoft subscription',
      );
      const id = str(made['id']);
      if (id === undefined) throw new Trouble('refused', 'Microsoft answered no subscription id');
      const until = Date.parse(str(made['expirationDateTime']) ?? '');
      return { id, resourceId: null, expiresAt: Number.isFinite(until) ? until : expiresAt };
    },
    async unwatch(auth, watch) {
      await api(caller, { method: 'DELETE', url: `${GRAPH}/subscriptions/${encodeURIComponent(watch.id)}`, headers: { authorization: auth } }, 'Microsoft subscription delete', (s) => (s >= 200 && s < 300) || s === 404);
    },
  };
}
