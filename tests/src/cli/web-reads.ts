// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { workspaceRoot } from '@mados/db';
import { APP_ROUTES_FILE, appRoutes, appRoutesFile } from '../app-routes.ts';
import { WEB_READS_FILE, WEB_TOOLS_FILE, webCatalogue, webReadsFile, webToolsFile } from '../web-reads.ts';

const tools = webCatalogue();
const checking = process.argv.includes('--check');
const routes = appRoutes(workspaceRoot());
const catalogue = `${tools.length} Rust tools (${tools.filter((t) => t.method === 'GET').length} reads, ${tools.filter((t) => t.undoable).length} undoable)`;
for (const [name, body, source] of [
  [WEB_READS_FILE, webReadsFile(tools), catalogue],
  [WEB_TOOLS_FILE, webToolsFile(tools), catalogue],
  [APP_ROUTES_FILE, appRoutesFile(routes), `${routes.length} web routes`],
] as const) {
  const file = path.join(workspaceRoot(), name);
  const same = existsSync(file) && readFileSync(file, 'utf8') === body;
  if (!same && checking) {
    console.error(`ERROR web catalogue ${name} differs from ${source}. Run pnpm web:reads`);
    process.exitCode = 1;
    continue;
  }
  if (!same) writeFileSync(file, body);
  console.log(`${same ? 'Checked' : 'Wrote'} ${name} from ${source}.`);
}
