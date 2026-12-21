// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { CodeRun, CodeRunResult, CodeRuntime } from '@mados/code-runtime';
import { renderWebPage, type WebPage } from '@mados/pages/web';
import { browserFile, type SCRIPTS } from './browser-scripts.ts';
import { readComponent, type ComponentInfo } from './components.ts';
import { executablesOf } from './executables.ts';
import { readPage } from './import.ts';
import { unpackArchives } from './render/archive.ts';
import { staticFiles, reviewSignals, isolatedHosting } from './render/static.ts';
import { lookProblem } from './render/look.ts';
import { fileFor, LIBRARY_SCRIPTS, WEBINAR_PART, type RenderInputs } from './render/render.ts';
import { buildSite, editorComponents } from './render/sandbox.ts';
import { ICONS, TONES } from './render/sections.ts';

export type CodeRunAsk = Pick<CodeRun, 'tenant' | 'source' | 'inputs' | 'limits'>;

export interface DrawJob {
  tenant: string;
  files: Record<string, string>;
  components: [string, ComponentInfo][];
  used: string[];
  inputs: Omit<RenderInputs, 'islands'>;
}

type Script = (typeof SCRIPTS)[number];

export function createDrawing(runCode: (run: CodeRunAsk) => Promise<CodeRunResult>) {
  const runtime: CodeRuntime = {
    run: ({ tenant, source, inputs, limits }) => runCode({ tenant, source, inputs, ...(limits ? { limits } : {}) }),
    maxMeteredMs: () => 0,
    close: async () => {},
  };
  return {
    buildSite: (job: DrawJob) => buildSite(runtime, { tenant: job.tenant, files: job.files, components: new Map(job.components), used: new Set(job.used), inputs: job.inputs }),
    editorComponents: (files: Record<string, string>, names: string[]) => editorComponents(files, names),
    browserFile: (name: Script) => browserFile(name),
    staticFiles, reviewSignals, isolatedHosting,
    unpackArchives: (archives: { path: string; bytes: string }[]) => {
      const unpacked = unpackArchives(archives.map((archive) => ({ path: archive.path, bytes: Buffer.from(archive.bytes, 'base64') })));
      return { files: unpacked.files.map((file) => [file.path, file.bytes.toString('base64')]), problems: unpacked.problems };
    },
    lookProblem: (value: unknown) => lookProblem(value),
    fileFor: (path: string) => fileFor(path),
    facts: () => ({ icons: ICONS, tones: TONES, webinarPart: WEBINAR_PART, libraryScripts: LIBRARY_SCRIPTS }),
    renderWebPage: (page: WebPage) => renderWebPage(page),
    readComponent: (path: string, source: string) => readComponent(path, source),
    executablesOf: (files: Parameters<typeof executablesOf>[0], formBase: string | null) => [...executablesOf(files, formBase === null ? undefined : (src) => src.trim().startsWith(formBase)).entries()],
    readPage: (html: string, base: string) => readPage(html, new URL(base)),
  };
}

export type Drawing = ReturnType<typeof createDrawing>;
export const DRAWING_METHODS = ['staticFiles', 'reviewSignals', 'isolatedHosting', 'buildSite', 'editorComponents', 'browserFile', 'unpackArchives', 'lookProblem', 'fileFor', 'facts', 'renderWebPage', 'readComponent', 'executablesOf', 'readPage'] as const satisfies readonly (keyof Drawing)[];
