// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

const DIALS = new Set(['call', 'drop', 'verificationCall', 'requestWhatsAppCallPermission']);

/** @param {import('estree').Node} node */
const nameOf = (node) => (node.type === 'Identifier' ? node.name : node.type === 'MemberExpression' && !node.computed && node.property.type === 'Identifier' ? node.property.name : null);

/** @param {import('estree').CallExpression} node */
function dials(node) {
  const callee = node.callee;
  if (callee.type !== 'MemberExpression' || callee.computed || callee.property.type !== 'Identifier') return false;
  if (nameOf(callee.object) !== 'carrier') return false;
  const method = callee.property.name;
  if (DIALS.has(method)) return true;
  if (method !== 'control') return false;
  const change = node.arguments[1];
  return (
    change !== undefined &&
    change.type === 'ObjectExpression' &&
    change.properties.some((p) => p.type === 'Property' && !p.computed && p.key.type === 'Identifier' && p.key.name === 'kind' && p.value.type === 'Literal' && p.value.value === 'leg')
  );
}

/** @type {import('eslint').Rule.RuleModule} */
const dialThroughGate = {
  meta: {
    type: 'problem',
    docs: { description: 'The carrier dials an outside number only after the Send limit and the consent check' },
    schema: [],
    messages: {
      gate: 'The carrier dials an outside number here with no gate before it: hold the number first with holdOutsideLeg(context, number), or holdOutsideSendLimit and consentFor, in this function or one it runs in (the Send limit and the consent check; the Wallet holds through spends.reserve).',
    },
  },
  create(context) {
    /** @type {{ name: string, at: number }[]} */
    const gates = [];
    /** @type {import('estree').CallExpression[]} */
    const dialled = [];
    return {
      CallExpression(node) {
        const name = nameOf(node.callee);
        if (name === 'holdOutsideLeg' || name === 'holdOutsideSendLimit' || name === 'consentFor') gates.push({ name, at: /** @type {any} */ (node).range[0] });
        if (dials(node)) dialled.push(node);
      },
      'Program:exit'() {
        for (const node of dialled) {
          const at = /** @type {any} */ (node).range[0];
          /** @type {any} */
          let scope = /** @type {any} */ (node).parent;
          let held = false;
          while (scope) {
            if (scope.type === 'FunctionDeclaration' || scope.type === 'FunctionExpression' || scope.type === 'ArrowFunctionExpression') {
              const from = scope.range[0];
              const before = gates.filter((g) => g.at > from && g.at < at).map((g) => g.name);
              if (before.includes('holdOutsideLeg') || (before.includes('holdOutsideSendLimit') && before.includes('consentFor'))) held = true;
              const parent = scope.parent;
              const bounded =
                scope.type === 'FunctionDeclaration' ||
                parent?.type === 'VariableDeclarator' ||
                (parent?.type === 'Property' && !parent.computed && parent.key.type === 'Identifier' && parent.key.name === 'handler') ||
                (parent?.type === 'MethodDefinition');
              if (held || bounded) break;
            }
            scope = scope.parent;
          }
          if (!held) context.report({ node, messageId: 'gate' });
        }
      },
    };
  },
};

export default dialThroughGate;
