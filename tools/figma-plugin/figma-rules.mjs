// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import * as figma from '@figma/eslint-plugin-figma-plugins';
import { defineConfig } from 'eslint/config';
import tseslint from 'typescript-eslint';

export default defineConfig({
  files: ['figma/**/*.ts'],
  languageOptions: { parser: tseslint.parser, parserOptions: { projectService: true, tsconfigRootDir: import.meta.dirname } },
  plugins: { '@figma/figma-plugins': figma },
  rules: figma.flatConfigs.recommended.rules,
});
