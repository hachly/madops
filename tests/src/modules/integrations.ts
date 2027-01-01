// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { discordOf } from '../fakes-discord.ts';
import { SLACK_PROVIDER } from '../fakes-slack.ts';
import { bridged, bridgeMethods } from '../rust-server.ts';
import { defineHarnessModule, type ExampleFill, type ObjectMakerContext } from './define.ts';
import { moduleTools } from '../rust-tools.ts';

const CHOSEN = {
  asana: { workspace: '1201', templates: ['4101'], projects: ['5101'], teams: [] },
  basecamp: { workspace: '701', templates: ['8101'], projects: ['9101'] },
};
type App = keyof typeof CHOSEN;

const approved = (app: App): ExampleFill => async ({ call, fakes }) => ({ code: fakes[app].approve('both'), state: (await call(`${app}.connections.approval`, {}))['state'] });

const connecting = (app: App) => {
  let last: Promise<unknown> = Promise.resolve();
  const connect = async (context: ObjectMakerContext) => {
    const connected = await context.call(`${app}.connections.create`, await approved(app)({ ...context, input: {} }));
    await context.call(`${app}.connections.update`, { id: connected['id'], ...CHOSEN[app] });
    return String(connected['id']);
  };
  return (context: ObjectMakerContext) => {
    const made = last.then(() => connect(context));
    last = made.catch(() => undefined);
    return made;
  };
};

export default defineHarnessModule({
  name: 'integrations',
  after: ['records'],
  compose({ fakes, rust, options, harness }) {
    const slack = options.providers?.slack ?? fakes.slack.api;
    const prefix = 'fakes/integrations/slack';
    bridgeMethods((route, handler) => rust.bridge(route, handler), prefix, slack, ['exchange', 'post']);
    rust.bridge(`${prefix}/revoke`, bridged((token) => slack.revoke?.(String(token))));
    rust.bridge(`${prefix}/signingSecret`, bridged(() => slack.signingSecret));
    fakes.asana.reaches((request) => harness().api.fetch(request));
    const discordCode = async (call: ObjectMakerContext['call']) => {
      const discord = discordOf(harness());
      const { state } = await call('discord.connections.approval', {});
      return { code: discord.approve(discord.guild('Harbor HQ')), state };
    };
    const linear = options.env?.['MADOS_LINEAR_CLIENT_ID'] !== undefined;
    const discord = options.env?.['MADOS_DISCORD_CLIENT_ID'] !== undefined;
    const sentry = options.env?.['MADOS_SENTRY_CLIENT_ID'] !== undefined;
    const notion = options.env?.['MADOS_NOTION_CLIENT_ID'] !== undefined;
    const sentryCode = () => `${randomUUID()}.sentry-code`;
    return {
      tools: moduleTools('integrations'),
      webhooks: { [SLACK_PROVIDER]: 'slack.events.receive' },
      exampleFills: {
        'asana.connections.create': approved('asana'),
        'asana.connections.update': () => Promise.resolve(CHOSEN.asana),
        'asana.projects.create': () => Promise.resolve({ template: 'Client onboarding' }),
        'asana.tasks.create': () => Promise.resolve({ project: 'Website build' }),
        'basecamp.connections.create': approved('basecamp'),
        'basecamp.connections.update': () => Promise.resolve(CHOSEN.basecamp),
        'basecamp.projects.create': () => Promise.resolve({ template: 'Client onboarding' }),
        'basecamp.todos.create': () => Promise.resolve({ project: 'Website build', list: '6101' }),
        'basecamp.lists.list': () => Promise.resolve({ project: 'Website build' }),
        ...(linear ? { 'linear.connections.create': async ({ call }) => ({ state: (await call('linear.connections.approval', {}))['state'] }) } : {}),
        ...(discord
          ? {
              'discord.connections.create': ({ call }) => discordCode(call),
              'discord.messages.post': async ({ call }) => ({ button: (await call('contacts.create', { firstName: 'Signed up' }))['id'] }),
            }
          : {}),
        ...(notion ? { 'notion.connections.create': async ({ call }) => ({ state: (await call('notion.connections.approval', {}))['state'] }) } : {}),
        ...(sentry ? { 'sentry.connections.create': async ({ call }) => ({ code: sentryCode(), state: (await call('sentry.connections.approval', {}))['state'] }) } : {}),
        ...(sentry ? { 'sentry.projects.match': async ({ call }) => ({ projects: [{ project: 'northwind-web', companyId: (await call('companies.create', { name: 'Northwind' }))['id'] }] }) } : {}),
      },
      makers: {
        'asana:connection': connecting('asana'),
        'basecamp:connection': connecting('basecamp'),
        ...(linear
          ? {
              'linear:connection': async ({ call }) => {
                const { state } = await call('linear.connections.approval', {});
                return String((await call('linear.connections.create', { code: 'linear-code', state, teams: ['Engineering'] }))['id']);
              },
            }
          : {}),
        ...(discord ? { 'discord:connection': async ({ call }) => String((await call('discord.connections.create', { ...(await discordCode(call)), channels: ['#alerts'] }))['id']) } : {}),
        ...(notion
          ? {
              'notion:connection': async ({ call }) => {
                const { state } = await call('notion.connections.approval', {});
                return String((await call('notion.connections.create', { code: 'notion-code', state }))['id']);
              },
            }
          : {}),
        ...(sentry
          ? {
              'sentry:connection': async ({ call }) => {
                const { state } = await call('sentry.connections.approval', {});
                return String((await call('sentry.connections.create', { code: sentryCode(), state }))['id']);
              },
            }
          : {}),
      },
    };
  },
});
