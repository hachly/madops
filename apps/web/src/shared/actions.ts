// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { TOOL_TITLES } from '../api/tools.generated.ts';

export function actionWords(action: string): string {
  return TOOL_TITLES[action] ?? action;
}
