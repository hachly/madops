// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface ScriptFramesOptions {
  domain?: string;
  scheme?: 'https' | 'http';
  devAncestors?: readonly string[];
}
