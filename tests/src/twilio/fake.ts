// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash, createHmac, randomBytes } from 'node:crypto';
import { startProvider, type ProviderAnswer, type ProviderServer } from '../provider-server.ts';
import { TWILIO_CALLS } from './api.ts';

export const sid = (prefix: string): string => `${prefix}${randomBytes(16).toString('hex')}`;
export const rfc2822 = (ms: number): string => new Date(ms).toUTCString().replace('GMT', '+0000');

export interface TwilioAsk {
  readonly host: string;
  readonly path: string;
  readonly method: string;
  readonly at: readonly string[];
  readonly query: URLSearchParams;
  readonly form: URLSearchParams;
  readonly raw: string;
  readonly contentType: string;
  readonly signedInAs: string;
  readonly account: string;
}

export interface TwilioReply {
  status: number;
  body?: unknown;
  headers?: Record<string, string>;
}

export type TwilioFault = 'cut' | 'lost' | 'hang' | TwilioReply;

export interface TwilioAccount {
  readonly sid: string;
  token: string;
  readonly parent: string | null;
  name: string;
  status: 'active' | 'suspended' | 'closed';
  readonly keys: Map<string, string>;
  readonly made: number;
}

export interface Posted {
  status: number;
  text: string;
  tries: number;
}

export type TwilioRoutes = Record<string, (ask: TwilioAsk) => TwilioReply | Promise<TwilioReply>>;

export const ok = (body: unknown, status = 200): TwilioReply => ({ status, body });
export const refuse = (code: number, message: string, status = 400): TwilioReply => ({ status, body: { code, message, more_info: `https://www.twilio.com/docs/errors/${code}`, status } });
export const notFound = (ask: TwilioAsk): TwilioReply => refuse(20404, `The requested resource ${ask.path} was not found`, 404);

export function signForm(token: string, url: string, params: Readonly<Record<string, string>>): string {
  const text = Object.keys(params).sort().reduce((all, name) => all + name + (params[name] ?? ''), url);
  return createHmac('sha1', token).update(Buffer.from(text, 'utf8')).digest('base64');
}

interface Known {
  readonly said: string;
  readonly pattern: RegExp;
  readonly params: Map<string, { required: boolean; may: RegExp | null }>;
}

const FORMS: Record<string, RegExp> = { '#': /^[0-9]+$/, bool: /^(true|false)$/, verb: /^(GET|POST)$/, progress: /^(initiated|ringing|answered|completed)$/ };

const KNOWN = new Map<string, Known>(
  Object.entries(TWILIO_CALLS).map(([call, params]) => {
    const [method = '', host = '', path = ''] = call.split(' ');
    const read: Known['params'] = new Map();
    for (const one of params.replace('@page', 'PageSize=# Page=# PageToken').split(' ').filter(Boolean)) {
      const [, name = '', required = '', may] = /^([A-Za-z0-9]+[<>]?)(!?)(?:=(.+))?$/.exec(one) ?? [];
      read.set(name, { required: required === '!', may: may === undefined ? null : (FORMS[may] ?? new RegExp(`^(${may})$`)) });
    }
    return [call, { said: `${method} ${host}`, pattern: new RegExp(`^${path.replace(/[.]/g, '\\.').replace(/\{[A-Za-z]+\}/g, '([^/]+?)')}$`), params: read }];
  }),
);

export class TwilioCore {
  readonly parent = sid('AC');
  readonly accounts = new Map<string, TwilioAccount>();
  readonly asks: TwilioAsk[] = [];
  readonly undocumented: string[] = [];
  readonly posts: { url: string; params: Record<string, string>; status: number }[] = [];
  private readonly routes = new Map<Known, TwilioRoutes[string]>();
  private readonly faults: { match: RegExp; fault: TwilioFault }[] = [];
  private server: ProviderServer | null = null;
  private deliver: ((request: Request) => Promise<Response>) | null = null;
  now: () => number = Date.now;

  constructor() {
    this.accounts.set(this.parent, { sid: this.parent, token: randomBytes(16).toString('hex'), parent: null, name: 'The parent account', status: 'active', keys: new Map(), made: Date.now() });
  }

  async start(): Promise<void> {
    this.server = await startProvider((request) => this.answer(request));
  }

