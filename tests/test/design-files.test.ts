// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { spawnSync } from 'node:child_process';
import { cpSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';

const ROOT = path.resolve(import.meta.dirname, '..', '..');

let fixture = '';

function write(rel: string, text: string) {
  mkdirSync(path.dirname(path.join(fixture, rel)), { recursive: true });
  writeFileSync(path.join(fixture, rel), text);
}

function pkg(dir: string, name: string, deps: string[] = []) {
  write(
    `${dir}/package.json`,
    JSON.stringify({ name, type: 'module', dependencies: Object.fromEntries(deps.map((d) => [d, 'workspace:*'])) }),
  );
  const up = dir.split('/').map(() => '..').join('/');
  write(
    `${dir}/tsconfig.json`,
    JSON.stringify({ extends: `${up}/tsconfig.base.json`, compilerOptions: { lib: ['es2024', 'dom'], jsx: 'react-jsx' }, include: ['src'] }),
  );
}

function lint(dir: string): { status: number | null; lines: string[] } {
  const script = (JSON.parse(readFileSync(path.join(ROOT, dir, 'package.json'), 'utf8')) as { scripts: Record<string, string> }).scripts[
    'lint'
  ];
  if (!script) throw new Error(`${dir} has no lint script`);
  const r = spawnSync('sh', ['-c', script], {
    cwd: path.join(fixture, dir),
    encoding: 'utf8',
    env: { ...process.env, PATH: `${path.join(fixture, 'node_modules', '.bin')}${path.delimiter}${process.env['PATH'] ?? ''}` },
    timeout: 120_000,
  });
  const lines = `${r.stdout}${r.stderr}`
    .split('\n')
    .filter((l) => /^LINT .* \((mados\/boundaries|design\/[a-z-]+)\)$/.test(l) || /^LINT .*:0 /.test(l));
  return { status: r.status, lines };
}

beforeAll(() => {
  fixture = realpathSync(mkdtempSync(path.join(tmpdir(), 'lint-command-')));
  writeFileSync(path.join(fixture, 'eslint.config.mjs'), readFileSync(path.join(ROOT, 'eslint.config.mjs'), 'utf8'));
  writeFileSync(path.join(fixture, 'tsconfig.base.json'), readFileSync(path.join(ROOT, 'tsconfig.base.json'), 'utf8'));
  write('package.json', JSON.stringify({ name: 'fixture', private: true, type: 'module' }));
  write('pnpm-workspace.yaml', 'packages:\n  - apps/*\n  - packages/*\n  - packages/modules/*\n');
  symlinkSync(path.join(ROOT, 'node_modules'), path.join(fixture, 'node_modules'), 'dir');
  mkdirSync(path.join(fixture, 'tools'), { recursive: true });
  symlinkSync(path.join(ROOT, 'tools', 'agent'), path.join(fixture, 'tools', 'agent'), 'dir');
  mkdirSync(path.join(fixture, 'packages', 'ui', 'src'), { recursive: true });
  symlinkSync(path.join(ROOT, 'packages', 'ui', 'src', 'lint'), path.join(fixture, 'packages', 'ui', 'src', 'lint'), 'dir');

  pkg('apps/web', '@mados/web', ['@mados/client']);
  pkg('apps/voice-worker', '@mados/voice-worker');
  pkg('packages/client', '@mados/client');
  pkg('packages/shared', '@mados/shared');
  pkg('packages/modules/account', '@mados/account', ['@mados/wallet']);
  pkg('packages/modules/wallet', '@mados/wallet');
  write('apps/voice-worker/src/index.ts', 'export const b = 1;\n');
  write('packages/client/src/index.ts', 'export const a = 1;\n');
  write('packages/modules/wallet/src/index.ts', 'export const w = 1;\n');

  write(
    'apps/web/src/boundary.ts',
    [
      "import { a } from '@mados/client';",
      "import { b } from '@mados/voice-worker';",
      "export * from '../../voice-worker/src/index.ts';",
      "import { c } from '@mados/client/src/index.ts';",
      'export { a, b, c };',
      '',
    ].join('\n'),
  );
  write('packages/modules/account/src/index.ts', "import { w } from '@mados/wallet';\nexport { w };\n");
  write(
    'apps/web/src/screen.tsx',
    [
      "const cn = (...c: unknown[]) => c.join(' ');",
      "export const accent = '#2a5bd7';",
      'export const A = () => <div className="p-[7px] bg-surface" />;',
      "export const B = (x: boolean) => <div className={cn('ml-2', x ? 'text-sm' : 'p-3')} />;",
      'export const C = () => <div className="bg-red-500" />;',
      "export const D = () => <div style={{ color: 'red' }} />;",
      'export const E = () => <p>Nothing here yet</p>;',
      'export const F = () => <button aria-label="Close" />;',
      '',
    ].join('\n'),
  );
  write(
    'apps/web/src/clean.tsx',
    [
      "const cn = (...c: unknown[]) => c.join(' ');",
      'export const G = ({ on, t }: { on: boolean; t: (k: string) => string }) => (',
      "  <div className={cn('bg-surface ps-3 h-row rounded-md', on && 'bg-selected')} style={{ '--progress': '40%' } as Record<string, string>}>",
      "    {t('b')} · ⌘K",
      '  </div>',
      ');',
      "export const link = '#main';",
      '',
    ].join('\n'),
  );
}, 30_000);

afterAll(() => {
  if (fixture) rmSync(fixture, { recursive: true, force: true });
});

describe("the web app's lint", () => {
  let result: { status: number | null; lines: string[] };
  beforeAll(() => {
    result = lint('apps/web');
  }, 120_000);

  it('fails, and parses every file (no file left out of the TypeScript project)', () => {
    expect(result.status).toBe(1);
    expect(result.lines.filter((l) => / Parsing error|:0 /.test(l))).toEqual([]);
  });

  it('reports each forbidden import at its line, with how to fix it', () => {
    expect(result.lines.filter((l) => l.startsWith('LINT src/boundary.ts'))).toEqual([
      'LINT src/boundary.ts:2 imports @mados/voice-worker, an app package. web may import only client and shared packages. The web app is only a client of the tool layer: call the API through @mados/client. (mados/boundaries)',
      'LINT src/boundary.ts:3 imports ../../voice-worker/src/index.ts, which is outside web. Import the other package by its name, if tools/agent/boundaries.json allows it (mados/boundaries)',
      'LINT src/boundary.ts:4 imports @mados/client/src/index.ts, a file inside @mados/client. Import from @mados/client itself and export what you need from its src/index.ts (mados/boundaries)',
    ]);
  });

  it('reports raw colours, one-off values, the palette, left and right, type sizes, inline styles and literal words', () => {
    const screen = result.lines.filter((l) => l.startsWith('LINT src/screen.tsx'));
    const at = (line: number, rule: string) => screen.filter((l) => l.startsWith(`LINT src/screen.tsx:${line} `) && l.endsWith(`(${rule})`));
    expect(at(2, 'design/no-raw-styles')).toEqual([expect.stringMatching(/Raw colour/)]);
    expect(at(3, 'design/no-raw-styles')).toEqual([expect.stringMatching(/one-off value/)]);
    expect(at(4, 'design/no-raw-styles')).toEqual(
      expect.arrayContaining([expect.stringMatching(/Use ms-2 instead/), expect.stringMatching(/type styles/)]),
    );
    expect(at(5, 'design/no-raw-styles')).toEqual([expect.stringMatching(/palette/)]);
    expect(at(6, 'design/no-raw-styles')).toEqual([expect.stringMatching(/Inline style/)]);
    expect(at(7, 'design/no-literal-text')).toEqual([expect.stringMatching(/translation files/)]);
    expect(at(8, 'design/no-literal-text')).toHaveLength(1);
  });

  it('passes a screen built from the tokens, translated text and CSS variables', () => {
    expect(result.lines.filter((l) => l.startsWith('LINT src/clean.tsx'))).toEqual([]);
  });
});

describe("a module's lint", () => {
  it('stops one module importing another', () => {
    const { status, lines } = lint('packages/modules/account');
    expect(status).toBe(1);
    expect(lines).toEqual([
      expect.stringMatching(
        /^LINT src\/index\.ts:1 imports @mados\/wallet, a module package\. account is a module package and may import only platform and shared packages\. Modules never import each other.* \(mados\/boundaries\)$/,
      ),
    ]);
  }, 120_000);
});

describe('the token files', () => {
  it('are what the tokens script writes from design/tokens.json', () => {
    const copy = realpathSync(mkdtempSync(path.join(tmpdir(), 'tokens-')));
    try {
      for (const rel of ['design/tokens.json', 'packages/ui/package.json', 'packages/ui/scripts', 'packages/ui/src/tokens']) {
        cpSync(path.join(ROOT, rel), path.join(copy, rel), { recursive: true });
      }
      mkdirSync(path.join(copy, 'packages/ui/src/styles'), { recursive: true });
      const script = (JSON.parse(readFileSync(path.join(ROOT, 'packages/ui/package.json'), 'utf8')) as { scripts: Record<string, string> }).scripts['tokens'];
      if (!script) throw new Error('@mados/ui has no tokens script');
      const r = spawnSync('sh', ['-c', script], { cwd: path.join(copy, 'packages/ui'), encoding: 'utf8', timeout: 60_000 });
      expect(r.status, `${r.stdout}${r.stderr}`).toBe(0);
      for (const out of ['packages/ui/src/styles/tokens.css', 'packages/ui/src/tokens.generated.ts']) {
        expect(readFileSync(path.join(ROOT, out), 'utf8'), `${out} is stale: run pnpm --filter @mados/ui tokens`).toBe(
          readFileSync(path.join(copy, out), 'utf8'),
        );
      }
    } finally {
      rmSync(copy, { recursive: true, force: true });
    }
  });

  it('give both themes the same colour names, and the hand-written stylesheet holds no colours', () => {
    const css = readFileSync(path.join(ROOT, 'packages/ui/src/styles/tokens.css'), 'utf8');
    const block = (selector: string) => {
      const start = css.indexOf(`${selector} {`);
      expect(start, selector).toBeGreaterThanOrEqual(0);
      return css.slice(start, css.indexOf('}', start));
    };
    const names = (text: string) => [...text.matchAll(/^ {2}(--[a-z0-9-]+):/gm)].map((m) => m[1]).sort();
    const light = names(block('.light'));
    expect(light.length).toBeGreaterThan(10);
    expect(names(block('.dark'))).toEqual(light);
    const hand = readFileSync(path.join(ROOT, 'packages/ui/src/styles/index.css'), 'utf8');
    expect(hand).not.toMatch(/#[0-9a-f]{3,8}\b|\b(?:rgba?|hsla?|oklch|oklab|lab|lch|color)\(/i);
  });
});
