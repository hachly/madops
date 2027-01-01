// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { fileURLToPath } from 'node:url';
import { ServerOptions, cli } from '@livekit/agents';
import { AGENT_NAME, configOf, startJoins } from './index.ts';

const command = process.argv[2];
if (command === 'start' || command === 'dev') {
  if (!process.env['GOOGLE_CLOUD_PROJECT']?.trim()) throw new Error('The voice worker needs GOOGLE_CLOUD_PROJECT for its voice models.');
  startJoins(configOf(process.env));
}

cli.runApp(
  new ServerOptions({
    agent: fileURLToPath(new URL('./call.ts', import.meta.url)),
    agentName: AGENT_NAME,
    port: Number(process.env['VOICE_AGENT_PORT'] ?? 8081),
    numIdleProcesses: 1,
  }),
);
