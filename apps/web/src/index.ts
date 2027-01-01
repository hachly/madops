// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { productName } from '@mados/shared';

export function pageTitle(screen: string, configuredName?: string): string {
  const name = productName(configuredName);
  const trimmed = screen.trim();
  return trimmed ? `${trimmed} · ${name}` : name;
}
