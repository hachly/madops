// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { rolldown, type Plugin } from 'rolldown';
import { NO_HOSTS, type CodeLimits, type CodeRuntime } from '@mados/code-runtime';
import { browserFile } from '../browser-scripts.ts';
import type { ComponentInfo } from '../components.ts';
import { isSitePackage } from '../components.ts';
import { StylesFailure, tailwindCss, usesTailwind } from './packages.ts';
import type { BuiltFile, RenderInputs } from './render.ts';

const require = createRequire(import.meta.url);

export const BUILD_LIMITS: Partial<CodeLimits> = {
  timeMs: 30_000,
  memoryBytes: 768 * 1024 * 1024,
  heapMb: 512,
  outputBytes: 40 * 1024 * 1024,
  printLines: 50,
};

export class BuildFailure extends Error {
  readonly component: string | null;
  readonly before: boolean;
  constructor(message: string, component: string | null = null, before = false) {
    super(message);
    this.component = component;
    this.before = before;
  }
}

const exportNames = (module: string) => Object.keys(require(module) as Record<string, unknown>).filter((k) => /^[A-Za-z_$][\w$]*$/.test(k) && k !== 'default');
const REACT_NAMES = exportNames('react');
const REACT_DOM_NAMES = exportNames('react-dom');
const ANCHOR = fileURLToPath(import.meta.url);
const REACT_IDS = ['react', 'react/jsx-runtime', 'react-dom', 'react-dom/client'] as const;

function projectPlugin(files: Readonly<Record<string, string>>, react: 'shim' | 'real'): Plugin {
  const reactPaths: Record<string, string> | null = react === 'real' ? Object.fromEntries(REACT_IDS.map((id) => [id, require.resolve(id)])) : null;
  return {
    name: 'sites-project',
    async resolveId(id, importer) {
      if (id === '\0entry') return id;
      if (reactPaths && Object.hasOwn(reactPaths, id)) return reactPaths[id];
      if (react === 'shim' && (REACT_IDS as readonly string[]).includes(id)) return id === 'react-dom/client' ? '\0react-dom' : `\0${id}`;
      if (importer !== undefined && importer.includes('node_modules')) return null;
      if (isSitePackage(id)) {
        const found = await this.resolve(id, ANCHOR, { skipSelf: true });
        if (found) return found;
      }
      const name = /^\.\/([A-Z][A-Za-z0-9]*)(?:\.(?:tsx|jsx))?$/.exec(id)?.[1] ?? /^components\/([A-Z][A-Za-z0-9]*)\.(?:tsx|jsx)$/.exec(id)?.[1];
      if (name !== undefined) {
        const path = [`components/${name}.tsx`, `components/${name}.jsx`].find((p) => Object.hasOwn(files, p));
        if (path !== undefined) return `\0project:${path}`;
      }
      throw new BuildFailure(
        `"${id}" cannot be imported${importer ? ` (in ${importer.replace('\0project:', '')})` : ''}: a component imports only react, the project's other components and the site packages (sites.components.list names them).`,
        null,
        true,
      );
    },
    load(id) {
      if (id === '\0react') return `const R = globalThis.__site.React; export default R; export const { ${REACT_NAMES.join(', ')} } = R;`;
      if (id === '\0react/jsx-runtime') return 'const J = globalThis.__site.jsx; export const { jsx, jsxs, Fragment } = J;';
      if (id === '\0react-dom') return `const D = globalThis.__site.ReactDOM; export default D; export const { ${REACT_DOM_NAMES.join(', ')} } = D;`;
      if (id.startsWith('\0project:')) {
        const path = id.slice('\0project:'.length);
        return { code: files[path] ?? '', moduleType: path.endsWith('.jsx') ? 'jsx' : 'tsx' };
      }
      return null;
    },
  };
}

async function bundle(entry: string, plugin: Plugin, options: { name: string; format: 'iife' | 'esm'; minify: boolean }): Promise<string> {
  const virtual: Plugin = {
    name: 'sites-entry',
    resolveId: (id) => (id === '\0entry' ? id : null),
    load: (id) => (id === '\0entry' ? entry : null),
  };
  try {
    const built = await rolldown({
      input: '\0entry',
      platform: 'browser',
      logLevel: 'silent',
      resolve: { conditionNames: ['production', 'browser', 'import', 'module', 'default'] },
      transform: { define: { 'process.env.NODE_ENV': '"production"', 'process.env': '{"NODE_ENV":"production"}' } },
      plugins: [virtual, plugin],
    });
    const out = await built.generate({ format: options.format, name: options.name, minify: options.minify, exports: 'named' });
    await built.close();
    const chunk = out.output[0];
    return chunk.type === 'chunk' ? chunk.code : '';
  } catch (error) {
    if (error instanceof BuildFailure) throw error;
    const cause = (error as { errors?: unknown[] }).errors?.find((e): e is BuildFailure => e instanceof BuildFailure);
    if (cause) throw cause;
    const message = String((error as Error).message).replace(/\0project:/g, '');
    const refused = /cannot be imported[^\n]*/.exec(message)?.[0];
    throw new BuildFailure(refused ? `"${refused}` : `The components did not bundle: ${message.split('\n').slice(0, 3).join(' ')}`, null, true);
  }
}

