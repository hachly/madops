// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import ts from 'typescript';

/** @param {import('estree').Node} node */
function nullishOf(node) {
  if (node.type === 'Literal' && node.value === null && node.raw === 'null') return 'null';
  if (node.type === 'Identifier' && node.name === 'undefined') return 'undefined';
  return null;
}

/** @type {import('eslint').Rule.RuleModule} */
const nullishMatch = {
  meta: {
    type: 'problem',
    docs: { description: 'Compare a value with the nullish its type holds: null for null, undefined for undefined' },
    schema: [],
    messages: {
      mismatch: 'This compares with {{literal}}, but its type ({{type}}) holds {{held}} and never {{literal}}, so the check never matches. Compare with {{held}}, or use == null for both.',
    },
  },
  create(context) {
    const services = context.sourceCode.parserServices;
    if (!services?.program || !services.esTreeNodeToTSNodeMap) return {};
    /** @type {ts.TypeChecker} */
    const checker = services.program.getTypeChecker();
    return {
      BinaryExpression(node) {
        if (node.operator !== '===' && node.operator !== '!==') return;
        /** @type {[import('estree').Node, import('estree').Node][]} */
        const sides = [
          [node.left, node.right],
          [node.right, node.left],
        ];
        for (const [literal, other] of sides) {
          const compared = nullishOf(literal);
          if (compared === null || nullishOf(other) !== null) continue;
          /** @type {ts.Type} */
          const type = checker.getTypeAtLocation(services.esTreeNodeToTSNodeMap.get(other));
          const parts = type.isUnion() ? type.types : [type];
          const holds = (/** @type {ts.TypeFlags} */ flag) => parts.some((part) => (part.flags & flag) !== 0);
          if (holds(ts.TypeFlags.Any | ts.TypeFlags.Unknown)) continue;
          const [want, other_] = compared === 'null' ? [ts.TypeFlags.Null, ts.TypeFlags.Undefined] : [ts.TypeFlags.Undefined, ts.TypeFlags.Null];
          if (holds(want) || !holds(other_)) continue;
          context.report({
            node,
            messageId: 'mismatch',
            data: { literal: compared, held: compared === 'null' ? 'undefined' : 'null', type: checker.typeToString(type) },
          });
        }
      },
    };
  },
};

export default nullishMatch;
