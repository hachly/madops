// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Rule } from 'eslint';
import { classListProblems, RAW_COLOUR } from './classes.ts';

interface AnyNode {
  type: string;
  [key: string]: unknown;
}

const CLASS_FUNCTIONS = new Set(['cn', 'clsx', 'cx', 'cva', 'twMerge', 'twJoin']);
const KEYS_ARE_CLASSES = new Set(['cn', 'clsx', 'cx', 'twJoin']);
const TEXT_ATTRIBUTES = new Set(['aria-label', 'aria-description', 'aria-placeholder', 'title', 'placeholder', 'alt', 'label']);
const TEXT_PROPERTIES = new Set(['title', 'label', 'placeholder', 'description', 'hint', 'heading', 'help', 'caption', 'text', 'keywords']);
const WORD = /\p{L}{2,}/u;
const PROSE = /^\p{Lu}\p{Ll}+[^\p{Lu}]*$|\p{L},? \p{L}/u;

function isNode(value: unknown): value is AnyNode {
  return typeof value === 'object' && value !== null && typeof (value as { type?: unknown }).type === 'string';
}

function nameOf(node: unknown): string | null {
  if (!isNode(node)) return null;
  if (node.type === 'Identifier' || node.type === 'JSXIdentifier') return typeof node['name'] === 'string' ? node['name'] : null;
  if (node.type === 'MemberExpression') return nameOf(node['property']);
  return null;
}

function eachClassString(node: unknown, keysAreClasses: boolean, visit: (text: string, at: AnyNode) => void): void {
  if (!isNode(node)) return;
  switch (node.type) {
    case 'Literal':
      if (typeof node['value'] === 'string') visit(node['value'], node);
      return;
    case 'TemplateLiteral':
      for (const quasi of node['quasis'] as AnyNode[]) {
        const value = quasi['value'] as { cooked?: string | null; raw: string };
        visit(value.cooked ?? value.raw, quasi);
      }
      for (const expression of node['expressions'] as unknown[]) eachClassString(expression, keysAreClasses, visit);
      return;
    case 'JSXExpressionContainer':
    case 'TSAsExpression':
    case 'TSSatisfiesExpression':
    case 'ChainExpression':
      eachClassString(node['expression'], keysAreClasses, visit);
      return;
    case 'ConditionalExpression':
      eachClassString(node['consequent'], keysAreClasses, visit);
      eachClassString(node['alternate'], keysAreClasses, visit);
      return;
    case 'LogicalExpression':
    case 'BinaryExpression':
      eachClassString(node['left'], keysAreClasses, visit);
      eachClassString(node['right'], keysAreClasses, visit);
      return;
    case 'ArrayExpression':
      for (const element of node['elements'] as unknown[]) eachClassString(element, keysAreClasses, visit);
      return;
    case 'ObjectExpression':
      for (const property of node['properties'] as AnyNode[]) {
        if (property.type !== 'Property') continue;
        if (keysAreClasses) eachClassString(property['key'], keysAreClasses, visit);
        eachClassString(property['value'], keysAreClasses, visit);
      }
      return;
    case 'CallExpression': {
      const callee = nameOf(node['callee']);
      if (!callee || !CLASS_FUNCTIONS.has(callee)) return;
      for (const arg of node['arguments'] as unknown[]) eachClassString(arg, KEYS_ARE_CLASSES.has(callee), visit);
      return;
    }
    default:
      return;
  }
}

function eachShownString(node: unknown, visit: (at: AnyNode, text: string) => void): void {
  if (!isNode(node)) return;
  switch (node.type) {
    case 'Literal':
      if (typeof node['value'] === 'string' && PROSE.test(node['value'])) visit(node, node['value']);
      return;
    case 'TemplateLiteral': {
      const text = (node['quasis'] as AnyNode[]).map((q) => (q['value'] as { raw: string }).raw).join('…');
      if (PROSE.test(text)) visit(node, text);
      return;
    }
    case 'ArrayExpression':
      for (const element of node['elements'] as unknown[]) eachShownString(element, visit);
      return;
    case 'ConditionalExpression':
      eachShownString(node['consequent'], visit);
      eachShownString(node['alternate'], visit);
      return;
    case 'LogicalExpression':
      eachShownString(node['left'], visit);
      eachShownString(node['right'], visit);
      return;
    default:
      return;
  }
}

