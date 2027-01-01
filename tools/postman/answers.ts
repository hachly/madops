// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { readFileSync, writeFileSync } from 'node:fs';
import type { Answers } from './collection.ts';
import { FOLDERS, MCP_FOLDER, START, type Json } from './text.ts';

interface Report {
  run: { executions: { item: { name: string }; response?: { code: number; stream: { data: number[] } } }[]; failures: unknown[] };
}

const MONDAY = Date.UTC(2027, 0, 11);
const WEEK = 7 * 86_400_000;
const weeks = Math.floor((MONDAY - Date.now()) / WEEK) + 1;
const ids = new Map<string, string>();

function invented(text: string): string {
  return text
    .replace(/[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}/g, (id) => {
      const known = ids.get(id) ?? `0190a4b2-7c3d-7e4f-8a5b-${(ids.size + 1).toString().padStart(12, '0')}`;
      ids.set(id, known);
      return known;
    })
    .replace(/\b20\d\d-\d\d-\d\d(?!\d)/g, (day) => new Date(Date.parse(day) + weeks * WEEK).toISOString().slice(0, 10))
    .replace(/\b[A-Z][a-z]+day \d{1,2} [A-Z][a-z]+ 20\d\d\b/g, (day) => new Date(Date.parse(`${day} UTC`) + weeks * WEEK).toLocaleDateString('en-GB', { weekday: 'long', day: 'numeric', month: 'long', year: 'numeric', timeZone: 'UTC' }).replace(',', ''))
    .replace(/\br-[0-9a-f]{32}\b/g, 'r-example')
    .replace(/(ada\.|bakery-)\d{13}/g, '$1example')
    .replace(/\/book\/c-[a-z0-9]+/g, '/book/c-example')
    .replace(/(\/book\/manage\/[0-9a-f-]+\/)[\w-]+/g, '$1example')
    .replace(/\bwhsec_[\w+/=]+/g, 'whsec_shown-once-keep-it-safe')
    .replace(/\bmfc_[\w-]{16,}/g, 'mfc_example-client');
}

function tidy(value: Json, key = ''): Json {
  if (key === 'version' || key === 'protocolVersion') return value;
  if (typeof value === 'string') return key === 'cursor' ? 'next-page' : key === 'token' ? 'example' : invented(value);
  if (key === 'client_id_issued_at') return MONDAY / 1000;
  if (Array.isArray(value)) return value.slice(0, 3).map((one) => tidy(one));
  if (value === null || typeof value !== 'object') return value;
  if (key === 'result' && Array.isArray(value['tools'])) return { tools: value['tools'].filter((one) => (one as { name: string }).name === 'contacts_get') };
  return Object.fromEntries(Object.entries(value).map(([name, one]) => [name, tidy(one, name)]));
}

const [from] = process.argv.slice(2);
if (from === undefined) throw new Error("Name newman's JSON report.");
const { run } = JSON.parse(readFileSync(from, 'utf8')) as Report;
if (run.failures.length > 0) throw new Error(`The run had ${run.failures.length} failures.`);

const answers: Answers = {};
for (const folder of [START, ...FOLDERS, MCP_FOLDER])
  for (const { name } of folder.requests) {
    const response = run.executions.find((one) => one.item.name === name)?.response;
    if (!response) throw new Error(`"${name}" was not sent.`);
    answers[`${folder.name} / ${name}`] = { status: response.code, body: tidy(JSON.parse(Buffer.from(response.stream.data).toString('utf8')) as Json) };
  }
writeFileSync(new URL('answers.json', import.meta.url), `${JSON.stringify(answers, null, 2)}\n`);
