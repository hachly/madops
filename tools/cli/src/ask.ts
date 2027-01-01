// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { createInterface } from 'node:readline';
import { Writable } from 'node:stream';

export class Cancelled extends Error {}

export function ask(question: string, options: { hidden?: boolean } = {}): Promise<string> {
  return new Promise((resolve, reject) => {
    const hidden = options.hidden === true;
    const nowhere = new Writable({ write: (_chunk, _encoding, done) => done() });
    if (hidden) process.stderr.write(question);
    const lines = createInterface({ input: process.stdin, output: hidden ? nowhere : process.stderr, terminal: true, historySize: 0 });
    let answer: string | undefined;
    lines.on('SIGINT', () => lines.close());
    lines.on('close', () => {
      if (hidden || answer === undefined) process.stderr.write('\n');
      if (answer === undefined) reject(new Cancelled('Cancelled.'));
      else resolve(answer.trim());
    });
    lines.question(hidden ? '' : question, (given) => {
      answer = given;
      lines.close();
    });
  });
}

export async function readStdin(): Promise<string> {
  const chunks: Buffer[] = [];
  for await (const chunk of process.stdin) chunks.push(chunk as Buffer);
  return Buffer.concat(chunks).toString('utf8').trim();
}
