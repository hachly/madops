// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHmac, randomBytes } from 'node:crypto';
import type { FakeHttp, HttpAnswer } from './fakes-http.ts';

export const ASANA_ENV = { MADOS_ASANA_CLIENT_ID: 'asana-client', MADOS_ASANA_CLIENT_SECRET: 'asana-client-secret' };

type Lost = 'before' | 'after';
interface Project {
  gid: string;
  workspace: string;
  team: string;
  name: string;
  date: string | null;
  template: string | null;
  createdAt: number;
}
interface Task {
  gid: string;
  project: string;
  name: string;
  notes: string | null;
  due_on: string | null;
  assignee: string | null;
  external: string | null;
  completedAt: string | null;
}
interface Hook {
  gid: string;
  project: string;
  target: string;
  secret: string;
}

interface Asked {
  name: string;
  team?: string;
  requested_dates?: { gid: string; value: string }[];
  projects: [string];
  notes?: string;
  due_on?: string;
  assignee?: string;
  external?: { gid: string };
  resource: string;
  target: string;
}

export const WORKSPACES = [
  { gid: '1201', name: 'Harbor Studio' },
  { gid: '1202', name: 'Birch Works' },
];
export const TEAMS = [
  { gid: '3101', name: 'Delivery', workspace: '1201' },
  { gid: '3102', name: 'Design', workspace: '1201' },
  { gid: '3201', name: 'Birch team', workspace: '1202' },
];
export const TEMPLATES = [
  { gid: '4101', name: 'Client onboarding', team: '3101', dates: ['1'] },
  { gid: '4102', name: 'Rebrand', team: '3102', dates: [] },
  { gid: '4201', name: 'Birch project', team: '3201', dates: ['2'] },
];

export type FakeAsana = ReturnType<typeof createFakeAsana>;

