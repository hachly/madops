// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { inspect } from 'node:util';

const SELF = fileURLToPath(import.meta.url);
const ROOT = path.resolve(path.dirname(SELF), '..', '..');
const INCLUDE = ['src/**/*.test.ts', 'test/**/*.test.ts'];

/** @typedef {Parameters<NonNullable<import('vitest/node').Reporter['onTestRunEnd']>>[1]} Errors */

/**
 * @param {Errors[number]} error
 * @param {string} root
 */
function caughtError(error, root) {
  const name = error['type'] === 'Unhandled Rejection' ? 'an unhandled rejection' : error['type'] === 'Uncaught Exception' ? 'an uncaught exception' : 'an unhandled error';
  const frame = error.stacks?.[0];
  const relative = /** @param {string} file */ (file) => path.relative(root, file).split(path.sep).join('/');
  const file = typeof error['VITEST_TEST_PATH'] === 'string' ? relative(error['VITEST_TEST_PATH']) : '';
  const own = Object.entries(error).filter(([key]) => !['type', 'stacks', 'stack', 'VITEST_TEST_NAME', 'VITEST_TEST_PATH'].includes(key) && !(key in Error.prototype));
  const message = error.message ? `${error.name || 'Unknown Error'}: ${error.message}`.split('\n')[0] : inspect(Object.fromEntries(own), { compact: true, breakLength: Infinity });
  return { name, message, file, at: frame ? `${relative(frame.file)}:${frame.line}` : '' };
}

function checkReporters() {
  const { JsonReporter } = /** @type {typeof import('vitest/node')} */ (createRequire(import.meta.url)('vitest/node'));
  class JsonReport extends JsonReporter {
    /** @type {Map<string, { name: string, message: string }[]>} */
    suites = new Map();
    /** @type {ReturnType<typeof caughtError>[]} */
    caught = [];

    /**
     * @override
     * @param {Parameters<InstanceType<typeof JsonReporter>['onTestRunEnd']>[0]} modules
     * @param {Errors} [errors]
     */
    async onTestRunEnd(modules, errors = []) {
      this.caught = errors.map((error) => caughtError(error, this.ctx.config.root));
      this.suites.clear();
      for (const file of modules) {
        const failures = [];
        for (const suite of [file, ...file.children.allSuites()]) {
          for (const error of suite.errors()) {
            failures.push({ name: suite.type === 'suite' ? suite.fullName : '', message: error.message ? [error.name, error.message].filter(Boolean).join(': ') : error.name || 'the suite failed to run' });
          }
        }
        if (failures.length) this.suites.set(file.moduleId, failures);
      }
      await super.onTestRunEnd(modules);
    }

    /**
     * @override
     * @param {string} serialized
     */
    async writeReport(serialized) {
      const report = JSON.parse(serialized);
      report.unhandledErrors = this.caught;
      for (const file of report.testResults) file.suiteFailures = this.suites.get(file.name) ?? [];
      await super.writeReport(JSON.stringify(report));
    }
  }
  return [/** @type {const} */ ('default'), new JsonReport({})];
}

/** @param {string} [packageDir] */
export function testOptions(packageDir = process.cwd()) {
  /** @type {{ include: string[], includeTaskLocation: boolean, setupFiles: string[], reporters: ('default' | import('vitest/node').Reporter)[], outputFile: { json: string }, passWithNoTests?: boolean }} */
  const options = {
    include: INCLUDE,
    includeTaskLocation: true,
    setupFiles: [SELF],
    reporters: checkReporters(),
    outputFile: { json: '.check/vitest.json' },
  };
  const planFile = process.env['CHECK_TEST_PLAN'];
  if (!planFile) return options;
  /** @type {{ packages: Record<string, string[]> }} */
  const plan = JSON.parse(readFileSync(planFile, 'utf8'));
  const dir = path.relative(ROOT, path.resolve(packageDir)).split(path.sep).join('/');
  const files = plan.packages[dir] ?? [];
  return { ...options, include: files.length ? files : ['.check/no-tests-selected'], passWithNoTests: true };
}

const HOLDING = Symbol.for('mados.vitest-plan.holds-primitives');

function holdPrimitives() {
  if (Reflect.get(process, HOLDING)) return;
  Reflect.set(process, HOLDING, true);
  const emit = process.emit.bind(process);
  /**
   * @param {string | symbol} event
   * @param {unknown[]} args
   */
  const holding = (event, ...args) => {
    const [value, ...rest] = args;
    const text = (event === 'unhandledRejection' || event === 'uncaughtException') && process.listenerCount(event) === 1 ? primitiveText(value) : undefined;
    return Reflect.apply(emit, process, [event, ...(text === undefined ? args : [{ message: text }, ...rest])]);
  };
  Reflect.set(process, 'emit', holding);
}

/** @param {unknown} value */
function primitiveText(value) {
  if (value === null) return 'null';
  switch (typeof value) {
    case 'string':
      return value;
    case 'undefined':
    case 'number':
    case 'boolean':
    case 'bigint':
    case 'symbol':
      return String(value);
    default:
      return undefined;
  }
}

if (process.env['VITEST_WORKER_ID'] !== undefined) holdPrimitives();

// The check command builds madops-server even in a temporary workspace for a runner test.
/** @param {string} root */
export function writeServerFixture(root) {
  writeFileSync(path.join(root, 'Cargo.toml'), `[workspace]
[package]
name = "madops-server"
version = "0.0.0"
edition = "2024"
[[bin]]
name = "madops-server"
path = "main.rs"
[features]
harness = []
[profile.server]
inherits = "dev"
`);
  writeFileSync(path.join(root, 'Cargo.lock'), 'version = 4\n\n[[package]]\nname = "madops-server"\nversion = "0.0.0"\n');
  writeFileSync(path.join(root, 'main.rs'), 'fn main() {}\n');
}
