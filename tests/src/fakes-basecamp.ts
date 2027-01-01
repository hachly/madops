// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomBytes } from 'node:crypto';
import type { FakeHttp, HttpAnswer } from './fakes-http.ts';

export const BASECAMP_ENV = { MADOS_BASECAMP_CLIENT_ID: 'basecamp-client', MADOS_BASECAMP_CLIENT_SECRET: 'basecamp-client-secret', MADOS_BASECAMP_CONTACT: 'https://example.com/contact' };

const HOUR = 3_600_000;
const TWO_WEEKS = 1_209_600;
const PAGE = 2;
type Lost = 'before' | 'after';
interface Project {
  id: number;
  account: number;
  name: string;
  description: string | null;
  start_date: string | null;
  template: number | null;
  status: 'active' | 'archived';
  createdAt: number;
}
interface Todo {
  id: number;
  list: number;
  content: string;
  description: string | null;
  due_on: string | null;
  completed: boolean;
  createdAt: number;
}

export const ACCOUNTS = [
  { id: 701, name: 'Harbor Studio' },
  { id: 702, name: 'Birch Works' },
];
export const TEMPLATES = [
  { id: 8101, name: 'Client onboarding', account: 701 },
  { id: 8102, name: 'Rebrand', account: 701 },
  { id: 8103, name: 'Audit', account: 701 },
  { id: 8201, name: 'Birch project', account: 702 },
];
export const LISTS = [
  { id: 6101, title: 'First week', project: 9101 },
  { id: 6102, title: 'Later', project: 9101 },
  { id: 6103, title: 'Office', project: 9102 },
  { id: 6201, title: 'Birch list', project: 9201 },
];

export type FakeBasecamp = ReturnType<typeof createFakeBasecamp>;

