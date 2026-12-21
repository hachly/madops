#!/usr/bin/env node
// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { execFileSync } from 'node:child_process';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
export const FIRST_SENTENCE_CHARS = 200;
const OPENING = /^Use this (to|when)\b/;
const ABBREVIATIONS = /\b(e\.g|i\.e|etc|vs|approx|incl)\.$/i;

/**
 * @param {string} text
 * @returns {string}
 */
export function firstSentence(text) {
  const plain = text.replace(/\s+/g, ' ').trim();
  let depth = 0;
  for (let i = 0; i < plain.length; i++) {
    const c = plain[i];
    if (c === '(' || c === '[' || c === '{') depth++;
    else if ((c === ')' || c === ']' || c === '}') && depth > 0) depth--;
    else if ((c === '.' || c === '!' || c === '?') && depth === 0 && plain[i + 1] === ' ' && !ABBREVIATIONS.test(plain.slice(0, i + 1))) return plain.slice(0, i + 1);
  }
  return plain;
}

/**
 * @param {string} [root]
 * @returns {{ name: string, file: string, core: boolean, description: string }[]}
 */
export function toolDescriptions(root = ROOT) {
  const server = process.env['MADOS_RUST_SERVER_BIN'] ?? path.join(root, 'target/harness/server/madops-server');
  const catalogue = execFileSync(server, ['catalogue'], { cwd: root, encoding: 'utf8', maxBuffer: 128 * 1024 * 1024 });
  return catalogue.trim().split('\n').map((line) => {
    const { name, description, core } = JSON.parse(line);
    return { name, file: 'madops-server catalogue', description, core };
  });
}

/**
 * @param {string} [root]
 * @returns {{ tool: string, file: string, why: string }[]}
 */
export function descriptionWarnings(root = ROOT) {
  return toolDescriptions(root)
    .filter((tool) => !tool.core)
    .flatMap((tool) => {
      const first = firstSentence(tool.description);
      const why = [
        ...(first.length > FIRST_SENTENCE_CHARS ? [`its first sentence is ${first.length} characters (over ${FIRST_SENTENCE_CHARS})`] : []),
        ...(OPENING.test(tool.description) ? [] : ['it does not open "Use this to…" or "Use this when…"']),
      ];
      return why.length === 0 ? [] : [{ tool: tool.name, file: tool.file, why: why.join('; ') }];
    });
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const warnings = descriptionWarnings();
  for (const w of warnings) console.log(`WARN ${w.tool} ${w.file}: ${w.why}`);
  console.log(`${warnings.length} long-tail tool descriptions to rewrite`);
}
