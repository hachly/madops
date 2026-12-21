// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useMemo } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';

export function useWalletPassChoices<T extends { name: string }>(tools: readonly T[]): readonly T[] {
  const { accountScope } = useApi();
  const { data, error } = useToolQuery('links.list', accountScope ? null : { limit: 0 });
  const available = !error && data?.walletPassesAvailable === true;
  return useMemo(() => tools.filter(({ name }) => {
    if (name === 'links.wallet-passes.sync') return false;
    if (name === 'links.wallet-pass.create' || name === 'links.wallet-passes.get') return available;
    return true;
  }), [tools, available]);
}
