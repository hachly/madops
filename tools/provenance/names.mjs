#!/usr/bin/env node
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
export const BASELINE = path.join(ROOT, 'tools/provenance/names-baseline.txt');

export const NAME = /go\s*high\s*level|highlevel|lead\s*connector|\bghl\b/i;

export const KEPT = [
  { path: 'tools/provenance/names.mjs' },
  { path: 'tools/provenance/names-baseline.txt' },
  { path: 'tools/feature-lists/validate.cjs', text: 'competitor name' },
  { path: 'CLAUDE.md', text: "Describe GoHighLevel's behaviour in our own words" },
  { path: 'CONTRIBUTING.md', text: 'copied from GoHighLevel or other proprietary products' },
  { path: 'NOTICE', text: 'madOps is not affiliated with HighLevel.' },
  { path: 'README.md', text: '**Move in from GoHighLevel or HubSpot.**', why: 'nominative: names the import source' },
  { path: 'packages/modules/platform/src/sources/port.ts', text: "export const SOURCES = ['gohighlevel', 'hubspot'] as const;", why: 'nominative: names the import source' },
  { path: 'packages/modules/platform/src/sources/port.ts', text: "{ gohighlevel: 'GoHighLevel', hubspot: 'HubSpot' }", why: 'nominative: names the import source' },
  { path: 'packages/modules/platform/src/sources/funnels.ts', text: "const NAME = 'gohighlevel';", why: 'nominative: names the import source' },
  { path: 'packages/modules/platform/src/sources/funnels.ts', text: "const BASE = 'https://services.leadconnectorhq.com';", why: 'nominative: names the import source' },
  { path: 'packages/modules/platform/src/tools/import-sources.ts', text: '"Connects GoHighLevel or HubSpot to this Sub-account with its key', why: 'nominative: names the import source' },
  { path: 'apps/web/src/api/tools.generated.ts', text: '"gohighlevel" | "hubspot"', why: 'nominative: the import source ids in the generated tool types' },
];

const kept = (file, text) => KEPT.some((k) => k.path === file && (k.text === undefined || text.includes(k.text)));

export function mentions(files, read) {
  const out = [];
  for (const file of files) {
    let content;
    try {
      content = read(file);
    } catch {
      continue;
    }
    if (content === null || content.includes('\0')) continue;
    content.split('\n').forEach((line, i) => {
      if (NAME.test(line) && !kept(file, line)) out.push({ path: file, line: i + 1, text: line.trim() });
    });
  }
  return out;
}

export function pathMentions(files) {
  return files.filter((file) => NAME.test(file)).map((file) => ({ path: file, line: 0, text: file }));
}

export function readBaseline() {
  if (!existsSync(BASELINE)) return [];
  return readFileSync(BASELINE, 'utf8')
    .split('\n')
    .filter((l) => l && !l.startsWith('#'))
    .map((l) => {
      const tab = l.indexOf('\t');
      return { path: l.slice(0, tab), text: l.slice(tab + 1) };
    });
}

export function compare(found, baseline) {
  const left = [...baseline];
  const fresh = [];
  for (const m of found) {
    const i = left.findIndex((b) => b.path === m.path && b.text === m.text);
    if (i === -1) fresh.push(m);
    else left.splice(i, 1);
  }
  return { fresh, gone: left };
}

function main() {
  let files;
  try {
    files = execFileSync('git', ['-C', ROOT, 'ls-files', '-z'], { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 }).split('\0').filter(Boolean);
  } catch (error) {
    console.log(`ERROR env git ls-files failed: ${error.message}`);
    process.exit(3);
  }
  const found = [
    ...pathMentions(files),
    ...mentions(files, (f) => {
      const full = path.join(ROOT, f);
      return existsSync(full) ? readFileSync(full, 'utf8') : null;
    }),
  ];
  const baseline = readBaseline();
  const { fresh, gone } = compare(found, baseline);
  if (process.argv.includes('--shrink')) {
    const remaining = baseline.filter((b) => !gone.includes(b));
    const header = readFileSync(BASELINE, 'utf8').split('\n').filter((l) => l.startsWith('#'));
    writeFileSync(BASELINE, `${[...header, ...remaining.map((b) => `${b.path}\t${b.text}`)].join('\n')}\n`);
    console.log(`baseline: ${remaining.length} lines, ${gone.length} taken out`);
  }
  for (const m of fresh) console.log(m.line === 0 ? `ERROR ${m.path} names GoHighLevel in its path; rename it in our own words (a migration keeps its journal entry's when, so a database that applied it under the old name applies nothing again)` : `ERROR ${m.path}:${m.line} names GoHighLevel; describe its behaviour in our own words (CLAUDE.md)`);
  if (!process.argv.includes('--shrink')) {
    for (const b of gone) console.log(`ERROR ${b.path} the baseline still lists a mention that is gone; run node tools/provenance/names.mjs --shrink`);
  }
  process.exitCode = fresh.length > 0 || (gone.length > 0 && !process.argv.includes('--shrink')) ? 1 : 0;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) main();
