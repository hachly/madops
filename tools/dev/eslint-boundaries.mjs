// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { existsSync } from 'node:fs';
import path from 'node:path';
import { checkImport, declaredDeps, loadRules } from './boundaries.mjs';
import { listPackages, packageOf, toPosix } from './lib.mjs';

const rules = loadRules();

/** @type {Map<string, ReturnType<typeof listPackages>>} */
const workspaces = new Map();

/** @param {string} file */
function findRoot(file) {
  let dir = path.dirname(file);
  while (dir !== path.dirname(dir)) {
    if (existsSync(path.join(dir, 'pnpm-workspace.yaml'))) return dir;
    dir = path.dirname(dir);
  }
  return null;
}

/** @param {string} root */
function packagesIn(root) {
  let packages = workspaces.get(root);
  if (!packages) {
    packages = listPackages(root);
    workspaces.set(root, packages);
  }
  return packages;
}

const CONFIG_FILE = /\.config\.[cm]?[jt]s$/;

/** @type {import('eslint').Rule.RuleModule} */
const boundaries = {
  meta: {
    type: 'problem',
    docs: { description: 'Packages import each other only through the paths tools/dev/boundaries.json allows' },
    schema: [],
  },
  create(context) {
    const file = context.filename;
    const root = findRoot(file);
    if (!root) return {};
    const packages = packagesIn(root);
    const pkg = packageOf(packages, toPosix(path.relative(root, file)));
    if (!pkg) return {};
    const byName = new Map(packages.map((p) => [p.name, p]));
    const importer = { ...pkg, deps: declaredDeps(pkg.manifest) };
    const isConfig = CONFIG_FILE.test(file);

    /**
     * @param {import('estree').Node} node
     * @param {unknown} specifier
     */
    function check(node, specifier) {
      if (typeof specifier !== 'string') return;
      if (specifier.startsWith('@mados/')) {
        const message = checkImport(rules, importer, specifier, byName);
        if (message) context.report({ node, message });
        return;
      }
      if (!specifier.startsWith('.') || !root) return;
      const target = toPosix(path.relative(root, path.resolve(path.dirname(file), specifier)));
      if (target === importer.dir || target.startsWith(`${importer.dir}/`)) return;
      if (isConfig && target.startsWith('tools/dev/')) return;
      context.report({
        node,
        message: `imports ${specifier}, which is outside ${importer.short}. Import the other package by its name, if tools/dev/boundaries.json allows it`,
      });
    }

    return {
      ImportDeclaration: (node) => check(node.source, node.source.value),
      ExportNamedDeclaration: (node) => {
        if (node.source) check(node.source, node.source.value);
      },
      ExportAllDeclaration: (node) => check(node.source, node.source.value),
      ImportExpression: (node) => {
        if (node.source.type === 'Literal') check(node.source, node.source.value);
      },
      CallExpression: (node) => {
        const [first] = node.arguments;
        if (node.callee.type === 'Identifier' && node.callee.name === 'require' && first?.type === 'Literal') {
          check(first, first.value);
        }
      },
    };
  },
};

export default { meta: { name: 'mados' }, rules: { boundaries } };
