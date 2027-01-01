// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

const CALL = /tenancy\.sub_account_ids\(\)/g;
const ONCE_BEFORE = /(?:\bSELECT\s+|\bSELECT\s+unnest\s*\(\s*)$/i;

/** @param {string} text */
function perRow(text) {
  for (const m of text.matchAll(CALL)) {
    if (!ONCE_BEFORE.test(text.slice(0, m.index))) return true;
  }
  return false;
}

/** @type {import('eslint').Rule.RuleModule} */
const reachOnce = {
  meta: {
    type: 'problem',
    docs: { description: "SQL reads the tenant's reach once per statement, never per row" },
    schema: [],
    messages: {
      perRow:
        "tenancy.sub_account_ids() here runs once per row, each call checking the seal and reading the reach again: write x = ANY ((SELECT tenancy.sub_account_ids())::uuid[]), which reads it once per statement.",
    },
  },
  create(context) {
    return {
      Literal(node) {
        if (typeof node.value === 'string' && perRow(node.value)) context.report({ node, messageId: 'perRow' });
      },
      TemplateLiteral(node) {
        if (node.quasis.some((q) => perRow(q.value.cooked ?? q.value.raw))) context.report({ node, messageId: 'perRow' });
      },
    };
  },
};

export default reachOnce;
