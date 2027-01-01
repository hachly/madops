// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

const UNFILTERED = new Set(['contacts.addresses.get', 'contacts.holders.find']);
const FACTS = new Set(['dnd', 'address', 'timeZone']);

/** @param {string} name */
const filtered = (name) => name.startsWith('contacts.') && !UNFILTERED.has(name);

/** @param {any} node */
function unwrap(node) {
  let at = node;
  while (at && (at.type === 'AwaitExpression' || at.type === 'TSAsExpression' || at.type === 'TSNonNullExpression' || at.type === 'TSSatisfiesExpression' || at.type === 'ChainExpression' || at.type === 'TSTypeAssertion')) {
    at = at.type === 'AwaitExpression' ? at.argument : at.expression;
  }
  return at;
}

/** @param {any} node */
function rootOf(node) {
  let at = unwrap(node);
  while (at && at.type === 'MemberExpression') at = unwrap(at.object);
  return at && at.type === 'Identifier' ? at.name : null;
}

/** @type {import('eslint').Rule.RuleModule} */
const consentInputs = {
  meta: {
    type: 'problem',
    docs: { description: "A consent decision's facts (dnd, address, timeZone) are read from contacts.addresses.get, never from a Contacts read filtered by the caller's Role" },
    schema: [],
    messages: {
      filtered:
        "{{field}} is read here from {{tool}}, which leaves out what the caller's Role hides, so a consent decision made from it reads 'none' where the Contact has one. Read it from contacts.addresses.get (or contacts.holders.find), which shows it whatever the Role hides, or ask consent.check.",
    },
  },
  create(context) {
    const source = context.sourceCode;
    /** @type {Map<any, string>} */
    const names = new Map();
    /** @type {Map<any, string>} */
    const tainted = new Map();
    /** @type {{ node: any, field: string, tool: string | null, root: any }[]} */
    const reads = [];
    /**
     * @param {any} node
     * @param {string} name
     */
    const variableOf = (node, name) => {
      for (let scope = /** @type {import('eslint').Scope.Scope | null} */ (source.getScope(node)); scope; scope = scope.upper) {
        const found = scope.set.get(name);
        if (found) return found;
      }
      return null;
    };

    /** @param {any} node */
    const toolNamed = (node) => {
      const at = unwrap(node);
      if (!at) return null;
      if (at.type === 'Literal' && typeof at.value === 'string') return at.value;
      if (at.type === 'Identifier') return names.get(variableOf(at, at.name)) ?? null;
      return null;
    };
    /** @param {any} node */
    const readOf = (node) => {
      if (!node || node.type !== 'CallExpression') return null;
      for (const arg of node.arguments.slice(0, 2)) {
        const name = toolNamed(arg);
        if (name !== null && filtered(name)) return name;
      }
      return null;
    };
    /** @param {any} init */
    const sourceOf = (init) => {
      const at = unwrap(init);
      if (!at) return null;
      const read = readOf(at);
      if (read !== null) return read;
      const root = rootOf(at);
      return root !== null ? (tainted.get(variableOf(at, root)) ?? null) : null;
    };
    /** @param {any} node */
    const declared = (node) => source.getDeclaredVariables(node);

    return {
      VariableDeclarator(node) {
        const init = /** @type {any} */ (node).init;
        const [only] = declared(node);
        if (node.id.type === 'Identifier' && init?.type === 'Literal' && typeof init.value === 'string' && only) names.set(only, init.value);
        const from = sourceOf(init);
        if (from === null) return;
        if (node.id.type === 'Identifier') {
          if (only) tainted.set(only, from);
        } else if (node.id.type === 'ObjectPattern') {
          for (const p of node.id.properties) {
            if (p.type !== 'Property' || p.computed || p.key.type !== 'Identifier') continue;
            if (FACTS.has(p.key.name)) reads.push({ node: p, field: p.key.name, tool: from, root: null });
            else if (p.value.type === 'Identifier') {
              const v = variableOf(p.value, p.value.name);
              if (v) tainted.set(v, from);
            }
          }
        }
      },
      AssignmentExpression(node) {
        if (node.left.type !== 'Identifier') return;
        const from = sourceOf(node.right);
        const v = variableOf(node.left, node.left.name);
        if (from !== null && v) tainted.set(v, from);
      },
      MemberExpression(node) {
        if (node.computed || node.property.type !== 'Identifier' || !FACTS.has(node.property.name)) return;
        const direct = readOf(unwrap(node.object));
        const root = rootOf(node.object);
        reads.push({ node, field: node.property.name, tool: direct, root: direct === null && root !== null ? variableOf(node, root) : null });
      },
      'Program:exit'() {
        for (const read of reads) {
          const tool = read.tool ?? (read.root ? tainted.get(read.root) : undefined);
          if (tool !== undefined) context.report({ node: read.node, messageId: 'filtered', data: { field: read.field, tool } });
        }
      },
    };
  },
};

export default consentInputs;
