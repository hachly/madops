// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { SLACK_PROVIDER } from '../fakes-slack.ts';
import { bridged, bridgeMethods } from '../rust-server.ts';
import { defineHarnessModule } from './define.ts';
import { moduleTools } from '../rust-tools.ts';

export default defineHarnessModule({
  name: 'integrations',
  after: ['records'],
  compose({ fakes, rust, options }) {
    const slack = options.providers?.slack ?? fakes.slack.api;
    const prefix = 'fakes/integrations/slack';
    bridgeMethods((route, handler) => rust.bridge(route, handler), prefix, slack, ['exchange', 'post']);
    rust.bridge(`${prefix}/revoke`, bridged((token) => slack.revoke?.(String(token))));
    rust.bridge(`${prefix}/signingSecret`, bridged(() => slack.signingSecret));
    return { tools: moduleTools('integrations'), webhooks: { [SLACK_PROVIDER]: 'slack.events.receive' } };
  },
});
