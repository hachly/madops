// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { callerFor, escapeHtml, Trouble } from '@mados/networks';
import type { Network } from '@mados/code-runtime';
import { instantAt, isTimeZone, localDate, startOfDay } from '@mados/shared/local-time';
import { DomUtils, parseDocument } from 'htmlparser2';
import rrule from 'rrule';
import { api, idFrom } from './http.ts';
import type { Access, Driver, OurEvent, OutsideEvent, Read } from './types.ts';

const { rrulestr } = rrule;

export const ICLOUD_HOSTS: readonly string[] = ['caldav.icloud.com', ...Array.from({ length: 250 }, (_, i) => `p${String(i + 1).padStart(2, '0')}-caldav.icloud.com`)];
const ROOT = 'https://caldav.icloud.com/';
export const ICLOUD_SIGN_IN_PATH = '/calendars/icloud/sign-in';
const MAX_CALENDARS = 100;
const BIG = 16 * 1024 * 1024;
const DAY = 86_400_000;

export interface ICloudLogin {
  appleId: string;
  password: string;
  home: string;
}

type Node = { type: string; name?: string; children?: Node[]; attribs?: Record<string, string> };

const local = (node: Node) => (node.name ?? '').split(':').pop()?.toLowerCase() ?? '';
const named = (nodes: readonly Node[], name: string): Node[] => DomUtils.findAll((e) => local(e) === name, nodes as never);
const text = (node: Node | undefined) => (node === undefined ? '' : DomUtils.textContent(node as never).trim());

function responses(xml: string): { href: string; props: Node[] }[] {
  const doc = parseDocument(xml, { xmlMode: true }) as unknown as Node;
  return named(doc.children ?? [], 'response').map((r) => {
    const href = text(named(r.children ?? [], 'href')[0]);
    const props = named(r.children ?? [], 'propstat')
      .filter((p) => /\s200\s/.test(` ${text(named(p.children ?? [], 'status')[0])} `))
      .flatMap((p) => named(p.children ?? [], 'prop'));
    return { href, props };
  });
}

const propOf = (props: readonly Node[], name: string): Node | undefined => props.flatMap((p) => named(p.children ?? [], name))[0];

const DAV_HEAD = '<?xml version="1.0" encoding="utf-8"?>';
const NS = 'xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:cs="http://calendarserver.org/ns/"';
const xml = (body: string) => new Uint8Array(Buffer.from(`${DAV_HEAD}${body}`, 'utf8'));
const icalUtc = (iso: string) => new Date(Date.parse(iso)).toISOString().replace(/[-:]/g, '').replace(/\.\d{3}Z$/, 'Z');

export interface ICloudOptions {
  network: Network;
  now: () => number;
  signInUrl: string;
}

