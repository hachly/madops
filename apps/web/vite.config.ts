// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

/// <reference types="node" />

import { native } from '@mados/shared/native';
import tailwindcss from '@tailwindcss/vite';
import react from '@vitejs/plugin-react';
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { defineConfig } from 'vite';
import { screenMessages } from './messages.ts';

function worktreePort(name: 'PORT_API' | 'PORT_FAKES'): number | null {
  const fromEnv = process.env[name];
  if (fromEnv) return Number(fromEnv);
  const envFile = fileURLToPath(new URL('../../.env.worktree', import.meta.url));
  const line = existsSync(envFile) ? new RegExp(`^${name}=(\\d+)$`, 'm').exec(readFileSync(envFile, 'utf8')) : null;
  return line?.[1] ? Number(line[1]) : null;
}

const prefetchModule = (file: string) => file.startsWith('assets/prefetch-');
const apiPort = worktreePort('PORT_API');
const fakesPort = worktreePort('PORT_FAKES');

export default defineConfig(({ mode }) => ({
  plugins: [
    screenMessages(), react(), tailwindcss(),
    {
      name: 'early-reads',
      apply: 'build',
      buildStart() {
        this.emitFile({ type: 'chunk', id: fileURLToPath(new URL('./src/api/early.ts', import.meta.url)), name: 'early' });
      },
      transformIndexHtml(_html, { bundle }) {
        const early = Object.values(bundle ?? {}).find((chunk) => chunk.type === 'chunk' && chunk.name === 'early');
        if (early?.type !== 'chunk') return [];
        return [
          ...early.imports.filter(prefetchModule).map((file) => ({
            tag: 'link', attrs: { rel: 'modulepreload', crossorigin: true, fetchpriority: 'high', href: `/${file}` }, injectTo: 'head-prepend' as const,
          })),
          { tag: 'script', attrs: { type: 'module', async: true, fetchpriority: 'high', src: `/${early.fileName}` }, injectTo: 'head-prepend' },
        ];
      },
    },
    {
      name: 'precompress',
      apply: 'build',
      writeBundle({ dir }) {
        if (dir) native?.packAssets(join(dir, 'assets'));
      },
    },
  ],
  build: {
    target: 'es2024',
    sourcemap: true,
    modulePreload: {
      resolveDependencies: (_file, files, { hostType }) => hostType === 'html' ? files.filter((file) => !prefetchModule(file)) : files,
    },
    rolldownOptions: {
      output: {
        codeSplitting: {
          groups: [
            { name: 'prefetch', test: /[\\/]src[\\/](api[\\/]route-reads|i18n[\\/]device-clock|routes[\\/](screens|tabs|deferred))\.ts$/, priority: 9 },
            { name: 'navigation', test: /apps[\\/]web[\\/]src[\\/](?!main\.tsx$|locales|api[\\/]early\.ts$)/, tags: ['$initial'], includeDependenciesRecursively: false, priority: 7 },
            { name: 'base-ui', test: /(?:node_modules|packages[\\/](?:ui|shared)|locales)[\\/]/, tags: ['$initial'], priority: 6, includeDependenciesRecursively: false },
            { name: 'template-controls', test: /apps[\\/]web[\\/]src[\\/]shared[\\/]templates[\\/](?:(?:template-field|registry)\.|kinds[\\/])/, priority: 3, includeDependenciesRecursively: false },
            { name: 'workspace-tools', test: /src[\\/](?:shell[\\/](?:workspace-destination|assistant-panel)|account[\\/]announcement-banners|shared[\\/]approval-selection|conversations[\\/]inbox-state|records[\\/](?:routes|recent))\./, priority: 4, includeDependenciesRecursively: false },
            { name: 'list-controls', test: /apps[\\/]web[\\/]src[\\/]shared[\\/](?:people|business-zone|create-dialog|tag-picker|list-search|contact-avatar|use-phone|pipeline-picker)\./, priority: 3, includeDependenciesRecursively: false },
            { name: 'calendar-controls', test: /apps[\\/]web[\\/]src[\\/]automation[\\/]calendars[\\/](?:calendar-words|date-input|parts|types)\./, priority: 3, includeDependenciesRecursively: false },
            { name: 'schedule-controls', test: /apps[\\/]web[\\/]src[\\/]shared[\\/](?:zone-picker|calendar-picker|repeat-editor)\./, priority: 3, includeDependenciesRecursively: false },
            { name: 'record-values', test: /apps[\\/]web[\\/]src[\\/](?:records[\\/](?:values|list-steps|page[\\/]editable)|shared[\\/]markdown)\./, priority: 3, includeDependenciesRecursively: false },
            { name: 'record-list', test: /apps[\\/]web[\\/]src[\\/](?:records[\\/]list[\\/](?:record-list|bulk-actions|row-cards|columns-sheet|list-search))\./, priority: 3, includeDependenciesRecursively: false },
            { name: 'record-filters', test: /apps[\\/]web[\\/]src[\\/]records[\\/]list[\\/](?:filter-builder|field-groups|linked-fields|sort-button|smart-lists)\./, priority: 3, includeDependenciesRecursively: false },
            { name: (id) => `language-${/locales[\\/](\w+)/.exec(id)?.[1] ?? 'other'}`, debugName: 'language', test: /[\\/]src[\\/]locales[\\/](?!en[\\/])/, priority: 40 },
            { name: 'react', test: /node_modules[\\/](react|react-dom|scheduler)[\\/]/, priority: 30 },
            { name: 'router', test: /node_modules[\\/](@tanstack[\\/](react-router|router-core|history|react-store|store)|use-sync-external-store|tiny-invariant|tiny-warning|cookie-es|seroval|seroval-plugins)[\\/]/, priority: 20 },
            { name: 'zod-core', test: /[\\/]zod[\\/]v4[\\/]core[\\/]core\.js$|[\\/]shared[\\/]src[\\/]zod-jitless\.ts$/, priority: 28 },
            { name: 'zod', test: /node_modules[\\/]zod[\\/]/, priority: 25 },
            { name: 'actions', test: /apps[\\/]web[\\/]src[\\/]shared[\\/]actions\.ts$/, priority: 3 },
            { name: 'icons', test: /node_modules[\\/]lucide-react[\\/]/, tags: ['$initial'], priority: 10 },
            { name: 'more-icons', test: /node_modules[\\/]lucide-react[\\/]/, minShareCount: 2, includeDependenciesRecursively: false, priority: 8 },
          ],
        },
      },
    },
  },
  server: {
    proxy: {
      ...(apiPort ? { '/api': { target: `http://127.0.0.1:${apiPort}`, rewrite: (path: string) => path.replace(/^\/api/, '') } } : {}),
      ...(apiPort ? { '^/(?:partner[.]js|partner/(?:visit|connection)|r/[^/?]+(?:/qr[.]svg|/)?)(?:[?]|$)': { target: `http://127.0.0.1:${apiPort}` } } : {}),
      ...(apiPort ? { '/oauth/': { target: `http://127.0.0.1:${apiPort}` }, '/idps/': { target: `http://127.0.0.1:${apiPort}` }, '/data-exports/': { target: `http://127.0.0.1:${apiPort}` } } : {}),
      ...(apiPort ? { '/connection/': { target: `http://127.0.0.1:${mode === 'demo' ? fakesPort : apiPort}`, ws: true } } : {}),
      ...(fakesPort ? { '/__dev/sign-in': { target: `http://127.0.0.1:${fakesPort}`, rewrite: (path: string) => path.replace(/^\/__dev\/sign-in/, '') } } : {}),
    },
  },
}));
