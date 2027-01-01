// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHmac, randomBytes } from 'node:crypto';
import type { SlackApi } from '@mados/integrations';
import type { WebhookSender } from './fakes-channels.ts';

export const SLACK_PROVIDER = 'slack';

const CHANNELS = ['#sales', '#alerts', '#general'];

export interface FakeSlack {
  approve(workspace: string): { code: string };
  cancel(): { error: string };
  post(workspace: string, channel: string, text: string, from?: string): Promise<{ status: number }>;
  readonly posted: { workspace: string; channel: string; text: string; link: string; button?: { label: string; url: string } }[];
  revoke(workspace: string): void;
  api: SlackApi;
  reset(): void;
}

export function createFakeSlack(sender: () => WebhookSender | null, now: () => number = Date.now): FakeSlack {
  const signingSecret = randomBytes(16).toString('hex');
  const codes = new Map<string, string>();
  const tokens = new Map<string, string>();
  const posted: FakeSlack['posted'] = [];
  let examples = 0;
  let events = 0;

  const api: SlackApi = {
    signingSecret,
    exchange(code) {
      const workspace = code === 'slack-code' ? `example-${++examples}` : codes.get(code);
      codes.delete(code);
      if (workspace === undefined) return Promise.resolve(null);
      const token = `xoxb-${randomBytes(12).toString('hex')}`;
      tokens.set(token, workspace);
      return Promise.resolve({ workspace, channels: [...CHANNELS], token });
    },
    post(token, channel, text, button) {
      const workspace = tokens.get(token);
      if (workspace === undefined) return Promise.resolve({ revoked: true as const });
      const link = `https://${workspace}.slack.test/archives/${channel.slice(1)}/p${now()}${posted.length}`;
      posted.push({ workspace, channel, text, link, ...(button ? { button } : {}) });
      return Promise.resolve({ link });
    },
    revoke(token) {
      tokens.delete(token);
      return Promise.resolve();
    },
  };

  return {
    api,
    posted,
    approve(workspace) {
      const code = `slack-${randomBytes(8).toString('hex')}`;
      codes.set(code, workspace);
      return { code };
    },
    cancel: () => ({ error: 'access_denied' }),
    async post(workspace, channel, text, from = 'U0SOMEONE') {
      const send = sender();
      if (!send) throw new Error('the harness delivers no Slack events: boot binds the fakes to the API');
      const body = JSON.stringify({
        type: 'event_callback',
        team_id: workspace,
        event_id: `Ev${now()}${++events}`,
        event_time: Math.floor(now() / 1000),
        event: { type: 'message', channel, user: from, text, ts: `${now() / 1000}` },
      });
      const timestamp = String(Math.floor(now() / 1000));
      const signature = `v0=${createHmac('sha256', signingSecret).update(`v0:${timestamp}:${body}`).digest('hex')}`;
      const { status } = await send(SLACK_PROVIDER, () => ({ body, headers: { 'content-type': 'application/json', 'x-slack-request-timestamp': timestamp, 'x-slack-signature': signature } }));
      return { status };
    },
    revoke(workspace) {
      for (const [token, of] of tokens) if (of === workspace) tokens.delete(token);
    },
    reset() {
      posted.length = 0;
    },
  };
}