const noRawStyles: Rule.RuleModule = {
  meta: {
    type: 'problem',
    docs: { description: 'Styles come only from the design tokens: no raw colours, one-off values or left/right classes' },
    schema: [],
  },
  create(context) {
    const report = (node: AnyNode, message: string) => context.report({ node: node, message });
    const checkClasses = (expression: unknown, keysAreClasses: boolean) =>
      eachClassString(expression, keysAreClasses, (text, at) => {
        for (const problem of classListProblems(text)) report(at, problem);
      });
    const checkColour = (text: string, node: AnyNode) => {
      if (RAW_COLOUR.test(text)) {
        report(node, 'Raw colour. Use a token: a utility such as bg-surface, or var(--surface) in CSS. Brand colours arrive through brandStyleSheet()');
      }
    };

    return {
      Literal(node) {
        if (typeof node.value === 'string') checkColour(node.value, node as unknown as AnyNode);
      },
      TemplateElement(node) {
        checkColour(node.value.cooked ?? node.value.raw, node as unknown as AnyNode);
      },
      CallExpression(node) {
        const callee = nameOf(node.callee);
        if (!callee || !CLASS_FUNCTIONS.has(callee)) return;
        const parent = (node as unknown as { parent?: AnyNode }).parent;
        if (parent?.type === 'CallExpression' && CLASS_FUNCTIONS.has(nameOf(parent['callee']) ?? '')) return;
        if (parent?.type === 'JSXExpressionContainer') return;
        for (const arg of node.arguments) checkClasses(arg, KEYS_ARE_CLASSES.has(callee));
      },
      JSXAttribute(raw: unknown) {
        const node = raw as AnyNode;
        const name = nameOf(node['name']);
        if (name === 'className' || name === 'class') {
          checkClasses(node['value'], true);
          return;
        }
        if (name !== 'style') return;
        const value = node['value'];
        let expression = isNode(value) && value.type === 'JSXExpressionContainer' ? value['expression'] : null;
        while (isNode(expression) && (expression.type === 'TSAsExpression' || expression.type === 'TSSatisfiesExpression')) {
          expression = expression['expression'];
        }
        const onlyVariables =
          isNode(expression) &&
          expression.type === 'ObjectExpression' &&
          (expression['properties'] as AnyNode[]).every((p) => {
            const key = p['key'];
            return p.type === 'Property' && isNode(key) && key.type === 'Literal' && String(key['value']).startsWith('--');
          });
        if (!onlyVariables) {
          report(node, 'Inline style. Use token utilities in className; style may only pass CSS variables, such as { "--progress": value }');
        }
      },
    };
  },
};

const noLiteralText: Rule.RuleModule = {
  meta: {
    type: 'problem',
    docs: { description: 'Every word comes from the translation files' },
    schema: [],
  },
  create(context) {
    const report = (node: AnyNode, text: string) =>
      context.report({
        node: node,
        message: `"${text.trim().slice(0, 40)}" is written into the markup. Words come from the translation files: use t('...') or take the text as a prop`,
      });
    return {
      JSXText(raw: unknown) {
        const node = raw as AnyNode;
        const text = typeof node['value'] === 'string' ? node['value'] : '';
        if (WORD.test(text)) report(node, text);
      },
      JSXExpressionContainer(raw: unknown) {
        const node = raw as AnyNode;
        if (isNode(node['parent']) && node['parent'].type !== 'JSXAttribute') eachShownString(node['expression'], report);
      },
      JSXAttribute(raw: unknown) {
        const node = raw as AnyNode;
        const name = nameOf(node['name']);
        const value = node['value'];
        if (!name || !TEXT_ATTRIBUTES.has(name) || !isNode(value)) return;
        const literal = value.type === 'JSXExpressionContainer' ? value['expression'] : value;
        if (isNode(literal) && literal.type === 'Literal') {
          if (typeof literal['value'] === 'string' && WORD.test(literal['value'])) report(literal, literal['value']);
        } else eachShownString(literal, report);
      },
      Property(raw: unknown) {
        const node = raw as AnyNode;
        if (TEXT_PROPERTIES.has(nameOf(node['key']) ?? '')) eachShownString(node['value'], report);
      },
    };
  },
};

const plugin = {
  meta: { name: 'design' },
  rules: { 'no-raw-styles': noRawStyles, 'no-literal-text': noLiteralText },
};

export default plugin;
