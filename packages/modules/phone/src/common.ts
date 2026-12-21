// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface Pricing {
  cost(r: { accountId: string; subAccountId: string | null; item: string; quantity: number }): Promise<{ ours: Money; theirs: Money | null }>;
  ours?(accountId: string, asks: readonly { item: string; units: number }[]): Promise<(number | null)[]>;
  client?(accountId: string, subAccountId: string, asks: readonly { item: string; units: number }[]): Promise<(Money | null)[] | null>;
}
export type Money = { amountMicros: number; currency: string };

export interface CallPrices {
  route(service: string, to: string, from: string | null): string | null;
  imports(prefix: string): boolean;
  imported?(scope: string): boolean;
  legApart?(item: string, at: string): boolean;
}