export function icloudCalendar(options: ICloudOptions): Driver & { login(appleId: string, password: string): Promise<{ providerUserId: string; home: string }> } {
  const caller = callerFor(options.network, ICLOUD_HOSTS);

  async function dav(method: 'PROPFIND' | 'REPORT', url: string, auth: string, depth: '0' | '1', body: string, what: string): Promise<{ href: string; props: Node[] }[]> {
    const answer = await api(caller, { method, url, headers: { authorization: auth, depth, 'content-type': 'application/xml; charset=utf-8' }, bytes: xml(body), maxBytes: BIG, timeoutMs: 30_000 }, what, (s) => s === 207);
    return responses(answer.text());
  }
  const absolute = (href: string, base: string) => new URL(href, base).toString();

  async function login(appleId: string, password: string): Promise<{ providerUserId: string; home: string }> {
    const auth = basic(appleId, password);
    const principal = text(named(propOf((await dav('PROPFIND', ROOT, auth, '0', `<d:propfind ${NS}><d:prop><d:current-user-principal/></d:prop></d:propfind>`, 'iCloud principal'))[0]?.props ?? [], 'current-user-principal')?.children ?? [], 'href')[0]);
    if (principal === '') throw new Trouble('refused', 'iCloud named no account for this Apple ID');
    const principalUrl = absolute(principal, ROOT);
    const found = await dav('PROPFIND', principalUrl, auth, '0', `<d:propfind ${NS}><d:prop><c:calendar-home-set/></d:prop></d:propfind>`, 'iCloud calendar home');
    const home = text(named(propOf(found[0]?.props ?? [], 'calendar-home-set')?.children ?? [], 'href')[0]);
    if (home === '') throw new Trouble('refused', 'iCloud named no calendars for this Apple ID');
    return { providerUserId: principalUrl, home: absolute(home, principalUrl) };
  }

  async function collections(auth: string, home: string): Promise<{ id: string; name: string; tag: string }[]> {
    const found = await dav('PROPFIND', home, auth, '1', `<d:propfind ${NS}><d:prop><d:resourcetype/><d:displayname/><cs:getctag/><c:supported-calendar-component-set/></d:prop></d:propfind>`, 'iCloud calendars');
    const out: { id: string; name: string; tag: string }[] = [];
    for (const r of found) {
      const type = propOf(r.props, 'resourcetype');
      if (!type || named(type.children ?? [], 'calendar').length === 0) continue;
      const set = propOf(r.props, 'supported-calendar-component-set');
      if (set && !named(set.children ?? [], 'comp').some((c) => (c.attribs?.['name'] ?? '').toUpperCase() === 'VEVENT')) continue;
      const id = absolute(r.href, home);
      out.push({ id, name: text(propOf(r.props, 'displayname')) || 'Calendar', tag: text(propOf(r.props, 'getctag')) });
    }
    return out.slice(0, MAX_CALENDARS);
  }

  const homeOf = (auth: string) => {
    const home = homes.get(auth);
    if (home === undefined) throw new Trouble('refused', 'iCloud sign-in has no calendar home');
    return home;
  };
  const homes = new Map<string, string>();

  return {
    name: 'icloud',
    kind: 'calendar',
    login,
    approvalUrl: (state) => `${options.signInUrl}?${new URLSearchParams({ state }).toString()}`,
    access(sealed): Promise<Access> {
      const login = JSON.parse(sealed) as ICloudLogin;
      const header = basic(login.appleId, login.password);
      homes.set(header, login.home);
      return Promise.resolve({ header, until: Number.POSITIVE_INFINITY });
    },
    async calendars(auth) {
      return (await collections(auth, homeOf(auth))).map(({ id, name }) => ({ id, name }));
    },
    async changed(auth, tags) {
      const now = Object.fromEntries((await collections(auth, homeOf(auth))).map((c) => [c.id, c.tag]));
      const keys = new Set([...Object.keys(now), ...Object.keys(tags)]);
      return { changed: [...keys].some((k) => now[k] !== tags[k]), tags: now };
    },
    async read(auth, calendarIds, from, to): Promise<Read> {
      const busy: OutsideEvent[] = [];
      const copies: OutsideEvent[] = [];
      const range = `start="${icalUtc(from)}" end="${icalUtc(to)}"`;
      for (const calendarId of calendarIds) {
        let found: { href: string; props: Node[] }[];
        try {
          found = await dav(
            'REPORT',
            calendarId,
            auth,
            '1',
            `<c:calendar-query ${NS}><d:prop><c:calendar-data><c:expand ${range}/></c:calendar-data></d:prop><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VEVENT"><c:time-range ${range}/></c:comp-filter></c:comp-filter></c:filter></c:calendar-query>`,
            'iCloud events',
          );
        } catch (error) {
          if (error instanceof Trouble && error.kind === 'gone') continue;
          throw error;
        }
        for (const r of found) {
          const data = text(propOf(r.props, 'calendar-data'));
          for (const e of eventsOf(data, Date.parse(from), Date.parse(to))) {
            const href = absolute(r.href, calendarId);
            const id = `${href}#${e.instance}`;
            if (e.ours !== null) {
              if (e.ours.start !== e.start || e.ours.end !== e.end) copies.push({ id: href, calendarId, start: new Date(e.start).toISOString(), end: new Date(e.end).toISOString(), copy: 'moved' });
              continue;
            }
            if (e.transparent || e.cancelled) continue;
            busy.push({ id, calendarId, start: new Date(e.start).toISOString(), end: new Date(e.end).toISOString(), title: e.summary });
          }
        }
      }
      return { busy, copies };
    },
    async push(auth, calendarId, event) {
      const url = resourceOf(calendarId, event.ourId);
      await api(caller, { method: 'PUT', url, headers: { authorization: auth, 'content-type': 'text/calendar; charset=utf-8' }, bytes: new Uint8Array(Buffer.from(vevent(event, options.now()), 'utf8')) }, 'iCloud event');
      return { eventId: url };
    },
    async remove(auth, calendarId, ourId) {
      const url = resourceOf(calendarId, ourId);
      await api(caller, { method: 'DELETE', url, headers: { authorization: auth } }, 'iCloud event delete', (s) => (s >= 200 && s < 300) || s === 404);
    },
  };
}

