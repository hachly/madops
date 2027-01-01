// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { readFileSync, writeFileSync } from 'node:fs';
import { readApi } from './api.ts';
import { collection, environment, type Answers } from './collection.ts';
import { CLOUD, type Json } from './text.ts';

const file = (name: string): URL => new URL(name, import.meta.url);
const args = process.argv.slice(2);
const check = args.includes('--check');
const api = await readApi(args.find((arg) => !arg.startsWith('--')) ?? CLOUD);
const answers = JSON.parse(readFileSync(file('answers.json'), 'utf8')) as Answers;

const made: [string, Json][] = [
  ['madops.postman_collection.json', collection(api, answers)],
  ['madops.postman_environment.json', environment()],
];
for (const [name, value] of made) {
  const text = `${JSON.stringify(value, null, 2)}\n`;
  if (!check) writeFileSync(file(name), text);
  else if (readFileSync(file(name), 'utf8') !== text) {
    console.error(`tools/postman/${name} is not what the API file and text.ts give. Run: node tools/postman/build.ts <address of a madOps with this code>`);
    process.exitCode = 1;
  }
}
