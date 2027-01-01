// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { cpSync, existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';

const root = path.resolve(import.meta.dirname, '..');
const to = process.argv[2];
if (!to) throw new Error('Name the folder to write to: pnpm standalone <folder>');
const target = path.resolve(process.env['INIT_CWD'] ?? process.cwd(), to);
if (existsSync(target) && readdirSync(target).some((name) => name !== '.block')) throw new Error(`${target} is not empty.`);

interface Manifest {
  version: string;
  description: string;
  license: string;
  dependencies: { [name: string]: string };
}
const manifest = (file: string): Manifest => JSON.parse(readFileSync(file, 'utf8')) as Manifest;

const own = manifest(path.join(root, 'package.json'));
const installed = (name: string): string => manifest(path.join(root, 'node_modules', name, 'package.json')).version;
mkdirSync(target, { recursive: true });
for (const name of ['frontend', 'block.json', 'LICENSE']) cpSync(path.join(root, name), path.join(target, name), { recursive: true });
const { version, description, license } = own;
const dependencies = Object.fromEntries(Object.keys(own.dependencies).map((name) => [name, installed(name)]));
writeFileSync(path.join(target, 'package.json'), `${JSON.stringify({ name: 'madops-airtable-extension', version, private: true, description, license, dependencies }, null, 2)}\n`);
console.log(`Written to ${target}`);
