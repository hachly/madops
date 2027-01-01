// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { execFileSync } from 'node:child_process';
import { cpSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import { crc32, deflateRawSync } from 'node:zlib';
import { BROWSERS, manifestFor } from './manifest.ts';
import { ADDRESS } from './src/address.ts';

const here = import.meta.dirname;
const dist = path.join(here, 'dist');
const requires = createRequire(import.meta.url);
const read = (file: string): Record<string, unknown> & { version: string } => JSON.parse(readFileSync(file, 'utf8')) as Record<string, unknown> & { version: string };
const { version, name, license, type } = read(path.join(here, 'package.json'));

function zip(folder: string): Buffer {
  const names = readdirSync(folder, { recursive: true, withFileTypes: true })
    .filter((entry) => entry.isFile())
    .map((entry) => path.relative(folder, path.join(entry.parentPath, entry.name)).split(path.sep).join('/'))
    .sort();
  const files: Buffer[] = [];
  const index: Buffer[] = [];
  let offset = 0;
  for (const name of names) {
    const content = readFileSync(path.join(folder, name));
    const packed = deflateRawSync(content, { level: 9 });
    const title = Buffer.from(name);
    const shared = Buffer.alloc(26);
    shared.writeUInt16LE(20, 0);
    shared.writeUInt16LE(0x0800, 2);
    shared.writeUInt16LE(8, 4);
    shared.writeUInt16LE(0, 6);
    shared.writeUInt16LE(((2026 - 1980) << 9) | (1 << 5) | 1, 8);
    shared.writeUInt32LE(crc32(content), 10);
    shared.writeUInt32LE(packed.length, 14);
    shared.writeUInt32LE(content.length, 18);
    shared.writeUInt16LE(title.length, 22);
    const file = Buffer.concat([Buffer.from('PK\x03\x04', 'latin1'), shared, title, packed]);
    const tail = Buffer.alloc(14);
    tail.writeUInt32LE(offset, 10);
    index.push(Buffer.concat([Buffer.from('PK\x01\x02\x14\x00', 'latin1'), shared, tail, title]));
    files.push(file);
    offset += file.length;
  }
  const listed = Buffer.concat(index);
  const end = Buffer.alloc(22);
  end.write('PK\x05\x06', 'latin1');
  end.writeUInt16LE(names.length, 8);
  end.writeUInt16LE(names.length, 10);
  end.writeUInt32LE(listed.length, 12);
  end.writeUInt32LE(offset, 16);
  return Buffer.concat([...files, listed, end]);
}

rmSync(dist, { recursive: true, force: true });
execFileSync(process.execPath, [requires.resolve('typescript/bin/tsc'), '-p', path.join(here, 'tsconfig.build.json')], { stdio: 'inherit' });
const address = process.env['MADOPS_ADDRESS'] ?? ADDRESS;
const built = path.join(dist, 'js/address.js');
writeFileSync(built, readFileSync(built, 'utf8').replace(ADDRESS, address));
for (const browser of BROWSERS) {
  const folder = path.join(dist, browser);
  mkdirSync(folder, { recursive: true });
  cpSync(path.join(here, 'static'), folder, { recursive: true });
  cpSync(path.join(dist, 'js'), path.join(folder, 'js'), { recursive: true });
  cpSync(path.join(here, 'LICENSE'), path.join(folder, 'LICENSE.txt'));
  writeFileSync(path.join(folder, 'manifest.json'), `${JSON.stringify(manifestFor(browser, version, address), null, 2)}\n`);
  const packed = path.join(dist, `madops-${browser}-${version}.zip`);
  writeFileSync(packed, zip(folder));
  console.log(path.relative(process.cwd(), packed));
}

const source = path.join(dist, 'source');
mkdirSync(source);
for (const part of ['build.ts', 'manifest.ts', 'src', 'static', 'tsconfig.build.json', 'LICENSE', 'README.md']) cpSync(path.join(here, part), path.join(source, part), { recursive: true });
const typescript = read(requires.resolve('typescript/package.json')).version;
writeFileSync(path.join(source, 'package.json'), `${JSON.stringify({ name, version, private: true, type, license, scripts: { build: 'node build.ts' }, devDependencies: { typescript } }, null, 2)}\n`);
writeFileSync(path.join(dist, `madops-source-${version}.zip`), zip(source));
rmSync(source, { recursive: true });
rmSync(path.join(dist, 'js'), { recursive: true, force: true });
