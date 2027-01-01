// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

/**
 * @param {import('estree').Node | null | undefined} node
 * @param {string} name
 */
const isMember = (node, name) => node?.type === 'MemberExpression' && !node.computed && node.property.type === 'Identifier' && node.property.name === name;

/**
 * @param {import('estree').Node} node
 * @param {string} name
 */
const isCallOf = (node, name) => node.type === 'CallExpression' && isMember(node.callee, name);

/** @param {import('estree').CallExpression} node */
function bareKind(node) {
  const callee = node.callee;
  if (callee.type !== 'MemberExpression' || callee.computed || callee.property.type !== 'Identifier') return null;
  const name = callee.property.name;
  const object = callee.object;
  if ((name === 'date' || name === 'datetime') && isMember(object, 'iso')) return `z.iso.${name}()`;
  if ((name === 'date' || name === 'datetime') && object.type === 'CallExpression' && isCallOf(object, 'string')) return `z.string().${name}()`;
  if (name === 'date' && isMember(object, 'coerce')) return 'z.coerce.date()';
  if (name === 'regex') {
    const first = node.arguments[0];
    if (first && first.type === 'Literal' && 'regex' in first && first.regex && /^\^\(?\\d\{4\}\)?-/.test(first.regex.pattern)) return 'a year-first regex';
  }
  return null;
}

/** @param {import('estree').CallExpression} node */
function isLaptopToday(node) {
  const [from, to] = node.arguments;
  if (!isCallOf(node, 'slice') || node.callee.type !== 'MemberExpression' || from?.type !== 'Literal' || from.value !== 0 || to?.type !== 'Literal' || to.value !== 10) return false;
  const iso = node.callee.object;
  if (iso.type !== 'CallExpression' || !isCallOf(iso, 'toISOString') || iso.callee.type !== 'MemberExpression') return false;
  const date = iso.callee.object;
  return date.type === 'NewExpression' && date.callee.type === 'Identifier' && date.callee.name === 'Date' && date.arguments.length === 0;
}

/** @param {import('eslint').Rule.Node} node */
function insideWithSaneYears(node) {
  /** @type {import('eslint').Rule.Node | null} */
  let at = node.parent;
  /** @type {import('eslint').Rule.Node} */
  let child = node;
  while (at) {
    if (at.type === 'CallExpression' && at.callee.type === 'Identifier' && at.callee.name === 'withSaneYears' && at.arguments[0] === child) return true;
    child = at;
    at = at.parent;
  }
  return false;
}

/** @type {import('eslint').Rule.RuleModule} */
const boundedDate = {
  meta: {
    type: 'problem',
    docs: { description: 'Date, instant and month schemas are the bounded ones from @mados/shared/local-time, never bare' },
    schema: [],
    messages: {
      bare: '{{kind}} takes any year, and the zone math reads years outside 1900 to 2999 wrongly (0020 became 1920; 0202 failed inside): use BoundedLocalDate, BoundedInstant, BoundedOffsetInstant or BoundedMonth from @mados/shared/local-time, or wrap a schema with its own wording in withSaneYears(schema, what), which refuse such a year in an input saying why.',
      utcToday: 'This is the day in UTC, not the business\'s or the person\'s: use today(zone) from apps/web/src/i18n/format.ts.',
      laptopInput: 'This box is read on the laptop\'s clock: use DateTimeInput from apps/web/src/shared/date-input.tsx, which is given the zone.',
    },
  },
  create(context) {
    if (context.filename.replaceAll('\\', '/').endsWith('packages/shared/src/local-time.ts')) return {};
    const web = context.filename.replaceAll('\\', '/').split('/apps/web/src/')[1];
    return {
      JSXAttribute(/** @type {any} */ node) {
        if (web !== undefined && web !== 'shared/date-input.tsx' && node.name.name === 'type' && node.value?.value === 'datetime-local') context.report({ node, messageId: 'laptopInput' });
      },
      CallExpression(node) {
        if (web !== undefined && isLaptopToday(node)) context.report({ node, messageId: 'utcToday' });
        const kind = bareKind(node);
        if (kind && !insideWithSaneYears(node)) context.report({ node, messageId: 'bare', data: { kind } });
      },
    };
  },
};

export default boundedDate;