export interface BuildJob {
  tenant: string;
  files: Readonly<Record<string, string>>;
  components: ReadonlyMap<string, ComponentInfo>;
  used: ReadonlySet<string>;
  inputs: Omit<RenderInputs, 'islands'>;
}

export interface BuildResult {
  files: Record<string, BuiltFile>;
  meteredMs: number;
}

export async function editorComponents(files: Readonly<Record<string, string>>, names: readonly string[]): Promise<string> {
  const imports = names.map((name, i) => `import C${i} from './${name}';`).join('\n');
  const entry = `import { createElement } from 'react';\nimport { createRoot } from 'react-dom/client';\n${imports}\nconst all = { ${names.map((name, i) => `${JSON.stringify(name)}: C${i}`).join(', ')} };\nconst roots = new WeakMap();\nexport function mount(el, name, props) {\n  const C = all[name];\n  if (!C) return false;\n  let root = roots.get(el);\n  if (!root) { root = createRoot(el); roots.set(el, root); }\n  root.render(createElement(C, props));\n  return true;\n}\nexport function unmount(el) {\n  const root = roots.get(el);\n  if (root) { roots.delete(el); setTimeout(() => root.unmount(), 0); }\n}\n`;
  return bundle(entry, projectPlugin(files, 'real'), { name: 'components', format: 'esm', minify: true });
}

export async function buildSite(codeRuntime: CodeRuntime, job: BuildJob): Promise<BuildResult> {
  const names = [...job.components.keys()].filter((name) => job.used.has(name)).sort();
  const imports = names.map((name, i) => `import C${i} from './${name}';`).join('\n');
  const map = `export default { ${names.map((name, i) => `${JSON.stringify(name)}: C${i}`).join(', ')} };`;
  const componentCode = names.length > 0 ? await bundle(`${imports}\n${map}`, projectPlugin(job.files, 'shim'), { name: '__sitesComponents', format: 'iife', minify: false }) : 'var __sitesComponents = { default: {} };';
  const source = `${(await browserFile('runtime')).toString('utf8')}\n${componentCode}\nfunction main(inputs) {\n  try { return { ok: true, files: __site.renderSite(inputs, __sitesComponents.default) }; }\n  catch (error) { return { ok: false, error: String(error && error.message || error), component: (error && error.component) || null }; }\n}\n`;
  const inputs: RenderInputs = { ...job.inputs, islands: names };
  if (usesTailwind(inputs.code.css)) {
    try {
      inputs.code = { ...inputs.code, css: await tailwindCss(inputs.code.css ?? '', job.files) };
    } catch (error) {
      throw new BuildFailure(error instanceof StylesFailure ? error.message : `The site's Tailwind CSS did not compile: ${String((error as Error).message).split('\n')[0]}`, null, true);
    }
  }
  const result = await codeRuntime.run({
    tenant: job.tenant,
    source,
    inputs: inputs as unknown as Record<string, unknown>,
    secrets: {},
    reach: NO_HOSTS,
    callTool: () => Promise.reject(new Error('A build calls no tools.')),
    limits: BUILD_LIMITS,
  });
  if (!result.ok || result.outputs === null) {
    const why = result.limit === 'time' ? 'it ran past its time limit' : result.limit === 'memory' ? 'it used more memory than a build may' : result.limit === 'output' ? 'its pages are larger than a build may write' : (result.error ?? 'it stopped');
    throw new BuildFailure(`The build failed: ${why}.`);
  }
  const outputs = result.outputs as { ok?: boolean; files?: Record<string, BuiltFile>; error?: string; component?: string | null };
  if (outputs.ok !== true || !outputs.files) throw new BuildFailure(outputs.error ?? 'The build failed.', outputs.component ?? null);
  const files = outputs.files;
  if (names.length > 0) {
    const client = `import { createElement } from 'react';\nimport { hydrateRoot } from 'react-dom/client';\n${imports}\nconst all = { ${names.map((name, i) => `${JSON.stringify(name)}: C${i}`).join(', ')} };\nfor (const el of document.querySelectorAll('[data-island]')) {\n  const C = all[el.getAttribute('data-island')];\n  if (C) hydrateRoot(el, createElement(C, JSON.parse(el.getAttribute('data-props') || '{}')));\n}\n`;
    files['assets/islands.js'] = { contentType: 'text/javascript; charset=utf-8', body: await bundle(client, projectPlugin(job.files, 'real'), { name: 'islands', format: 'esm', minify: true }) };
  }
  return { files, meteredMs: result.meteredMs };
}
