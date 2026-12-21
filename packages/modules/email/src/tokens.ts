// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { signClaims } from '@mados/tools';

export type TokenPurpose = 'unsubscribe' | 'preferences' | 'confirm';

export interface LinkClaims {
  purpose: TokenPurpose;
  accountId: string;
  subAccountId: string;
  address: string;
  emailId: string | null;
  at: number;
}

export function signLink(key: string, claims: LinkClaims): string {
  return signClaims(key, [claims.purpose, claims.accountId, claims.subAccountId, claims.address, claims.emailId, claims.at]);
}