  async close(): Promise<void> {
    await this.server?.close();
  }

  env(): Record<string, string> {
    if (!this.server) throw new Error('the test Twilio has not started');
    return { TWILIO_ACCOUNT_SID: this.parent, TWILIO_AUTH_TOKEN: this.accountOf(this.parent).token, TWILIO_API_URL: `${this.server.url}/{host}` };
  }

  reach(deliver: (request: Request) => Promise<Response>): void {
    this.deliver = deliver;
  }

  accountOf(account: string): TwilioAccount {
    const found = this.accounts.get(account);
    if (!found) throw new Error(`the test Twilio has no account ${account}`);
    return found;
  }

  next(match: RegExp, fault: TwilioFault): void {
    this.faults.push({ match, fault });
  }

  asked(match: RegExp): TwilioAsk[] {
    return this.asks.filter((ask) => match.test(`${ask.method} ${ask.host} ${ask.path}`));
  }

  protected serve(routes: TwilioRoutes): void {
    for (const [call, answer] of Object.entries(routes)) {
      const known = KNOWN.get(call);
      if (!known) throw new Error(`Twilio documents no call ${call}`);
      this.routes.set(known, answer);
    }
  }

  protected listed(ask: TwilioAsk, name: string, all: readonly unknown[]): TwilioReply {
    const size = Math.min(Number(ask.query.get('PageSize') ?? 50), 1000);
    const page = Number(ask.query.get('Page') ?? 0);
    const items = all.slice(page * size, (page + 1) * size);
    const at = (n: number) => {
      const query = new URLSearchParams(ask.query);
      query.set('PageSize', String(size));
      query.set('Page', String(n));
      return `${ask.path}?${query.toString()}`;
    };
    return ok({
      [name]: items, page, page_size: size, start: page * size, end: page * size + items.length - 1, uri: at(page), first_page_uri: at(0),
      next_page_uri: (page + 1) * size < all.length ? at(page + 1) : null, previous_page_uri: page > 0 ? at(page - 1) : null,
    });
  }

  protected paged(ask: TwilioAsk, name: string, all: readonly unknown[]): TwilioReply {
    const size = Math.min(Number(ask.query.get('PageSize') ?? 50), 1000);
    const page = Number(ask.query.get('Page') ?? 0);
    const url = (n: number) => {
      const query = new URLSearchParams(ask.query);
      query.set('PageSize', String(size));
      query.set('Page', String(n));
      return `https://${ask.host}.twilio.com${ask.path}?${query.toString()}`;
    };
    return ok({
      [name]: all.slice(page * size, (page + 1) * size),
      meta: { page, page_size: size, first_page_url: url(0), previous_page_url: page > 0 ? url(page - 1) : null, url: url(page), next_page_url: (page + 1) * size < all.length ? url(page + 1) : null, key: name },
    });
  }

  private document(said: string, path: string, known: Known | undefined, given: URLSearchParams): void {
    if (!known) this.undocumented.push(`${said} ${path}`);
    else {
      for (const [name, value] of given) {
        const param = known.params.get(name);
        if (!param) this.undocumented.push(`${said} ${path}: ${name}`);
        else if (param.may && !param.may.test(value)) this.undocumented.push(`${said} ${path}: ${name}=${value}`);
      }
    }
  }

  private signIn(request: Request): TwilioAccount | null {
    const [user = '', secret = ''] = Buffer.from((request.headers.get('authorization') ?? '').replace(/^Basic /, ''), 'base64').toString('utf8').split(':');
    return [...this.accounts.values()].find((a) => (a.sid === user && a.token === secret) || (secret !== '' && a.keys.get(user) === secret)) ?? null;
  }

