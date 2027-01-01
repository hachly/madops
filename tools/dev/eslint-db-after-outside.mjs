// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

/** @param {import('estree').Expression | null | undefined} init */
const takesConnection = (init) =>
  init != null &&
  ((init.type === 'CallExpression' && init.callee.type === 'Identifier' && init.callee.name === 'dbOf') ||
    (init.type === 'MemberExpression' && !init.computed && init.property.type === 'Identifier' && init.property.name === 'db'));

/**
 * @param {import('estree').Pattern} id
 * @param {string} name
 */
const pickedAsDb = (id, name) =>
  id.type === 'ObjectPattern' &&
  id.properties.some((p) => p.type === 'Property' && !p.computed && p.key.type === 'Identifier' && p.key.name === 'db' && p.value.type === 'Identifier' && p.value.name === name);

/** @type {import('eslint').Rule.RuleModule} */
const dbAfterOutside = {
  meta: {
    type: 'problem',
    docs: { description: 'A database connection taken before context.outside is not used after it: read it again (dbOf(context))' },
    schema: [],
    messages: {
      stale:
        "'{{name}}' was taken before this function's context.outside call, which gives that connection back to the pool: after the call it is no longer this call's transaction. Read the connection again here (dbOf(context) or context.db).",
    },
  },
  create(context) {
    const source = context.sourceCode;
    return {
      CallExpression(node) {
        const { callee } = node;
        if (callee.type !== 'MemberExpression' || callee.computed || callee.property.type !== 'Identifier' || callee.property.name !== 'outside') return;
        const [, end] = node.range ?? [0, 0];
        const [start] = node.range ?? [0, 0];
        let scope = source.getScope(node);
        const reported = new Set();
        for (;;) {
          for (const variable of scope.variables) {
            const taken = variable.defs.some((def) => def.type === 'Variable' && def.node.type === 'VariableDeclarator' && (def.node.range?.[1] ?? 0) < start && (takesConnection(def.node.init) || pickedAsDb(def.node.id, variable.name)));
            if (!taken) continue;
            const setAgain = variable.references.filter((r) => r.isWrite() && (r.identifier.range?.[0] ?? 0) > end).map((r) => r.identifier.range?.[0] ?? 0);
            for (const reference of variable.references) {
              const at = reference.identifier.range?.[0] ?? 0;
              if (at <= end || reported.has(reference.identifier) || reference.isWrite() || setAgain.some((set) => set < at)) continue;
              reported.add(reference.identifier);
              context.report({ node: reference.identifier, messageId: 'stale', data: { name: variable.name } });
            }
          }
          if (scope.type === 'function' || scope.upper === null) break;
          scope = scope.upper;
        }
      },
    };
  },
};

export default dbAfterOutside;
