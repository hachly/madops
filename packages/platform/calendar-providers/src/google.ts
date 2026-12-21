// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { callerFor, obj, str, Trouble } from '@mados/networks';
import { createLocalJWKSet, jwtVerify, type JSONWebKeySet } from 'jose';
import type { Network } from '@mados/code-runtime';
import { isTimeZone, localDate, startOfDay } from '@mados/shared/local-time';
import { api, copyAnswer, bearer, idFrom, json, linkOn, list, orGone, tokensOf, troubleOf } from './http.ts';
import type { Access, Driver, Granted, OurEvent, OutsideEvent, Read, Watch } from './types.ts';

export interface GoogleApp {
  clientId: string;
  clientSecret: string;
}

export const GOOGLE_HOSTS = ['oauth2.googleapis.com', 'www.googleapis.com', 'meet.googleapis.com'] as const;
const AUTHORIZE = 'https://accounts.google.com/o/oauth2/v2/auth';
const TOKEN = 'https://oauth2.googleapis.com/token';
const CERTS = 'https://www.googleapis.com/oauth2/v3/certs';
const ISSUERS = ['https://accounts.google.com', 'accounts.google.com'];
const CALENDAR = 'https://www.googleapis.com/calendar/v3';
const MEET = 'https://meet.googleapis.com/v2';
export const GOOGLE_CALENDAR_SCOPES = ['openid', 'https://www.googleapis.com/auth/calendar.calendarlist.readonly', 'https://www.googleapis.com/auth/calendar.events'] as const;
export const GOOGLE_MEET_SCOPES = ['openid', 'https://www.googleapis.com/auth/meetings.space.created'] as const;
const WATCH_SECONDS = 7 * 86_400;
const MAX_PAGES = 20;
const MAX_CALENDARS = 100;
const REF = 'bookingRef';
const START = 'bookingStart';
const END = 'bookingEnd';

export interface GoogleOptions {
  app: GoogleApp;
  network: Network;
  now: () => number;
  notifyUrl: string;
  channelToken(channelId: string): string;
}

export const googleEventId = (ourId: string) => `b${idFrom(ourId, 40)}`;
const OUR_EVENT = /^b[0-9a-f]{40}$/;

function signIn(options: GoogleOptions, scopes: readonly string[], requestMeet = false) {
  const { app, now } = options;
  const caller = callerFor(options.network, GOOGLE_HOSTS);
  const approvalUrl = (state: string, redirectUri: string, challenge: string) =>
    `${AUTHORIZE}?${new URLSearchParams({
      client_id: app.clientId,
      redirect_uri: redirectUri,
      response_type: 'code',
      scope: [...new Set(requestMeet ? [...scopes, ...GOOGLE_MEET_SCOPES] : scopes)].join(' '),
      access_type: 'offline',
      prompt: 'consent',
      state,
      code_challenge: challenge,
      code_challenge_method: 'S256',
    }).toString()}`;
  let keys: { set: ReturnType<typeof createLocalJWKSet>; at: number } | null = null;
  async function keysOf(force: boolean): Promise<ReturnType<typeof createLocalJWKSet>> {
    if (keys && !force && now() - keys.at < 3_600_000) return keys.set;
    const body = await json(caller, { method: 'GET', url: CERTS }, "Google's signing keys");
    keys = { set: createLocalJWKSet(body as unknown as JSONWebKeySet), at: now() };
    return keys.set;
  }
  async function subjectOf(idToken: string | undefined): Promise<string> {
    if (idToken === undefined) throw new Trouble('refused', 'Google sign-in: no ID token');
    for (const force of [false, true]) {
      try {
        const { payload } = await jwtVerify(idToken, await keysOf(force), { issuer: ISSUERS, audience: app.clientId, currentDate: new Date(now()), clockTolerance: 30 });
        const subject = str(payload.sub);
        if (subject === undefined) throw new Trouble('refused', 'Google sign-in: the ID token names no account');
        return subject;
      } catch (error) {
        if (error instanceof Trouble) throw error;
        if (!force && error instanceof Error && error.name === 'JWKSNoMatchingKey') continue;
        throw new Trouble('refused', 'Google sign-in: the ID token did not check out (signature, issuer, audience or expiry)');
      }
    }
    throw new Trouble('refused', 'Google sign-in: the ID token is signed with a key Google does not list');
  }
  async function grant(code: string, redirectUri: string, verifier: string): Promise<Granted> {
    const body = await json(
      caller,
      { method: 'POST', url: TOKEN, form: { code, client_id: app.clientId, client_secret: app.clientSecret, redirect_uri: redirectUri, grant_type: 'authorization_code', code_verifier: verifier } },
      'Google sign-in',
    );
    const tokens = tokensOf(body, now(), 'Google sign-in');
    const missing = scopes.filter((s) => s !== 'openid' && !tokens.scope.includes(s));
    if (missing.length > 0) throw new Trouble('refused', `Google sign-in: access was not given to ${missing.join(', ')}`);
    if (tokens.refresh === undefined) throw new Trouble('refused', 'Google sign-in: no refresh token or no subject');
    const subject = await subjectOf(tokens.idToken);
    return { includesGoogleMeet: requestMeet && GOOGLE_MEET_SCOPES.every(scope => scope === 'openid' || tokens.scope.includes(scope)), sealed: tokens.refresh, providerUserId: subject, access: { header: bearer(tokens.access), until: tokens.until } };
  }
  async function access(sealed: string): Promise<Access> {
    const body = await json(caller, { method: 'POST', url: TOKEN, form: { client_id: app.clientId, client_secret: app.clientSecret, refresh_token: sealed, grant_type: 'refresh_token' } }, 'Google token refresh');
    const tokens = tokensOf(body, now(), 'Google token refresh');
    return { header: bearer(tokens.access), until: tokens.until };
  }
  return { caller, approvalUrl, grant, access };
}

