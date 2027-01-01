// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

const CHANGES = new Set(['addAuthenticator', 'addRecoveryCodes', 'removeAuthenticator', 'removeRecoveryCodes', 'removePasskeys', 'startPasskey', 'addPasskey', 'linkExternal']);

/**
 * @param {import('estree').Property | import('estree').SpreadElement} p
 * @param {string} name
 */
const named = (p, name) => p.type === 'Property' && !p.computed && ((p.key.type === 'Identifier' && p.key.name === name) || (p.key.type === 'Literal' && p.key.value === name));

/** @param {import('estree').Node} node */
function isPasswords(node) {
  if (node.type === 'Identifier') return node.name === 'passwords';
  return node.type === 'MemberExpression' && !node.computed && node.property.type === 'Identifier' && node.property.name === 'passwords';
}

/** @param {import('estree').Node} root */
function findChange(root) {
  /** @type {import('estree').Node | null} */
  let found = null;
  /** @param {unknown} node */
  const visit = (node) => {
    if (found !== null || node === null || typeof node !== 'object') return;
    const n = /** @type {import('estree').Node} */ (node);
    if (n.type === 'MemberExpression' && !n.computed && n.property.type === 'Identifier' && CHANGES.has(n.property.name) && isPasswords(n.object)) {
      found = n;
      return;
    }
    for (const [key, value] of Object.entries(n)) {
      if (key === 'parent' || key === 'loc' || key === 'range') continue;
      if (Array.isArray(value)) value.forEach(visit);
      else if (value !== null && typeof value === 'object' && typeof (/** @type {{ type?: unknown }} */ (value)).type === 'string') visit(value);
    }
  };
  visit(root);
  return found;
}

/** @param {import('estree').ObjectExpression} node */
function visitorsOnly(node) {
  const p = node.properties.find((one) => named(one, 'principals'));
  if (!p || p.type !== 'Property' || p.value.type !== 'ArrayExpression') return false;
  const items = p.value.elements;
  return items.length === 1 && items[0]?.type === 'Literal' && items[0].value === 'visitor';
}

/** @type {import('eslint').Rule.RuleModule} */
const signInDeclared = {
  meta: {
    type: 'problem',
    docs: { description: "A tool whose handler changes how a User signs in declares changesSignIn" },
    schema: [],
    messages: {
      undeclared:
        "{{tool}}'s handler changes how a User signs in ({{call}}), but its definition does not say so: add `changesSignIn` (what of the User's sign-in it changes), so the runtime holds it to the person themself in their own session, never code, an agent, an App or a nested call.",
    },
  },
  create(context) {
    return {
      ObjectExpression(node) {
        const nameProp = node.properties.find((p) => named(p, 'name'));
        const handlerProp = node.properties.find((p) => named(p, 'handler'));
        if (!nameProp || nameProp.type !== 'Property' || !handlerProp || handlerProp.type !== 'Property') return;
        if (nameProp.value.type !== 'Literal' || typeof nameProp.value.value !== 'string') return;
        if (node.properties.some((p) => named(p, 'changesSignIn')) || visitorsOnly(node)) return;
        const change = findChange(handlerProp.value);
        if (change === null) return;
        const call = /** @type {import('estree').MemberExpression} */ (change);
        context.report({ node: change, messageId: 'undeclared', data: { tool: nameProp.value.value, call: call.property.type === 'Identifier' ? call.property.name : 'passwords' } });
      },
    };
  },
};

export default signInDeclared;