export function createFakeAsana(http: FakeHttp, now: () => number) {
  let next = 9_000_000_000_000_000;
  const gid = () => String(++next);
  const codes = new Map<string, string>();
  const approvals = new Map<string, string>();
  const access = new Map<string, { person: string; until: number }>();
  const seeded = (): Project[] => [
    { gid: '5101', workspace: '1201', team: '3101', name: 'Website build', date: null, template: null, createdAt: 0 },
    { gid: '5102', workspace: '1201', team: '3101', name: 'Internal', date: null, template: null, createdAt: 0 },
    { gid: '5201', workspace: '1202', team: '3201', name: 'Birch launch', date: null, template: null, createdAt: 0 },
  ];
  const projects = seeded();
  const jobs = new Map<string, { project: Project | null; polls: number }>();
  const tasks: Task[] = [];
  const hooks: Hook[] = [];
  const handshakes: { target: string; secret: string }[] = [];
  const revoked: string[] = [];
  let losing: Lost | null = null;
  let failingJob: string | null = null;
  let refusing = false;
  const left = new Set<string>();
  let building = 1;
  let reach: ((request: Request) => Response | Promise<Response>) | null = null;

  const issue = (person: string) => {
    const token = `acc-${randomBytes(12).toString('hex')}`;
    access.set(token, { person, until: now() + 3600 * 1000 });
    return token;
  };
  const data = (value: unknown, status = 200): HttpAnswer => ({ status, body: { data: value } });
  const refuse = (status: number, message: string): HttpAnswer => ({ status, body: { errors: [{ message, help: 'https://developers.asana.com' }] } });
  const link = (project: string, task?: string) => `https://app.asana.com/0/${project}/${task ?? 'list'}`;
  const about = (project: Project) => ({
    gid: project.gid,
    name: project.name,
    created_at: new Date(project.createdAt).toISOString(),
    permalink_url: link(project.gid),
    created_from_template: project.template === null ? null : { gid: project.template },
    team: { gid: project.team, name: TEAMS.find((team) => team.gid === project.team)?.name },
  });
  const said = (task: Task) => ({
    gid: task.gid,
    name: task.name,
    completed: task.completedAt !== null,
    completed_at: task.completedAt,
    permalink_url: link(task.project, task.gid),
    memberships: [{ project: { gid: task.project } }],
  });

  const oauth = async (path: string, request: Request): Promise<HttpAnswer> => {
    const form = new URLSearchParams(await request.text());
    if (form.get('client_id') !== ASANA_ENV.MADOS_ASANA_CLIENT_ID || form.get('client_secret') !== ASANA_ENV.MADOS_ASANA_CLIENT_SECRET) return { status: 401, body: { error: 'invalid_client' } };
    if (path === '/-/oauth_revoke') {
      if (refusing) return { status: 500, body: {} };
      const person = approvals.get(form.get('token') ?? '');
      if (person !== undefined) {
        revoked.push(person);
        for (const [refresh, whose] of approvals) if (whose === person) approvals.delete(refresh);
        for (const [token, held] of access) if (held.person === person) access.delete(token);
      }
      return { status: 200, body: {} };
    }
    if (form.get('grant_type') === 'authorization_code') {
      const person = codes.get(form.get('code') ?? '');
      codes.delete(form.get('code') ?? '');
      if (person === undefined) return { status: 400, body: { error: 'invalid_grant' } };
      const refresh = `ref-${randomBytes(12).toString('hex')}`;
      approvals.set(refresh, person);
      return { status: 200, body: { access_token: issue(person), refresh_token: refresh, expires_in: 3600, token_type: 'bearer', data: { id: 1, gid: person, name: person, email: 'person@example.com' } } };
    }
    const person = approvals.get(form.get('refresh_token') ?? '');
    if (person === undefined) return { status: 400, body: { error: 'invalid_grant' } };
    return { status: 200, body: { access_token: issue(person), expires_in: 3600, token_type: 'bearer' } };
  };

  const shake = async (target: string, secret: string): Promise<boolean> => {
    const answer = await deliver(target, '', { 'x-hook-secret': secret });
    return answer.status < 300 && answer.headers.get('x-hook-secret') === secret;
  };
  const deliver = async (target: string, body: string, headers: Record<string, string>): Promise<Response> => {
    const url = new URL(target);
    if (!reach) throw new Error('Asana cannot deliver: boot binds its fake to the API');
    return reach(new Request(url, { method: 'POST', ...(body === '' ? {} : { body }), headers: { 'content-type': 'application/json', ...headers } }));
  };

  const answer = async (request: Request): Promise<HttpAnswer> => {
    const url = new URL(request.url);
    if (url.pathname.startsWith('/-/')) return oauth(url.pathname, request);
    const held = access.get(request.headers.get('authorization')?.replace('Bearer ', '') ?? '');
    if (!held || held.until <= now()) return refuse(401, 'Not Authorized');
    const mine = (held.person === 'birch' ? ['1202'] : held.person === 'acme' ? ['1201'] : ['1201', '1202']).filter((one) => !left.has(one));
    const path = url.pathname.replace('/api/1.0', '');
    const [, kind, id, more] = path.split('/');
    const workspace = url.searchParams.get('workspace') ?? id ?? '';
    const asked = (request.method === 'POST' ? ((await request.json()) as { data: Asked }).data : {}) as Asked;
    const reached = (gidOf: string) => projects.find((project) => project.gid === gidOf && mine.includes(project.workspace));
    if (path === '/users/me') return data({ gid: held.person, workspaces: WORKSPACES.filter((one) => mine.includes(one.gid)) });
    if (kind === 'workspaces' && more === 'teams') return mine.includes(workspace) ? data(TEAMS.filter((team) => team.workspace === workspace)) : refuse(403, 'Forbidden');
    if (kind === 'project_templates' && id === undefined) {
      return data(TEMPLATES.filter((one) => TEAMS.find((team) => team.gid === one.team)?.workspace === workspace && mine.includes(workspace)).map((one) => ({ gid: one.gid, name: one.name, team: TEAMS.find((team) => team.gid === one.team) })));
    }
    if (kind === 'project_templates') {
      const template = TEMPLATES.find((one) => one.gid === id);
      const team = TEAMS.find((one) => one.gid === (asked.team ?? template?.team));
      if (!template || !team || !mine.includes(team.workspace)) return refuse(404, 'project_template: Unknown object');
      if (more === undefined) return data({ gid: template.gid, team: { gid: template.team }, requested_dates: template.dates.map((date) => ({ gid: date })) });
      if (losing === 'before') {
        losing = null;
        return { timeout: true };
      }
      const dates = asked.requested_dates ?? [];
      if (dates.some((date) => !template.dates.includes(date.gid))) return refuse(400, 'requested_dates: Unknown date');
      const job = gid();
      const built = failingJob === null;
      const project: Project = { gid: gid(), workspace: team.workspace, team: team.gid, name: asked.name, date: dates[0]?.value ?? null, template: template.gid, createdAt: now() };
      if (built) projects.push(project);
      jobs.set(job, { project: built ? project : null, polls: 0 });
      if (losing === 'after') {
        losing = null;
        return { timeout: true };
      }
      return data({ gid: job, resource_type: 'job', status: 'in_progress', new_project: built ? { gid: project.gid, name: project.name } : null }, 201);
    }
    if (kind === 'jobs') {
      const job = jobs.get(id ?? '');
      if (!job) return refuse(404, 'job: Unknown object');
      if (++job.polls <= building) return data({ gid: id, status: 'in_progress' });
      return data(job.project ? { gid: id, status: 'succeeded', new_project: { gid: job.project.gid, name: job.project.name, permalink_url: link(job.project.gid) } } : { gid: id, status: 'failed', error: { message: failingJob } });
    }
    if (kind === 'teams') return data(projects.filter((project) => project.team === id).map(about));
    if (path === '/projects') return data(projects.filter((project) => project.workspace === workspace && mine.includes(workspace)).map(about));
    if (path === '/tasks') {
      if (!reached(asked.projects[0])) return refuse(403, 'Forbidden');
      if (Object.values(asked).includes(null)) return refuse(400, 'Null is not a valid value');
      if (asked.assignee != null && !asked.assignee.endsWith('@example.com')) return refuse(400, 'assignee: Not a user in Organization');
      const task: Task = { gid: gid(), project: asked.projects[0], name: asked.name, notes: asked.notes ?? null, due_on: asked.due_on ?? null, assignee: asked.assignee ?? null, external: asked.external?.gid ?? null, completedAt: null };
      tasks.push(task);
      if (losing === 'after') {
        losing = null;
        return { timeout: true };
      }
      return data(said(task), 201);
    }
    if (kind === 'tasks') {
      const task = tasks.find((one) => one.gid === id || `external:${one.external}` === id);
      return task ? data(said(task)) : refuse(404, 'task: Unknown object');
    }
    if (kind === 'webhooks' && id === undefined) {
      if (!reached(asked.resource)) return refuse(403, 'Forbidden');
      const secret = randomBytes(16).toString('hex');
      if (!(await shake(asked.target, secret))) return refuse(400, 'The remote server did not respond with the handshake secret.');
      handshakes.push({ target: asked.target, secret });
      const hook = { gid: gid(), project: asked.resource, target: asked.target, secret };
      hooks.push(hook);
      return { status: 201, body: { data: { gid: hook.gid, active: true, target: hook.target }, 'X-Hook-Secret': secret } };
    }
    if (kind === 'webhooks') {
      const hook = hooks.find((one) => one.gid === id);
      if (!hook) return refuse(404, 'webhook: Unknown object');
      if (request.method === 'DELETE') hooks.splice(hooks.indexOf(hook), 1);
      return data(request.method === 'DELETE' ? {} : { gid: hook.gid, active: true });
    }
    return refuse(404, 'No matching route');
  };
  const serve = () => http.serve('app.asana.com', answer);
  serve();

  const sign = (secret: string, body: string) => createHmac('sha256', secret).update(body).digest('hex');
  return {
    projects,
    tasks,
    hooks,
    handshakes,
    revoked,
    deliver,
    sign,
    approve(person: string): string {
      const code = `code-${randomBytes(8).toString('hex')}`;
      codes.set(code, person);
      return code;
    },
    addTask(project: string, name: string): Task {
      const task: Task = { gid: gid(), project, name, notes: null, due_on: null, assignee: null, external: null, completedAt: null };
      tasks.push(task);
      return task;
    },
    complete(task: Task) {
      task.completedAt = new Date(now()).toISOString();
      return task;
    },
    event: (task: Task) => ({ user: null, action: 'changed', resource: { gid: task.gid, resource_type: 'task', resource_subtype: 'default_task' }, parent: null, change: { field: 'completed', action: 'changed' } }),
    async tell(hook: Hook, events: object[], secret = hook.secret): Promise<Response> {
      const body = JSON.stringify({ events });
      return deliver(hook.target, body, { 'x-hook-signature': sign(secret, body) });
    },
    lose(when: Lost) {
      losing = when;
    },
    refuseRevoking(on: boolean) {
      refusing = on;
    },
    leave(workspace: string) {
      left.add(workspace);
    },
    comeBack() {
      left.clear();
    },
    buildFor(polls: number) {
      building = polls;
    },
    removeProject(gidOf: string): () => void {
      const removed = projects.splice(projects.findIndex((one) => one.gid === gidOf), 1);
      hooks.splice(0, hooks.length, ...hooks.filter((hook) => hook.project !== gidOf));
      return () => void projects.push(...removed);
    },
    failJobs(why: string | null) {
      failingJob = why;
    },
    reaches(fetch: typeof reach) {
      reach = fetch;
    },
    reset() {
      for (const held of [codes, approvals, access, jobs, left]) held.clear();
      projects.splice(0, projects.length, ...seeded());
      for (const held of [tasks, hooks, handshakes, revoked]) held.length = 0;
      [losing, failingJob, refusing, building] = [null, null, false, 1];
      serve();
    },
    takeBack(person: string) {
      for (const [refresh, whose] of approvals) if (whose === person) approvals.delete(refresh);
      for (const [token, held] of access) if (held.person === person) access.delete(token);
    },
  };
}