export function createFakeBasecamp(http: FakeHttp, now: () => number) {
  let next = 20_000;
  const codes = new Map<string, string>();
  const approvals = new Map<string, string>();
  const access = new Map<string, { person: string; until: number }>();
  const seeded = (): Project[] => [
    { id: 9101, account: 701, name: 'Website build', description: null, start_date: null, template: null, status: 'active', createdAt: 0 },
    { id: 9102, account: 701, name: 'Internal', description: null, start_date: null, template: null, status: 'active', createdAt: 0 },
    { id: 9201, account: 702, name: 'Birch launch', description: null, start_date: null, template: null, status: 'active', createdAt: 0 },
  ];
  const projects = seeded();
  const todos: Todo[] = [];
  const constructions = new Map<number, { project: Project; polls: number }>();
  const kept = new Map<string, { at: number; request: string; answer: HttpAnswer }>();
  const agents = new Set<string | null>();
  let losing: Lost | null = null;
  let keepsKeys = true;
  let full = false;
  let closed: number | null = null;
  let forgotten = false;
  let refusing: HttpAnswer | null = null;

  const issue = (person: string) => {
    const token = `acc-${randomBytes(12).toString('hex')}`;
    access.set(token, { person, until: now() + TWO_WEEKS * 1000 });
    return token;
  };
  const accountsOf = (person: string) => (person === 'birch' ? [702] : person === 'acme' ? [701] : [701, 702]);
  const link = (account: number, path: string) => `https://3.basecamp.com/${account}/${path}`;
  const about = (project: Project) => ({
    id: project.id,
    status: project.status,
    name: project.name,
    description: project.description,
    created_at: new Date(project.createdAt).toISOString(),
    app_url: link(project.account, `projects/${project.id}`),
    dock: [
      { id: project.id + 50_000, name: 'message_board', enabled: true },
      { id: project.id + 60_000, name: 'todoset', enabled: true },
      { id: project.id + 70_000, name: 'todoset', enabled: false },
    ],
  });
  const projectOf = (list: number) => projects.find((one) => one.id === LISTS.find((other) => other.id === list)?.project);
  const said = (todo: Todo) => ({
    id: todo.id,
    content: todo.content,
    completed: todo.completed,
    due_on: todo.due_on,
    created_at: new Date(todo.createdAt).toISOString(),
    app_url: link(projectOf(todo.list)?.account ?? 0, `buckets/${projectOf(todo.list)?.id}/todos/${todo.id}`),
  });

  const launchpad = async (request: Request): Promise<HttpAnswer> => {
    const agent = request.headers.get('user-agent');
    agents.add(agent);
    if (!agent?.includes('(')) return { status: 400, body: { error: 'Please set a User-Agent' } };
    const url = new URL(request.url);
    if (url.pathname === '/authorization.json') {
      const held = access.get(request.headers.get('authorization')?.replace('Bearer ', '') ?? '');
      if (!held || held.until <= now()) return { status: 401, body: { error: 'OAuth token expired (old age)' } };
      const accounts = ACCOUNTS.filter((one) => accountsOf(held.person).includes(one.id)).map((one) => ({ product: 'bc3', ...one, href: `https://3.basecampapi.com/${one.id}` }));
      return { status: 200, body: { identity: { id: [...held.person].reduce((sum, letter) => sum * 31 + letter.charCodeAt(0), 7) }, accounts: [{ product: 'bcx', id: 1, name: 'An old one', href: 'https://basecamp.com/1/api/v1' }, ...accounts] } };
    }
    if (refusing) return refusing;
    const form = new URLSearchParams(await request.text());
    if (form.get('client_id') !== BASECAMP_ENV.MADOS_BASECAMP_CLIENT_ID || form.get('client_secret') !== BASECAMP_ENV.MADOS_BASECAMP_CLIENT_SECRET) return { status: 401, body: { error: 'invalid_client' } };
    const fresh = form.get('grant_type') === 'authorization_code';
    const person = fresh ? codes.get(form.get('code') ?? '') : approvals.get(form.get('refresh_token') ?? '');
    codes.delete(form.get('code') ?? '');
    if (person === undefined) return { status: 400, body: { error: fresh ? 'authorization_expired' : 'invalid_grant' } };
    const refresh = `ref-${randomBytes(12).toString('hex')}`;
    if (fresh) approvals.set(refresh, person);
    return { status: 200, body: { access_token: issue(person), token_type: 'Bearer', expires_in: TWO_WEEKS, refresh_token: fresh ? refresh : form.get('refresh_token') } };
  };

  const once = (person: string, path: string, request: Request, body: string, create: () => HttpAnswer): HttpAnswer => {
    if (losing === 'before') {
      losing = null;
      return { timeout: true };
    }
    const key = keepsKeys ? request.headers.get('idempotency-key') : null;
    const name = `${person} ${key}`;
    const earlier = key === null ? undefined : kept.get(name);
    if (earlier) {
      if (now() - earlier.at > HOUR) return { status: 410, body: { code: 'idempotency_key_expired' } };
      return earlier.request === `${path} ${body}` ? earlier.answer : { status: 422, body: { code: 'idempotency_key_reused' } };
    }
    const answer = create();
    if (key !== null) kept.set(name, { at: now(), request: `${path} ${body}`, answer });
    if (losing === 'after') {
      losing = null;
      return { timeout: true };
    }
    return answer;
  };

  const api = async (request: Request): Promise<HttpAnswer> => {
    const agent = request.headers.get('user-agent');
    agents.add(agent);
    if (!agent?.includes('(')) return { status: 400, body: { error: 'Please set a User-Agent' } };
    const held = access.get(request.headers.get('authorization')?.replace('Bearer ', '') ?? '');
    if (!held || held.until <= now()) return { status: 401, body: { error: 'OAuth token expired (old age)' } };
    const url = new URL(request.url);
    const [, accountId, kind, id, more, last] = url.pathname.replace(/\.json$/, '').split('/');
    const account = Number(accountId);
    const missing: HttpAnswer = { status: 404 };
    if (!accountsOf(held.person).includes(account)) return missing;
    if (account === closed) return { status: 404, headers: { reason: 'Account Inactive' } };
    const headers: Record<string, string> = keepsKeys ? { 'idempotency-key-honored': '?1' } : {};
    const paged = (rows: object[]): HttpAnswer => {
      const page = Number(url.searchParams.get('page') ?? 1);
      const next = new URL(url);
      next.searchParams.set('page', String(page + 1));
      const following = rows.length > page * PAGE ? { link: `<${next.href}>; rel="next"` } : {};
      return { status: 200, headers: { ...headers, ...following }, body: rows.slice((page - 1) * PAGE, page * PAGE) };
    };
    const body = request.method === 'POST' ? await request.text() : '';
    const here = projects.filter((one) => one.account === account);
    const template = TEMPLATES.find((one) => one.id === Number(id) && one.account === account);
    if (kind === 'templates' && id === undefined) return paged(TEMPLATES.filter((one) => one.account === account).map((one) => ({ id: one.id, status: 'active', name: one.name })));
    if (kind === 'templates' && more === undefined) return template ? { status: 200, headers, body: { id: template.id, name: template.name } } : missing;
    if (kind === 'templates' && last === undefined) {
      if (!template) return missing;
      if (full) return { status: 507, body: { error: 'The project limit for this account has been reached.' } };
      const { project } = JSON.parse(body) as { project: { name: string; description?: string; start_date?: string } };
      return once(held.person, url.pathname, request, body, () => {
        const made: Project = { id: ++next, account, name: project.name, description: project.description ?? null, start_date: project.start_date ?? null, template: template.id, status: 'active', createdAt: now() };
        projects.push(made);
        constructions.set(++next, { project: made, polls: 0 });
        return { status: 201, headers, body: { id: next, status: 'pending', url: `${url.origin}${url.pathname}/${next}.json` } };
      });
    }
    if (kind === 'templates') {
      const construction = constructions.get(Number(last));
      if (!construction || forgotten) return missing;
      return { status: 200, headers, body: ++construction.polls < 2 ? { id: Number(last), status: 'pending' } : { id: Number(last), status: 'completed', project: about(construction.project) } };
    }
    if (kind === 'projects' && id === undefined) return paged(here.filter((one) => one.status === (url.searchParams.get('status') ?? 'active')).reverse().map(about));
    if (kind === 'projects') {
      const project = here.find((one) => one.id === Number(id));
      return project ? { status: 200, headers, body: about(project) } : missing;
    }
    if (kind === 'todosets') return paged(LISTS.filter((one) => one.project === Number(id) - 60_000).map((one) => ({ id: one.id, title: one.title, name: one.title })));
    const project = projectOf(Number(id));
    if (kind !== 'todolists' || project?.account !== account) return missing;
    if (more === undefined) return { status: 200, headers, body: { id: Number(id), title: 'A list', bucket: { id: project.id, name: project.name, type: 'Project' } } };
    if (request.method === 'GET') return paged(url.searchParams.has('status') ? [] : todos.filter((one) => one.list === Number(id) && one.completed === (url.searchParams.get('completed') === 'true')).map(said));
    const asked = JSON.parse(body) as { content: string; description?: string; due_on?: string };
    return once(held.person, url.pathname, request, body, () => {
      const todo: Todo = { id: ++next, list: Number(id), content: asked.content, description: asked.description ?? null, due_on: asked.due_on ?? null, completed: false, createdAt: now() };
      todos.push(todo);
      return { status: 201, headers, body: said(todo) };
    });
  };
  const serve = () => {
    http.serve('launchpad.37signals.com', launchpad);
    http.serve('3.basecampapi.com', api);
  };
  serve();

  return {
    projects,
    todos,
    agents,
    approve(person: string): string {
      const code = `code-${randomBytes(8).toString('hex')}`;
      codes.set(code, person);
      return code;
    },
    lose(when: Lost) {
      losing = when;
    },
    keepKeys(on: boolean) {
      keepsKeys = on;
    },
    fill(on: boolean) {
      full = on;
    },
    close(account: number | null) {
      closed = account;
    },
    forgetBuilding(on: boolean) {
      forgotten = on;
    },
    refuseTokens(answer: HttpAnswer | null) {
      refusing = answer;
    },
    reset() {
      for (const held of [codes, approvals, access, constructions, kept, agents]) held.clear();
      projects.splice(0, projects.length, ...seeded());
      todos.length = 0;
      [losing, keepsKeys, full, closed, forgotten, refusing] = [null, true, false, null, false, null];
      serve();
    },
    takeBack(person: string) {
      for (const [refresh, whose] of approvals) if (whose === person) approvals.delete(refresh);
      for (const [token, held] of access) if (held.person === person) access.delete(token);
    },
  };
}
