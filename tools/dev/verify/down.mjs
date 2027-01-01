#!/usr/bin/env node
// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { rmSync } from 'node:fs';
import { repoRoot } from '../lib.mjs';
import { alive, envError, readState, verifyPaths } from './state.mjs';

const root = repoRoot(process.cwd());
const state = readState(root);
if (!state) {
  rmSync(verifyPaths(root).state, { force: true });
  console.log(JSON.stringify({ down: true, wasUp: false }));
  process.exit(0);
}
process.kill(state.pid, 'SIGTERM');
const deadline = Date.now() + 30_000;
while (alive(state.pid)) {
  if (Date.now() > deadline) envError(`verify:up (pid ${state.pid}) did not stop within 30 s`);
  await new Promise((resolve) => setTimeout(resolve, 200));
}
console.log(JSON.stringify({ down: true, wasUp: true, pid: state.pid, database: state.database }));
