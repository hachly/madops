// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { type RelaySignInPort } from '@mados/relay';
import { type Runtime } from '@mados/tools';

export interface RelayToolsOptions {
  runtime?: () => Runtime;
  openOwnPayments?: (o: { accountId: string; label: string | null; country: string | null }) => Promise<{ providerAccountId: string; onboardingUrl: string }>;
  signIn?: () => RelaySignInPort | null;
}
