// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import path from 'node:path';
import { Linter } from 'eslint';
import { describe, expect, it } from 'vitest';
import { checkImport, checkManifests, kindOf, loadRules } from '../boundaries.mjs';
import plugin from '../eslint-boundaries.mjs';

const rules = loadRules();
const ROOT = path.resolve(import.meta.dirname, '..', '..', '..');

const pkg = (dir: string, name: string, manifest: Record<string, unknown> = {}) => ({
  dir,
  name,
  short: name.replace('@mados/', ''),
  manifest: { name, exports: { '.': './src/index.ts' }, ...manifest },
});
const workspace = [
  pkg('apps/web', '@mados/web'),
  pkg('apps/voice-worker', '@mados/voice-worker'),
  pkg('packages/client', '@mados/client'),
  pkg('packages/shared', '@mados/shared'),
  pkg('packages/modules/contacts', '@mados/contacts'),
  pkg('packages/modules/wallet', '@mados/wallet'),
  pkg('packages/platform/tools/runtime', '@mados/tool-runtime'),
];
const byName = new Map(workspace.map((p) => [p.name, p]));
const importer = (dir: string, name: string, deps: string[]) => ({
  dir,
  name,
  short: name.replace('@mados/', ''),
  deps: new Set(deps),
});

describe('kindOf', () => {
  it('gives each package folder its kind', () => {
    expect(kindOf(rules, 'apps/web')).toBe('web');
    expect(kindOf(rules, 'apps/voice-worker')).toBe('app');
    expect(kindOf(rules, 'packages/modules/contacts')).toBe('module');
    expect(kindOf(rules, 'packages/platform/tools/runtime')).toBe('platform');
    expect(kindOf(rules, 'packages/unknown')).toBeUndefined();
  });
});

describe('checkImport', () => {
  const web = importer('apps/web', '@mados/web', ['@mados/client', '@mados/shared', '@mados/voice-worker']);

  it('lets the web app import the client and shared code', () => {
    expect(checkImport(rules, web, '@mados/client', byName)).toBeNull();
    expect(checkImport(rules, web, '@mados/shared', byName)).toBeNull();
  });

  it('stops the web app importing the API, and says to use the client', () => {
    expect(checkImport(rules, web, '@mados/voice-worker', byName)).toBe(
      'imports @mados/voice-worker, an app package. web may import only client and shared packages. ' +
        'The web app is only a client of the tool layer: call the API through @mados/client.',
    );
  });

  it('stops one module importing another', () => {
    const contacts = importer('packages/modules/contacts', '@mados/contacts', ['@mados/wallet']);
    expect(checkImport(rules, contacts, '@mados/wallet', byName)).toMatch(
      /^imports @mados\/wallet, a module package\. contacts is a module package and may import only platform and shared packages\. Modules never import each other/,
    );
  });

  it('stops imports of files inside another package', () => {
    expect(checkImport(rules, web, '@mados/client/src/index.ts', byName)).toBe(
      'imports @mados/client/src/index.ts, a file inside @mados/client. Import from @mados/client itself and export what you need from its src/index.ts',
    );
  });

  it('asks for the dependency to be declared', () => {
    const bare = importer('apps/web', '@mados/web', []);
    expect(checkImport(rules, bare, '@mados/shared', byName)).toBe(
      'imports @mados/shared without declaring it. Add "@mados/shared": "workspace:*" to dependencies in apps/web/package.json',
    );
  });
});

describe('checkManifests', () => {
  it('reports package.json dependencies that break the rules, and packages with no kind', () => {
    const problems = checkManifests(rules, [
      pkg('apps/web', '@mados/web', { dependencies: { '@mados/voice-worker': 'workspace:*' } }),
      pkg('apps/voice-worker', '@mados/voice-worker'),
      pkg('packages/stray', '@mados/stray'),
    ]);
    expect(problems.map((p) => p.pkg)).toEqual(['web', 'stray']);
    expect(problems[0]?.detail).toMatch(/^package.json depends on @mados\/voice-worker, an app package\. web may import only/);
    expect(problems[1]?.detail).toBe('packages/stray matches no kind in tools/agent/boundaries.json. Add it there');
  });
});

describe('the ESLint rule', () => {
  const lint = (file: string, code: string) =>
    new Linter({ cwd: ROOT })
      .verify(code, [{ files: ['**/*.js'], plugins: { mados: plugin }, rules: { 'mados/boundaries': 'error' } }], {
        filename: path.join(ROOT, file),
      })
      .map((m) => `${m.line} ${m.message}`);

  it('reports a forbidden import at its line, in this repo', () => {
    expect(lint('apps/web/src/example.js', "import { x } from '@mados/client';\nimport { health } from '@mados/voice-worker';\n")).toEqual([
      expect.stringMatching(/^2 imports @mados\/voice-worker, an app package\./),
    ]);
  });

  it('reports a relative import that leaves the package', () => {
    expect(lint('apps/web/src/example.js', "export * from '../../voice-worker/src/index.ts';\n")).toEqual([
      '1 imports ../../voice-worker/src/index.ts, which is outside web. Import the other package by its name, if tools/agent/boundaries.json allows it',
    ]);
  });
});
