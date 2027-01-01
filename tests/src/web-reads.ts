// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { execFileSync } from 'node:child_process';
import { workspaceRoot } from '@mados/db';
import { typeText } from '@mados/tools';

interface WebTool {
  name: string;
  title: string;
  method: 'GET' | 'POST';
  undoable: boolean;
  changedBack: boolean;
  input: Record<string, unknown>;
  output: Record<string, unknown>;
}

export function webCatalogue(): WebTool[] {
  const server = process.env['MADOS_RUST_SERVER_BIN'];
  const args = server ? [] : ['run', '--quiet', '--locked', '-p', 'madops-server', '--features', 'harness', '--target-dir', 'target/harness', '--'];
  const text = execFileSync(server ?? 'cargo', [...args, 'catalogue'], { cwd: workspaceRoot(), encoding: 'utf8', maxBuffer: 128 * 1024 * 1024 });
  return text.trim().split('\n').map((line) => JSON.parse(line) as WebTool);
}

export const WEB_READS_FILE = 'apps/web/src/api/reads.generated.ts';

export const WEB_TOOLS_FILE = 'apps/web/src/api/tools.generated.ts';

export function webToolsFile(tools: readonly WebTool[]): string {
  const sorted = [...tools].sort((a, b) => a.name.localeCompare(b.name));
  return [
    '// Copyright (c) 2026 Hachly Limited and contributors',
    '// SPDX-License-Identifier: AGPL-3.0-only',
    '// Additional terms: see LICENSE-EXCEPTION.md and NOTICE',
    '',
    '// Generated from the Rust tool registry by `pnpm web:reads`. Do not edit.',
    '',
    'export interface Tools {',
    ...sorted.flatMap((tool) => [`  ${JSON.stringify(tool.name)}: {`, `    input: ${typeText(tool.input, 4, { optionalUndefined: true })};`, `    output: ${typeText(tool.output, 4)};`, '  };']),
    '}',
    '',
    'export type ToolName = keyof Tools;',
    "export type ToolInput<N extends ToolName> = Tools[N]['input'];",
    "export type ToolOutput<N extends ToolName> = Tools[N]['output'];",
    '',
    'export const TOOL_TITLES: Readonly<Record<string, string>> = {',
    ...sorted.map((tool) => `  ${JSON.stringify(tool.name)}: ${JSON.stringify(tool.title)},`),
    '};',
    '',
  ].join('\n');
}

export function webReadsFile(tools: readonly WebTool[]): string {
  const reads = tools.filter((tool) => tool.method === 'GET').map((tool) => tool.name).sort();
  return [
    '// Copyright (c) 2026 Hachly Limited and contributors',
    '// SPDX-License-Identifier: AGPL-3.0-only',
    '// Additional terms: see LICENSE-EXCEPTION.md and NOTICE',
    '',
    '// Generated from the Rust tool registry by `pnpm web:reads`. Do not edit.',
    '',
    'export const READ_TOOLS: ReadonlySet<string> = new Set([',
    ...reads.map((name) => `  '${name}',`),
    ']);',
    '',
    'export const UNDOABLE_TOOLS: ReadonlySet<string> = new Set([',
    ...tools
      .filter((tool) => tool.undoable)
      .map((tool) => tool.name)
      .sort()
      .map((name) => `  '${name}',`),
    ']);',
    '',
    'export const CHANGED_BACK_TOOLS: ReadonlySet<string> = new Set([',
    ...tools
      .filter((tool) => tool.changedBack)
      .map((tool) => tool.name)
      .sort()
      .map((name) => `  '${name}',`),
    ']);',
    '',
  ].join('\n');
}

function listed(text: string, list: 'READ_TOOLS' | 'UNDOABLE_TOOLS'): Set<string> {
  const start = text.indexOf(`export const ${list}`);
  if (start < 0) return new Set();
  const body = text.slice(start, text.indexOf(']);', start));
  return new Set([...body.matchAll(/^ {2}'([^']+)',$/gm)].map((m) => m[1] ?? ''));
}

export function webReadsDrift(tools: readonly WebTool[], text: string): { reads: { missing: string[]; extra: string[] }; undoable: { missing: string[]; extra: string[] }; same: boolean } {
  const want = webReadsFile(tools);
  const diff = (list: 'READ_TOOLS' | 'UNDOABLE_TOOLS') => {
    const has = listed(text, list);
    const should = listed(want, list);
    return { missing: [...should].filter((n) => !has.has(n)), extra: [...has].filter((n) => !should.has(n)) };
  };
  return { reads: diff('READ_TOOLS'), undoable: diff('UNDOABLE_TOOLS'), same: text === want };
}