function instantOf(value: unknown, zone: string): string | null {
  const v = obj(value);
  const at = str(v['dateTime']);
  if (at !== undefined) {
    const ms = Date.parse(at);
    return Number.isFinite(ms) ? new Date(ms).toISOString() : null;
  }
  const date = str(v['date']);
  if (date === undefined) return null;
  const tz = str(v['timeZone']) ?? zone;
  try {
    return new Date(startOfDay(localDate(date), isTimeZone(tz) ? tz : 'UTC')).toISOString();
  } catch {
    return null;
  }
}

export function googleCalendar(options: GoogleOptions): Driver {
  const { caller, approvalUrl, grant, access } = signIn(options, GOOGLE_CALENDAR_SCOPES, true);
  const events = (calendarId: string) => `${CALENDAR}/calendars/${encodeURIComponent(calendarId)}/events`;
  const ours = (event: OurEvent) => ({
    summary: event.title,
    ...(event.videoUrl ? { location: event.videoUrl } : event.private === true ? { location: '' } : {}),
    start: { dateTime: event.start },
    end: { dateTime: event.end },
    status: 'confirmed',
    transparency: 'opaque',
    extendedProperties: { private: { [REF]: event.ourId, [START]: event.start, [END]: event.end } },
  });
  const body = (event: OurEvent) => ({ id: googleEventId(event.ourId), ...ours(event) });

  return {
    name: 'google',
    kind: 'calendar',
    approvalUrl,
    grant,
    access,
    async calendars(auth) {
      const found = await json(caller, { method: 'GET', url: `${CALENDAR}/users/me/calendarList?minAccessRole=reader&maxResults=250`, headers: { authorization: auth } }, 'Google calendar list');
      const items = list(found['items'])
        .map(obj)
        .filter((c) => c['deleted'] !== true && str(c['id']) !== undefined);
      items.sort((a, b) => Number(b['primary'] === true) - Number(a['primary'] === true));
      return items.slice(0, MAX_CALENDARS).map((c) => ({ id: str(c['id']) ?? '', name: str(c['summaryOverride']) ?? str(c['summary']) ?? str(c['id']) ?? 'Calendar' }));
    },
    async read(auth, calendarIds, from, to): Promise<Read> {
      const busy: OutsideEvent[] = [];
      const copies: OutsideEvent[] = [];
      for (const calendarId of calendarIds) {
        let page: string | undefined;
        for (let n = 0; n < MAX_PAGES; n++) {
          const query = new URLSearchParams({ timeMin: from, timeMax: to, singleEvents: 'true', maxResults: '2500', showDeleted: 'true' });
          if (page !== undefined) query.set('pageToken', page);
          const answer = await caller({ method: 'GET', url: `${events(calendarId)}?${query.toString()}`, headers: { authorization: auth }, maxBytes: 16 * 1024 * 1024, timeoutMs: 30_000 });
          if (answer.status === 404 || answer.status === 410) break;
          if (answer.status < 200 || answer.status >= 300) throw troubleOf(answer, 'Google events');
          const found = obj(answer.json());
          const zone = str(found['timeZone']) ?? 'UTC';
          for (const e of list(found['items']).map(obj)) {
            const id = str(e['id']);
            const start = instantOf(e['start'], zone);
            const end = instantOf(e['end'], zone);
            if (id !== undefined && e['status'] === 'cancelled') {
              if (OUR_EVENT.test(id)) copies.push({ id, calendarId, start: start ?? from, end: end ?? from, copy: 'deleted' });
              continue;
            }
            if (id === undefined || start === null || end === null) continue;
            const ours = obj(obj(e['extendedProperties'])['private']);
            if (str(ours[REF]) !== undefined) {
              if (Date.parse(str(ours[START]) ?? '') !== Date.parse(start) || Date.parse(str(ours[END]) ?? '') !== Date.parse(end)) copies.push({ id, calendarId, start, end, copy: 'moved' });
              continue;
            }
            if (e['transparency'] === 'transparent') continue;
            const self = list(e['attendees']).map(obj).find((a) => a['self'] === true);
            if (self?.['responseStatus'] === 'declined') continue;
            busy.push({ id, calendarId, start, end, title: str(e['summary']) ?? null });
          }
          page = str(found['nextPageToken']);
          if (page === undefined) break;
        }
      }
      return { busy, copies };
    },
    async push(auth, calendarId, event) {
      const made = body(event);
      const answer = await caller({ method: 'POST', url: `${events(calendarId)}?sendUpdates=none`, headers: { authorization: auth }, json: made });
      if (answer.status === 409) {
        copyAnswer(await caller({ method: 'PATCH', url: `${events(calendarId)}/${made.id}?sendUpdates=none`, headers: { authorization: auth }, json: ours(event) }), 'Google event update', 'event');
        return { eventId: made.id };
      }
      copyAnswer(answer, 'Google event insert', 'calendar');
      return { eventId: str(obj(answer.json())['id']) ?? made.id };
    },
    async remove(auth, calendarId, ourId) {
      await api(caller, { method: 'DELETE', url: `${events(calendarId)}/${googleEventId(ourId)}?sendUpdates=none`, headers: { authorization: auth } }, 'Google event delete', (s) => (s >= 200 && s < 300) || s === 404 || s === 410);
    },
    watchEach: 'calendar',
    async watch(auth, calendarId): Promise<Watch | null> {
      const id = randomUUID();
      const answer = await caller({ method: 'POST', url: `${events(calendarId)}/watch`, headers: { authorization: auth }, json: { id, type: 'web_hook', address: options.notifyUrl, token: options.channelToken(id), params: { ttl: String(WATCH_SECONDS) } } });
      if (answer.status === 400) {
        const error = obj(obj(answer.json())['error']);
        if (list(error['errors']).some(e => obj(e)['reason'] === 'pushNotSupportedForRequestedResourceType') || error['message'] === 'Push notifications are not supported by this resource.') return null;
      }
      if (answer.status < 200 || answer.status >= 300) throw troubleOf(answer, 'Google watch');
      const found = obj(answer.json());
      const expires = Number(str(found['expiration']) ?? found['expiration']);
      return { id, resourceId: str(found['resourceId']) ?? null, expiresAt: Number.isFinite(expires) && expires > 0 ? expires : options.now() + WATCH_SECONDS * 1000 };
    },
    async unwatch(auth, watch) {
      await api(caller, { method: 'POST', url: `${CALENDAR}/channels/stop`, headers: { authorization: auth }, json: { id: watch.id, resourceId: watch.resourceId } }, 'Google channel stop', (s) => (s >= 200 && s < 300) || s === 404);
    },
  };
}

