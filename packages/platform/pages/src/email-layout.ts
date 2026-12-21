// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import mjml, { type MJMLParsingOptions } from 'mjml-core';
import presetCore from 'mjml-preset-core';

export async function htmlOf(source: string): Promise<string> {
  const settings: MJMLParsingOptions & { presets: unknown[] } = { presets: [presetCore], fonts: {}, validationLevel: 'skip', ignoreIncludes: true, keepComments: true };
  return (await mjml.default(source, settings)).html;
}