const basic = (appleId: string, password: string) => `Basic ${Buffer.from(`${appleId.trim()}:${password.trim()}`, 'utf8').toString('base64')}`;
const resourceOf = (calendarId: string, ourId: string) => new URL(`${idFrom(ourId, 32)}.ics`, calendarId.replace(/\/?$/, '/')).toString();

const icalText = (value: string) => value.replace(/\\/g, '\\\\').replace(/\r?\n/g, '\\n').replace(/[,;]/g, (c) => `\\${c}`);

function fold(line: string): string {
  const bytes = Buffer.from(line, 'utf8');
  if (bytes.length <= 75) return line;
  const parts: string[] = [];
  let rest = line;
  while (Buffer.byteLength(rest, 'utf8') > 75) {
    let cut = 75;
    while (Buffer.byteLength(rest.slice(0, cut), 'utf8') > 75) cut--;
    parts.push(rest.slice(0, cut));
    rest = ` ${rest.slice(cut)}`;
  }
  parts.push(rest);
  return parts.join('\r\n');
}

function vevent(event: OurEvent, now: number): string {
  const lines = [
    'BEGIN:VCALENDAR',
    'VERSION:2.0',
    'PRODID:-//madOps//Bookings//EN',
    'BEGIN:VEVENT',
    `UID:${idFrom(event.ourId, 32)}`,
    `DTSTAMP:${icalUtc(new Date(now).toISOString())}`,
    `DTSTART:${icalUtc(event.start)}`,
    `DTEND:${icalUtc(event.end)}`,
    `SUMMARY:${icalText(event.title)}`,
    ...(event.videoUrl ? [`LOCATION:${icalText(event.videoUrl)}`, ...(/^https:\/\/[^\s]+$/.test(event.videoUrl) ? [`URL:${event.videoUrl}`] : [])] : []),
    'TRANSP:OPAQUE',
    `X-BOOKING-REF:${icalText(event.ourId)}`,
    `X-BOOKING-AT:${icalUtc(event.start)}/${icalUtc(event.end)}`,
    'END:VEVENT',
    'END:VCALENDAR',
  ];
  return `${lines.map(fold).join('\r\n')}\r\n`;
}

interface Prop {
  params: Record<string, string>;
  value: string;
}

function instantOfValue(prop: Prop | undefined, zone: string): { at: number; date: boolean } | null {
  if (!prop) return null;
  const v = prop.value.trim();
  const m = /^(\d{4})(\d{2})(\d{2})(?:T(\d{2})(\d{2})(\d{2})(Z)?)?$/.exec(v);
  if (!m) return null;
  const date = `${m[1]}-${m[2]}-${m[3]}`;
  const tzid = prop.params['TZID'];
  const tz = tzid !== undefined && isTimeZone(tzid) ? tzid : isTimeZone(zone) ? zone : 'UTC';
  try {
    if (m[4] === undefined) return { at: startOfDay(localDate(date), tz), date: true };
    if (m[7] === 'Z') return { at: Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3]), Number(m[4]), Number(m[5]), Number(m[6])), date: false };
    return { at: instantAt(localDate(date), `${m[4]}:${m[5]}:${m[6]}`, tz), date: false };
  } catch {
    return null;
  }
}

function durationOf(value: string | undefined): number | null {
  const m = /^([+-])?P(?:(\d+)W)?(?:(\d+)D)?(?:T(?:(\d+)H)?(?:(\d+)M)?(?:(\d+)S)?)?$/.exec(value?.trim() ?? '');
  if (!m) return null;
  const ms = ((Number(m[2] ?? 0) * 7 + Number(m[3] ?? 0)) * 24 * 3600 + Number(m[4] ?? 0) * 3600 + Number(m[5] ?? 0) * 60 + Number(m[6] ?? 0)) * 1000;
  return m[1] === '-' ? -ms : ms;
}

interface Event_ {
  instance: string;
  start: number;
  end: number;
  summary: string | null;
  transparent: boolean;
  cancelled: boolean;
  ours: { start: number; end: number } | null;
}

