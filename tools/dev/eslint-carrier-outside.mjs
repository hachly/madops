// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

/** @param {import('estree').Node} node */
const nameOf = (node) => (node.type === 'Identifier' ? node.name : node.type === 'MemberExpression' && !node.computed && node.property.type === 'Identifier' ? node.property.name : null);

const OUTSIDE = new Set(['outside', 'fromCarrierAccount']);

/** @type {import('eslint').Rule.RuleModule} */
const carrierOutside = {
  meta: {
    type: 'problem',
    docs: { description: 'The carrier (or a module\'s outside provider) is asked only outside a tool transaction (context.outside)' },
    schema: [
      {
        type: 'object',
        properties: { objects: { type: 'array', items: { type: 'string' } }, methods: { type: 'array', items: { type: 'string' } }, what: { type: 'string' } },
        additionalProperties: false,
      },
    ],
    messages: {
      nested:
        'This tool runs only nested in another call (nestedIn), sharing its transaction, where context.outside runs in place: ask {{what}} from a top-level tool instead (a job on an event this one raises, or the caller before it calls).',
      outside:
        "{{What}} is asked here inside the call's transaction: ask it in work passed to context.outside(...) (or fromCarrierAccount), keeping first what a retry must find, or mark a helper that only runs there with @outside in its doc comment.",
    },
  },
  create(context) {
    const source = context.sourceCode;
    const option = /** @type {{ objects?: string[]; methods?: string[]; what?: string } | undefined} */ (context.options[0]);
    const objects = new Set(option?.objects ?? ['carrier']);
    const methods = option?.methods === undefined ? null : new Set(option.methods);
    const what = option?.what ?? 'the carrier';
    const data = { what, What: what.charAt(0).toUpperCase() + what.slice(1) };
    /** @param {any} fn */
    const markedOutside = (fn) => {
      const holder = fn.type === 'FunctionDeclaration' ? fn : fn.parent?.type === 'VariableDeclarator' ? fn.parent.parent : null;
      const target = holder?.parent?.type === 'ExportNamedDeclaration' ? holder.parent : holder;
      if (!target) return false;
      return source.getCommentsBefore(target).some((c) => c.type === 'Block' && /@outside\b/.test(c.value));
    };
    /** @outside */
    const outsideHelpers = new Set();
    /** @param {any} node */
    const nestedOnlyTool = (node) => {
      for (let at = node.parent; at; at = at.parent) {
        if (at.type !== 'ObjectExpression') continue;
        const keys = at.properties.flatMap((/** @type {any} */ p) => (p.type === 'Property' && !p.computed ? [nameOf(p.key)] : []));
        if (keys.includes('nestedIn') && keys.includes('handler')) return true;
      }
      return false;
    };
    return {
      Program(/** @type {any} */ program) {
        for (const statement of program.body) {
          const declared = statement.type === 'ExportNamedDeclaration' ? statement.declaration : statement;
          if (declared?.type === 'FunctionDeclaration' && declared.id && markedOutside(declared)) outsideHelpers.add(declared.id.name);
          if (declared?.type === 'VariableDeclaration') {
            for (const d of declared.declarations) {
              if (d.id.type === 'Identifier' && (d.init?.type === 'ArrowFunctionExpression' || d.init?.type === 'FunctionExpression') && markedOutside(d.init)) outsideHelpers.add(d.id.name);
            }
          }
        }
      },
      'CallExpression:exit'(/** @type {any} */ node) {
        if (node.callee.type === 'Identifier' && outsideHelpers.has(node.callee.name) && nestedOnlyTool(node)) context.report({ node, messageId: 'nested', data });
      },
      CallExpression(node) {
        const callee = node.callee;
        if (callee.type !== 'MemberExpression' || callee.computed || callee.property.type !== 'Identifier') return;
        if (!objects.has(nameOf(callee.object) ?? '')) return;
        if (methods !== null && !methods.has(callee.property.name)) return;
        if (nestedOnlyTool(node)) {
          context.report({ node, messageId: 'nested', data });
          return;
        }
        /** @type {any} */
        let scope = /** @type {any} */ (node).parent;
        while (scope) {
          if (scope.type === 'FunctionDeclaration' || scope.type === 'FunctionExpression' || scope.type === 'ArrowFunctionExpression') {
            const parent = scope.parent;
            if (parent?.type === 'CallExpression' && parent.arguments.includes(scope) && OUTSIDE.has(nameOf(parent.callee) ?? '')) return;
            if (markedOutside(scope)) return;
          }
          scope = scope.parent;
        }
        context.report({ node, messageId: 'outside', data });
      },
    };
  },
};

export default carrierOutside;
