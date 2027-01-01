// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

/** @param {import('estree').Node} node */
function callsRequireOwner(node) {
  const call = node.type === 'AwaitExpression' ? node.argument : node;
  if (call.type !== 'CallExpression') return false;
  const callee = call.callee;
  return (callee.type === 'Identifier' && callee.name === 'requireOwner') || (callee.type === 'MemberExpression' && callee.property.type === 'Identifier' && callee.property.name === 'requireOwner');
}

/**
 * @param {import('estree').Property | import('estree').SpreadElement} p
 * @param {string} name
 */
const named = (p, name) => p.type === 'Property' && !p.computed && ((p.key.type === 'Identifier' && p.key.name === name) || (p.key.type === 'Literal' && p.key.value === name));

/** @type {import('eslint').Rule.RuleModule} */
const ownerDeclared = {
  meta: {
    type: 'problem',
    docs: { description: 'A tool whose handler always requires an Owner declares owner: true' },
    schema: [],
    messages: {
      undeclared:
        "{{tool}}'s handler always requires an Owner, but its definition does not say so: add `owner: true`, so the roles check holds every call to it (an undo, a nested or replayed call), not only this handler.",
    },
  },
  create(context) {
    return {
      ObjectExpression(node) {
        const nameProp = node.properties.find((p) => named(p, 'name'));
        const handlerProp = node.properties.find((p) => named(p, 'handler'));
        if (!nameProp || nameProp.type !== 'Property' || !handlerProp || handlerProp.type !== 'Property') return;
        if (nameProp.value.type !== 'Literal' || typeof nameProp.value.value !== 'string') return;
        const handler = handlerProp.value;
        if ((handler.type !== 'ArrowFunctionExpression' && handler.type !== 'FunctionExpression') || handler.body.type !== 'BlockStatement') return;
        const always = handler.body.body.find((statement) => statement.type === 'ExpressionStatement' && callsRequireOwner(statement.expression));
        if (!always) return;
        const owner = node.properties.find((p) => named(p, 'owner'));
        if (owner && owner.type === 'Property' && owner.value.type === 'Literal' && owner.value.value === true) return;
        context.report({ node: always, messageId: 'undeclared', data: { tool: nameProp.value.value } });
      },
    };
  },
};

export default ownerDeclared;
