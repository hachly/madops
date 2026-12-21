// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { readFileSync } from 'node:fs';
import path from 'node:path';
import { workspaceRoot } from '@mados/db';
import { describe, expect, it } from 'vitest';
import { APP_ROUTES_FILE, appRoutes, appRoutesFile } from '../src/app-routes.ts';
import { WEB_READS_FILE, WEB_TOOLS_FILE, webCatalogue, webReadsDrift, webReadsFile, webToolsFile } from '../src/web-reads.ts';

const tools = webCatalogue();

describe("the web app's generated lists of tools", () => {
  it('hold every read tool and only those, and every undoable tool and only those, as the registry has them (pnpm web:reads)', () => {
    const text = readFileSync(path.join(workspaceRoot(), WEB_READS_FILE), 'utf8');
    const drift = webReadsDrift(tools, text);
    const off = drift.reads.missing.length + drift.reads.extra.length + drift.undoable.missing.length + drift.undoable.extra.length > 0;
    if (!drift.same) console.log(`WEB-READS-BEGIN\n${webReadsFile(tools)}WEB-READS-END`);
    expect(
      off ? drift : null,
      `${WEB_READS_FILE} differs from the tool registry: run pnpm web:reads (reads missing ${drift.reads.missing.join(', ') || 'none'}; listed but not reads ${drift.reads.extra.join(', ') || 'none'}; undoable missing ${drift.undoable.missing.join(', ') || 'none'}; listed but not undoable ${drift.undoable.extra.join(', ') || 'none'})`,
    ).toBeNull();
    expect(drift.same, `${WEB_READS_FILE} differs from the Rust tool registry: run pnpm web:reads`).toBe(true);
  });

  it("type every tool's input and answer from its own schemas, as the registry has them (pnpm web:reads)", () => {
    const text = readFileSync(path.join(workspaceRoot(), WEB_TOOLS_FILE), 'utf8');
    expect(text === webToolsFile(tools), `${WEB_TOOLS_FILE} differs from the tool registry's schemas: run pnpm web:reads`).toBe(true);
  });

  it("list every page of the web app as its route tree has them, which the server's links are checked against (pnpm web:reads)", () => {
    const routes = appRoutes(workspaceRoot());
    const text = readFileSync(path.join(workspaceRoot(), APP_ROUTES_FILE), 'utf8');
    for (const page of ['/agency/wallet', '/s/$subAccountId/wallet', '/s/$subAccountId/settings/channels', '/agency/settings/relay', '/sign-in', '/invoices/$token']) expect(routes, page).toContain(page);
    expect(routes).not.toContain('/s/$subAccountId/$module');
    expect(text === appRoutesFile(routes), `${APP_ROUTES_FILE} differs from the web app's routes: run pnpm web:reads`).toBe(true);
  });
});
