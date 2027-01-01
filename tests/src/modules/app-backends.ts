// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomBytes, randomUUID, scryptSync, timingSafeEqual } from 'node:crypto';
import { bridgeMethods } from '../rust-server.ts';
import { defineHarnessModule, type ObjectMakerContext } from './define.ts';
import { moduleTools } from '../rust-tools.ts';
import { hashable } from '../sign-in.ts';

function appUserPasswords() {
  const people = new Map<string, { subject: string; salt: Buffer; hash: Buffer }>();
  const key = (at: { accountId: string; organizationId: string }, email: string) => `${at.accountId}\n${at.organizationId}\n${email.trim().toLowerCase()}`;
  const hash = (password: string, salt: Buffer) => scryptSync(password, salt, 32);
  return {
    setPassword(at: { accountId: string; organizationId: string }, email: string, password: string) {
      const was = people.get(key(at, email));
      const salt = randomBytes(16);
      const subject = was?.subject ?? `app-user-${randomUUID()}`;
      people.set(key(at, email), { subject, salt, hash: hash(hashable(password), salt) });
      return Promise.resolve({ subject });
    },
    checkPassword(at: { accountId: string; organizationId: string }, email: string, password: string) {
      const person = people.get(key(at, email));
      if (!person) return Promise.resolve(null);
      return Promise.resolve(timingSafeEqual(person.hash, hash(password, person.salt)) ? person.subject : null);
    },
    endSessions() {
      return Promise.resolve();
    },
  };
}

async function backendProject({ call }: ObjectMakerContext): Promise<string> {
  const project = await call('sites.projects.create', { type: 'website', name: `Maker app ${randomUUID().slice(0, 8)}` });
  const projectId = String(project['id']);
  await call('sites.backend.tables.define', { projectId, tables: [{ name: 'requests', fields: [{ name: 'note', type: 'text' }], access: 'anyone' }] });
  await call('sites.backend.functions.deploy', { projectId, name: 'quote', source: 'async function main(input) { return { price: 40 + 10 * (input.hours ?? 1) }; }' });
  await call('sites.backend.functions.deploy', { projectId, name: 'quote', promote: true });
  await call('sites.projects.publish', { id: projectId });
  return projectId;
}

export default defineHarnessModule({
  name: 'app-backends',
  after: ['records', 'sites'],
  compose({ pools, rust }) {
    const passwords = appUserPasswords();
    bridgeMethods((route, handler) => rust.bridge(route, handler), 'fakes/app-backends/passwords', passwords, ['setPassword', 'checkPassword', 'endSessions']);
    const appUser = async (context: ObjectMakerContext): Promise<string> => {
      const made = context.made['projectId'];
      const projectId = typeof made === 'string' ? made : await backendProject(context);
      const id = randomUUID();
      await pools.migrator.query(
        `INSERT INTO app_backend_users (sub_account_id, account_id, id, project_id, email, status, confirmed_at)
         SELECT b.sub_account_id, b.account_id, $2, b.project_id, $3, 'active', now() FROM app_backends b WHERE b.project_id = $1`,
        [projectId, id, `maker.${id.slice(0, 8)}@example.com`],
      );
      return id;
    };
    return {
      tools: moduleTools('app-backends'),
      makers: {
        'sites.backend:project': backendProject,
        'sites.backend.users:user': appUser,
      },
    };
  },
});