export const MEET_UNCONFIRMED = 'Google Meet may already have created a space for this booking.';

export function googleMeet(options: GoogleOptions): Driver {
  const { caller, approvalUrl, grant, access } = signIn(options, GOOGLE_MEET_SCOPES);
  return {
    name: 'google-meet',
    kind: 'video',
    approvalUrl,
    grant,
    access,
    async meeting(auth, _booking, again) {
      if (again) throw new Trouble('refused', MEET_UNCONFIRMED);
      let answer = await caller({ method: 'POST', url: `${MEET}/spaces`, headers: { authorization: auth }, json: { config: { accessType: 'OPEN' } } });
      if (answer.status === 400 || answer.status === 403) answer = await caller({ method: 'POST', url: `${MEET}/spaces`, headers: { authorization: auth }, json: {} });
      if (answer.status < 200 || answer.status >= 300) throw troubleOf(answer, 'Google Meet space');
      const space = obj(answer.json());
      const url = str(space['meetingUri']);
      const name = str(space['name']);
      if (url === undefined || name === undefined) throw new Trouble('refused', 'Google Meet answered no meeting link');
      return { id: name, url };
    },
    async endMeeting(auth, meeting) {
      const code = /^\/([a-z0-9-]+)$/i.exec(linkOn(meeting.url, 'meet.google.com')?.pathname ?? '')?.[1];
      if (code === undefined) return;
      const found = await api(caller, { method: 'GET', url: `${MEET}/spaces/${code}`, headers: { authorization: auth } }, 'Google Meet space lookup', orGone);
      const name = found.status === 200 ? str(obj(found.json())['name']) : undefined;
      if (name === undefined) return;
      await api(caller, { method: 'PATCH', url: `${MEET}/${name}?updateMask=config.accessType`, headers: { authorization: auth }, json: { config: { accessType: 'RESTRICTED' } } }, 'Google Meet space close', orGone);
    },
  };
}
