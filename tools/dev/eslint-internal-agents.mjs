// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

const AGENTS = new Set(['connected-assistant', 'in-app-assistant', 'routine', 'workflow-ai-step']);

/**
 * @param {Iterable<string>} kinds
 * @returns {boolean}
 */
function anAgentList(kinds) {
  let agents = 0;
  for (const kind of kinds) {
    if (kind === 'user') return false;
    if (AGENTS.has(kind)) agents += 1;
  }
  return agents >= 2;
}

/** @param {import('estree').Node | null | undefined} node */
const text = (node) => (node && node.type === 'Literal' && typeof node.value === 'string' ? node.value : null);

/**
 * @param {import('estree').Node} node
 * @param {string} operator
 * @param {string} comparison
 * @param {string[]} out
 */
function compared(node, operator, comparison, out) {
  if (node.type === 'LogicalExpression' && node.operator === operator) {
    compared(node.left, operator, comparison, out);
    compared(node.right, operator, comparison, out);
    return;
  }
  if (node.type === 'BinaryExpression' && node.operator === comparison) {
    const value = text(node.right) ?? (node.left.type === 'PrivateIdentifier' ? null : text(node.left));
    if (value !== null) out.push(value);
  }
}

/**
 * @param {import('estree').Node} node
 * @param {import('eslint').Rule.RuleContext} context
 * @returns {boolean}
 */
function principalKind(node, context) {
  if (node.type === 'MemberExpression') {
    const object = node.object;
    return !node.computed && node.property.type === 'Identifier' && node.property.name === 'kind' && object.type === 'MemberExpression' && !object.computed && object.property.type === 'Identifier' && object.property.name === 'principal';
  }
  if (node.type !== 'Identifier') return false;
  /** @type {import('eslint').Scope.Scope | null} */
  let scope = context.sourceCode.getScope(node);
  while (scope) {
    const variable = scope.set.get(node.name);
    if (variable) return variable.defs.some((def) => def.node.type === 'VariableDeclarator' && def.node.init != null && def.node.id.type === 'Identifier' && principalKind(def.node.init, context));
    scope = scope.upper;
  }
  return false;
}

/**
 * @param {import('estree').CallExpression} node
 * @returns {import('estree').Node | null}
 */
function askedOfAgents(node) {
  const [first] = node.arguments;
  if (!first || first.type === 'SpreadElement') return null;
  const callee = node.callee;
  if (callee.type === 'Identifier' && callee.name === 'isInternalAgent') return first;
  if (callee.type === 'MemberExpression' && !callee.computed && callee.object.type === 'Identifier' && callee.object.name === 'INTERNAL_AGENTS' && callee.property.type === 'Identifier' && callee.property.name === 'includes') return first;
  return null;
}

const SHARED_LAYER = /(^|\/)packages\/(platform|shared)\//;

/** @type {import('eslint').Rule.RuleModule} */
const internalAgents = {
  meta: {
    type: 'problem',
    docs: { description: 'Internal agents are told apart by isInternalAgent, never by a list of their own' },
    schema: [],
    messages: {
      list: 'A list of internal agents of its own leaves one out when a kind is added: ask isInternalAgent(kind) from @mados/tools, the one list (INTERNAL_AGENTS), or actingUserOf(principal) for the User an agent acts for.',
      kind: "Whether a person made this call is not the principal's kind: code acting for a User (an Account script) and work under an agent's Grant are no person's own action either. Ask notByAPerson(context) from @mados/tools.",
    },
  },
  create(context) {
    const shared = SHARED_LAYER.test(context.filename.replaceAll('\\', '/'));
    return {
      CallExpression(node) {
        if (shared) return;
        const asked = askedOfAgents(node);
        if (asked && principalKind(asked, context)) context.report({ node, messageId: 'kind' });
      },
      ArrayExpression(node) {
        const parent = /** @type {import('estree').Node & { parent?: import('estree').Node }} */ (node).parent;
        if (parent?.type === 'Property' && !parent.computed && parent.key.type === 'Identifier' && parent.key.name === 'principals') return;
        const kinds = node.elements.map((element) => (element && element.type !== 'SpreadElement' ? text(element) : null)).filter((kind) => kind !== null);
        if (anAgentList(kinds)) context.report({ node, messageId: 'list' });
      },
      LogicalExpression(node) {
        const parent = /** @type {import('estree').Node & { parent?: import('estree').Node }} */ (node).parent;
        if (parent?.type === 'LogicalExpression' && parent.operator === node.operator) return;
        const comparison = node.operator === '||' ? '===' : node.operator === '&&' ? '!==' : null;
        if (comparison === null) return;
        /** @type {string[]} */
        const kinds = [];
        compared(node, node.operator, comparison, kinds);
        if (anAgentList(kinds)) context.report({ node, messageId: 'list' });
      },
    };
  },
};

export default internalAgents;