export function eventsOf(data: string, from: number, to: number): Event_[] {
  const lines = data.replace(/\r?\n[ \t]/g, '').split(/\r?\n/);
  const out: Event_[] = [];
  let zone = 'UTC';
  let current: Map<string, Prop[]> | null = null;
  for (const line of lines) {
    const colon = line.search(/:(?=(?:[^"]*"[^"]*")*[^"]*$)/);
    if (colon <= 0) continue;
    const [head = '', ...rest] = line.slice(0, colon).split(';');
    const name = head.toUpperCase();
    const value = line.slice(colon + 1);
    if (name === 'BEGIN' && value.toUpperCase() === 'VEVENT') {
      current = new Map();
      continue;
    }
    if (name === 'END' && value.toUpperCase() === 'VEVENT' && current) {
      for (const instance of instancesOf(current, zone, from, to)) out.push(instance);
      current = null;
      continue;
    }
    if (name === 'TZID' && current === null && isTimeZone(value.trim())) zone = value.trim();
    if (name === 'X-WR-TIMEZONE' && isTimeZone(value.trim())) zone = value.trim();
    if (!current) continue;
    const params = Object.fromEntries(rest.map((p) => p.split('=')).map(([k = '', v = '']) => [k.toUpperCase(), v.replace(/^"|"$/g, '')]));
    current.set(name, [...(current.get(name) ?? []), { params, value }]);
  }
  return out;
}

function instancesOf(props: Map<string, Prop[]>, zone: string, from: number, to: number): Event_[] {
  const one = (name: string) => props.get(name)?.[0];
  const start = instantOfValue(one('DTSTART'), zone);
  if (!start) return [];
  const end = instantOfValue(one('DTEND'), zone);
  const length = end ? end.at - start.at : (durationOf(one('DURATION')?.value) ?? (start.date ? DAY : 0));
  const ref = one('X-BOOKING-REF')?.value;
  const wrote = one('X-BOOKING-AT')?.value.split('/');
  const ours = ref === undefined ? null : { start: instantOfValue({ params: {}, value: wrote?.[0] ?? '' }, 'UTC')?.at ?? Number.NaN, end: instantOfValue({ params: {}, value: wrote?.[1] ?? '' }, 'UTC')?.at ?? Number.NaN };
  const base = {
    summary: one('SUMMARY')?.value.replace(/\\([\\,;nN])/g, (_m, c: string) => (c === 'n' || c === 'N' ? '\n' : c)) ?? null,
    transparent: (one('TRANSP')?.value.trim().toUpperCase() ?? '') === 'TRANSPARENT',
    cancelled: (one('STATUS')?.value.trim().toUpperCase() ?? '') === 'CANCELLED',
  };
  const recurrence = one('RECURRENCE-ID');
  const rule = one('RRULE');
  if (rule === undefined || recurrence !== undefined) {
    if (start.at >= to || start.at + Math.max(length, 1) <= from) return [];
    const instance = recurrence ? (instantOfValue(recurrence, zone)?.at ?? start.at) : start.at;
    return [{ instance: String(instance), start: start.at, end: start.at + length, ...base, ours }];
  }
  const skipped = new Set((props.get('EXDATE') ?? []).flatMap((p) => p.value.split(',').map((v) => instantOfValue({ params: p.params, value: v }, zone)?.at ?? -1)));
  let starts: number[];
  try {
    starts = rrulestr(rule.value, { dtstart: new Date(start.at) })
      .between(new Date(from - Math.max(length, 0)), new Date(to), true)
      .map((d) => d.getTime());
  } catch {
    starts = [start.at];
  }
  return starts.filter((s) => !skipped.has(s)).map((s) => ({ instance: String(s), start: s, end: s + length, ...base, ours: null }));
}

export function icloudPage(options: { state: string; message: string | null; status?: number; appleId?: string }): Response {
  const error = options.message === null ? '' : `<p role="alert" style="color:#b00020">${escapeHtml(options.message)}</p>`;
  const html = `<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Connect iCloud Calendar</title></head><body style="font-family:system-ui,sans-serif;max-width:32rem;margin:3rem auto;padding:0 1rem;line-height:1.5"><h1 style="font-size:1.4rem">Connect iCloud Calendar</h1><p>iCloud connects with an app-specific password, not your Apple ID password. Make one at <a href="https://account.apple.com" rel="noreferrer noopener" target="_blank">account.apple.com</a>, under Sign-In and Security, App-Specific Passwords, and paste it here.</p>${error}<form method="post"><input type="hidden" name="state" value="${escapeHtml(options.state)}"><p><label>Apple ID<br><input name="appleId" type="email" autocomplete="username" required style="width:100%;padding:.5rem" value="${escapeHtml(options.appleId ?? '')}"></label></p><p><label>App-specific password<br><input name="password" type="password" autocomplete="off" required placeholder="xxxx-xxxx-xxxx-xxxx" style="width:100%;padding:.5rem"></label></p><p><button type="submit" style="padding:.5rem 1rem">Connect</button></p></form></body></html>`;
  return new Response(html, {
    status: options.status ?? 200,
    headers: {
      'content-type': 'text/html; charset=utf-8',
      'cache-control': 'no-store',
      'referrer-policy': 'no-referrer',
      'content-security-policy': "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
    },
  });
}

