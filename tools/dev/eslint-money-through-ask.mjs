// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

const MONEY = new Set(['charge', 'refund', 'payout']);

/** @param {import('estree').Node | null | undefined} key */
const keyName = (key) => (key?.type === 'Identifier' ? key.name : key?.type === 'Literal' && typeof key.value === 'string' ? key.value : null);

/**
 * @param {import('eslint').Rule.Node} node
 * @returns {import('estree').Node | null}
 */
const parentOf = (node) => /** @type {import('estree').Node | null} */ (node.parent);

/** @param {import('eslint').Rule.Node} fn */
function nameOf(fn) {
  if (fn.type === 'FunctionDeclaration') return fn.id?.name ?? null;
  const parent = parentOf(fn);
  if (parent === null) return null;
  if (parent.type === 'Property' || parent.type === 'MethodDefinition' || parent.type === 'PropertyDefinition') return parent.computed ? null : keyName(parent.key);
  if (parent.type === 'VariableDeclarator' && parent.id.type === 'Identifier') return parent.id.name;
  return null;
}

/** @param {import('eslint').Rule.Node} fn */
const passedToAsk = (fn) => {
  const parent = parentOf(fn);
  return parent !== null && parent.type === 'CallExpression' && parent.arguments[0] === fn && parent.callee.type === 'Identifier' && parent.callee.name === 'askProvider';
};

/** @type {import('eslint').Rule.RuleModule} */
const moneyThroughAsk = {
  meta: {
    type: 'problem',
    docs: { description: 'A money call to a provider runs inside askProvider(() => ...)' },
    schema: [],
    messages: {
      bare:
        "A .{{method}}( call to a provider must run inside askProvider(() => ...) from @mados/payment-providers, so a timeout stays an unknown outcome (kept pending, asked again under the same idempotency key) and never reads as a decline that releases money which may have moved. An adapter that passes the call on is named {{method}} itself.",
    },
  },
  create(context) {
    return {
      CallExpression(node) {
        const callee = node.callee;
        if (callee.type !== 'MemberExpression' || callee.computed || callee.property.type !== 'Identifier' || !MONEY.has(callee.property.name)) return;
        /** @type {import('eslint').Rule.Node | null} */
        let at = node.parent;
        while (at !== null && at.type !== 'FunctionExpression' && at.type !== 'ArrowFunctionExpression' && at.type !== 'FunctionDeclaration') at = at.parent;
        if (at !== null && (passedToAsk(at) || MONEY.has(nameOf(at) ?? ''))) return;
        context.report({ node, messageId: 'bare', data: { method: callee.property.name } });
      },
    };
  },
};

export default moneyThroughAsk;
