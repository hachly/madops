// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';

export function useAiPrice(of: keyof ToolOutput<'ai.prices.get'> | null): (count: number) => string | null {
  const { format } = useApp();
  const price = useToolQuery('ai.prices.get', of === null ? null : {}).data?.[of ?? 'picture'];
  return (count) => (price ? format.unitPrice(Math.round((price.amountMicros * count) / 1000) * 1000, price.currency) : null);
}
