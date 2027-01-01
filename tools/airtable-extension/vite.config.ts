// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import react from '@vitejs/plugin-react';
import { fileURLToPath } from 'node:url';
import { defineConfig } from 'vite';

export default defineConfig({
  root: fileURLToPath(new URL('./dev', import.meta.url)),
  plugins: [react()],
  resolve: { alias: { events: fileURLToPath(new URL('./dev/emitter.ts', import.meta.url)) } },
  server: { host: '127.0.0.1' },
});
