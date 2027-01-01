// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { globToRegExp } from './lib.mjs';

/**
 * @typedef {object} Rules
 * @property {{ kind: string, path: string }[]} kinds
 * @property {Record<string, string[]>} mayImport
 * @property {Record<string, string>} fix
 */

/**
 * @typedef {object} Importer
 * @property {string} dir
 * @property {string} name
 * @property {string} short
 * @property {Set<string>} deps
 */

/** @typedef {{ dir: string, name: string, manifest: Record<string, any> }} Target */

/** @returns {Rules} */
export function loadRules(file = fileURLToPath(new URL('./boundaries.json', import.meta.url))) {
  return JSON.parse(readFileSync(file, 'utf8'));
}

/**
 * @param {Rules} rules
 * @param {string} dir
 */
export function kindOf(rules, dir) {
  return rules.kinds.find((k) => globToRegExp(k.path).test(dir))?.kind;
}

/** @param {Record<string, any>} manifest */
export function declaredDeps(manifest) {
  return new Set(
    Object.keys({ ...manifest['dependencies'], ...manifest['devDependencies'], ...manifest['peerDependencies'] }),
  );
}

/**
 * @param {Rules} rules
 * @param {Importer} importer
 * @param {Target} target
 * @param {string} what
 */
function kindProblem(rules, importer, target, what) {
  const fromKind = kindOf(rules, importer.dir);
  const toKind = kindOf(rules, target.dir);
  if (!fromKind) return `${importer.dir} matches no kind in tools/dev/boundaries.json. Add it there`;
  if (!toKind) return `${what}, but ${target.dir} matches no kind in tools/dev/boundaries.json. Add it there`;
  const allowed = rules.mayImport[fromKind] ?? [];
  if (allowed.includes(toKind)) return null;
  const may = allowed.length ? `may import only ${allowed.join(' and ')} packages` : 'may import no other package';
  const who = fromKind === importer.short ? importer.short : `${importer.short} is ${article(fromKind)} package and`;
  return `${what}, ${article(toKind)} package. ${who} ${may}. ${rules.fix[fromKind] ?? ''}`.trim();
}

/** @param {string} kind */
function article(kind) {
  return `${/^[aeiou]/.test(kind) ? 'an' : 'a'} ${kind}`;
}

/**
 * @param {Rules} rules
 * @param {Importer} importer
 * @param {string} specifier
 * @param {Map<string, Target>} byName
 */
export function checkImport(rules, importer, specifier, byName) {
  const [scope, base, ...rest] = specifier.split('/');
  const name = `${scope}/${base}`;
  const target = byName.get(name);
  if (!target) return `imports ${specifier}, which is not a workspace package. Check the name`;
  if (target.name === importer.name) return `imports its own package by name. Use a relative import`;
  const kind = kindProblem(rules, importer, target, `imports ${name}`);
  if (kind) return kind;
  if (rest.length) {
    const exportsField = target.manifest['exports'];
    const subpath = `./${rest.join('/')}`;
    const exported = exportsField && typeof exportsField === 'object' && subpath in exportsField;
    if (!exported) {
      return `imports ${specifier}, a file inside ${name}. Import from ${name} itself and export what you need from its src/index.ts`;
    }
  }
  if (!importer.deps.has(name)) {
    return `imports ${name} without declaring it. Add "${name}": "workspace:*" to dependencies in ${importer.dir}/package.json`;
  }
  return null;
}

/**
 * @param {Rules} rules
 * @param {{ dir: string, name: string, short: string, manifest: Record<string, any> }[]} packages
 * @returns {{ pkg: string, detail: string }[]}
 */
export function checkManifests(rules, packages) {
  const byName = new Map(packages.map((p) => [p.name, p]));
  /** @type {{ pkg: string, detail: string }[]} */
  const problems = [];
  for (const pkg of packages) {
    if (!kindOf(rules, pkg.dir)) {
      problems.push({ pkg: pkg.short, detail: `${pkg.dir} matches no kind in tools/dev/boundaries.json. Add it there` });
      continue;
    }
    const importer = { ...pkg, deps: declaredDeps(pkg.manifest) };
    for (const dep of [...importer.deps].sort()) {
      const target = byName.get(dep);
      if (!target) continue;
      const problem = kindProblem(rules, importer, target, `package.json depends on ${dep}`);
      if (problem) problems.push({ pkg: pkg.short, detail: problem });
    }
  }
  return problems;
}
