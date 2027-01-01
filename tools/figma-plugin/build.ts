// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { rolldown } from 'rolldown';

const here = import.meta.dirname;
const dist = path.join(here, 'dist');
const text = (file: string): string => readFileSync(path.join(here, file), 'utf8');

async function bundle(input: string): Promise<string> {
  const build = await rolldown({ input: path.join(here, input), transform: { target: 'es2017' } });
  const { output } = await build.generate({ format: 'iife', minify: true });
  await build.close();
  return output[0].code;
}

const font = readFileSync(path.join(here, 'node_modules/@fontsource-variable/inter/files/inter-latin-wght-normal.woff2')).toString('base64');
const parts: { [mark: string]: string } = {
  '/* styles */': text('ui/ui.css').replace('inter.woff2', `data:font/woff2;base64,${font}`),
  '/* script */': (await bundle('ui/ui.ts')).replaceAll('</script', '<\\/script'),
};

let page = text('ui/ui.html');
for (const [mark, content] of Object.entries(parts)) page = page.replace(mark, () => content);

rmSync(dist, { recursive: true, force: true });
mkdirSync(dist);
writeFileSync(path.join(dist, 'code.js'), await bundle('figma/code.ts'));
writeFileSync(path.join(dist, 'ui.html'), page);