  private async answer(request: Request): Promise<ProviderAnswer> {
    const url = new URL(request.url);
    const [, host = '', ...rest] = url.pathname.split('/');
    const path = `/${rest.join('/')}`;
    const method = request.method;
    const contentType = request.headers.get('content-type') ?? '';
    const raw = await request.text();
    const form = new URLSearchParams(contentType.startsWith('application/x-www-form-urlencoded') ? raw : '');
    const json = (reply: TwilioReply): Response =>
      new Response(reply.status === 204 ? null : Buffer.isBuffer(reply.body) ? new Uint8Array(reply.body) : JSON.stringify(reply.body ?? {}), { status: reply.status, headers: { 'content-type': 'application/json', ...reply.headers } });
    const account = this.signIn(request);
    if (!account) return json(refuse(20003, 'Authentication Error - invalid username', 401));
    const named = /^\/2010-04-01\/Accounts\/(AC[0-9a-f]{32})[/.]/.exec(path)?.[1] ?? account.sid;
    const said = `${method} ${host}`;
    const known = [...KNOWN.values()].filter((k) => k.said === said && k.pattern.test(path)).sort((a, b) => (a.pattern.exec(path)?.length ?? 0) - (b.pattern.exec(path)?.length ?? 0))[0];
    const given = method === 'GET' ? url.searchParams : form;
    this.document(said, path, known, given);
    const at = (known?.pattern.exec(path) ?? []).slice(1).map((part) => decodeURIComponent(part));
    const ask: TwilioAsk = { host, path, method, at, query: url.searchParams, form, raw, contentType, signedInAs: account.sid, account: named };
    this.asks.push(ask);
    if (named !== account.sid && this.accounts.get(named)?.parent !== account.sid) return json(notFound(ask));
    const planned = this.faults.findIndex((f) => f.match.test(`${said} ${path}`));
    const fault = planned === -1 ? null : (this.faults.splice(planned, 1)[0]?.fault ?? null);
    if (fault === 'hang') return 'hang';
    if (fault === 'cut') return 'drop';
    if (fault !== null && fault !== 'lost') return json(fault);
    for (const [name, param] of known?.params ?? []) if (param.required && !given.has(name)) return json(refuse(20001, `Missing required parameter ${name} in the post body`));
    const route = known ? this.routes.get(known) : undefined;
    const reply = route ? await route(ask) : notFound(ask);
    return fault === 'lost' ? 'drop' : json(reply);
  }

  async post(url: string, params: Readonly<Record<string, string>>, account: string, options: { token?: string } = {}): Promise<Posted> {
    const [target = '', fragment = ''] = url.split('#');
    const tries = 1 + Number(/(?:^|&)rc=([0-9]+)/.exec(fragment)?.[1] ?? 0);
    const signature = signForm(options.token ?? this.accountOf(account).token, target, params);
    for (let tried = 1; ; tried++) {
      const answer = await this.send(new Request(target, { method: 'POST', headers: { 'content-type': 'application/x-www-form-urlencoded; charset=UTF-8', 'x-twilio-signature': signature }, body: new URLSearchParams(params).toString() }));
      this.posts.push({ url: target, params: { ...params }, status: answer.status });
      if (answer.status < 500 || tried >= tries || !/(?:^|[&,=])(5xx|all)/.test(fragment)) return { ...answer, tries: tried };
    }
  }

  protected async postJson(url: string, body: unknown, account: string): Promise<{ status: number }> {
    return this.send(new Request(url, { method: 'POST', headers: { 'content-type': 'application/json', 'x-twilio-signature': signForm(this.accountOf(account).token, url, {}) }, body: JSON.stringify(body) }));
  }

  async postEvents(url: string, events: readonly unknown[], account: string): Promise<Posted> {
    const body = JSON.stringify(events);
    const signed = `${url}${url.includes('?') ? '&' : '?'}bodySHA256=${createHash('sha256').update(body).digest('hex')}`;
    const answer = await this.send(new Request(signed, { method: 'POST', headers: { 'content-type': 'application/json', 'x-twilio-signature': signForm(this.accountOf(account).token, signed, {}) }, body }));
    return { ...answer, tries: 1 };
  }

  private async send(request: Request): Promise<{ status: number; text: string }> {
    if (!this.deliver) throw new Error('the test Twilio does not reach the server yet');
    const answer = await this.deliver(request);
    return { status: answer.status, text: await answer.text() };
  }

  async fetchMedia(url: string): Promise<{ contentType: string; bytes: Buffer }> {
    if (!this.deliver) throw new Error('the test Twilio does not reach the server yet');
    const answer = await this.deliver(new Request(url));
    if (!answer.ok) throw new Error(`${url} answered ${answer.status}`);
    return { contentType: answer.headers.get('content-type') ?? '', bytes: Buffer.from(await answer.arrayBuffer()) };
  }
}
