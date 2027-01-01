// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

/** @param {any} node */
function unwrap(node) {
  let at = node;
  while (at && (at.type === 'AwaitExpression' || at.type === 'TSAsExpression' || at.type === 'TSNonNullExpression' || at.type === 'ChainExpression' || at.type === 'TSSatisfiesExpression')) {
    at = at.type === 'AwaitExpression' ? at.argument : at.expression;
  }
  return at;
}

/** @param {any} node */
const calleeName = (node) => {
  const callee = node?.type === 'CallExpression' ? node.callee : null;
  if (!callee) return null;
  if (callee.type === 'Identifier') return callee.name;
  if (callee.type === 'MemberExpression' && !callee.computed && callee.property.type === 'Identifier') return callee.property.name;
  return null;
};

/** @param {any} node */
function findRecordsValues(node) {
  const at = unwrap(node);
  if (at?.type !== 'CallExpression' || at.callee.type !== 'MemberExpression' || at.callee.computed) return false;
  if (at.callee.property.type !== 'Identifier' || at.callee.property.name !== 'values') return false;
  return calleeName(unwrap(at.callee.object)) === 'findRecords';
}

/** @param {any} node */
function lookedUp(node) {
  const at = unwrap(node);
  if (findRecordsValues(at)) return true;
  return at?.type === 'ArrayExpression' && at.elements.length === 1 && at.elements[0]?.type === 'SpreadElement' && findRecordsValues(at.elements[0].argument);
}

/** @type {import('eslint').Rule.RuleModule} */
const recordVisibility = {
  meta: {
    type: 'problem',
    docs: { description: "Whether a caller sees a Record is record-core's to say (seenIds, seesRecord, visibleRecord, unseenIds), by each kind's own rule" },
    schema: [],
    messages: {
      lookedUp:
        "Records looked up only to filter by seenIds drop rows about a Record that is gone (from Admins too). Use unseenIds(context, place, ids) from @mados/record-core, leaving out only what is about a Record the caller may not see, or visibleRecord / seesRecord for the one Record the call acts on.",
      raw:
        "isRecordVisible is the shared owner-and-follower rule alone: it skips the kind's own rule, the module switch and a custom object's rights. Use seenIds, seesRecord, visibleRecord or unseenIds from @mados/record-core.",
    },
  },
  create(context) {
    return {
      CallExpression(node) {
        const name = calleeName(node);
        if (name === 'seenIds' && node.arguments.length >= 3 && lookedUp(node.arguments[2])) context.report({ node, messageId: 'lookedUp' });
        if (name === 'isRecordVisible') context.report({ node, messageId: 'raw' });
      },
    };
  },
};

export default recordVisibility;
