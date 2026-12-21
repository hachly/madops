// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Millionths } from '../money.ts';

export interface WalletLimits {
  topUpDaily: Millionths;
  clientTopUpDaily: Millionths;
  topUpTaxBps: number;
}
