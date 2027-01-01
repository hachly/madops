// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

/** @param {import('estree').Node} node */
const isStringify = (node) =>
  node.type === 'CallExpression' &&
  node.callee.type === 'MemberExpression' &&
  !node.callee.computed &&
  node.callee.object.type === 'Identifier' &&
  node.callee.object.name === 'JSON' &&
  node.callee.property.type === 'Identifier' &&
  node.callee.property.name === 'stringify';

const EQUALITY = new Set(['===', '!==', '==', '!=']);

/** @type {import('eslint').Rule.RuleModule} */
const sameValue = {
  meta: {
    type: 'problem',
    docs: { description: 'Values are compared with sameValue, never as JSON texts' },
    schema: [],
    messages: {
      text: 'Comparing JSON texts says a jsonb value read back (its keys reordered) differs from the one written, so a save of the same value reads as a change: compare with sameValue(a, b) from @mados/tools (keys in any order, dates as their text).',
    },
  },
  create(context) {
    return {
      BinaryExpression(node) {
        if (EQUALITY.has(node.operator) && node.left.type !== 'PrivateIdentifier' && isStringify(node.left) && isStringify(node.right)) context.report({ node, messageId: 'text' });
      },
    };
  },
};

export default sameValue;
