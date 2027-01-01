// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

'use strict';

const path = require('node:path');

/**
 * @param {import('eslint').ESLint.LintResult[]} results
 * @param {{ cwd: string }} context
 */
module.exports = function format(results, context) {
  /** @type {string[]} */
  const lines = [];
  for (const result of results) {
    const file = path.relative(context.cwd, result.filePath).split(path.sep).join('/');
    for (const m of result.messages) {
      const message = m.message.replace(/\s+/g, ' ').trim();
      lines.push(`LINT ${file}:${m.line ?? 0} ${message}${m.ruleId ? ` (${m.ruleId})` : ''}`);
    }
  }
  return lines.length ? `${lines.join('\n')}\n` : '';
};
