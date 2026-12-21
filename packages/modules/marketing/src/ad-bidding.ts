// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import * as z from 'zod';

export const BidMicros = z.number().int().positive();
export const Bidding = z.discriminatedUnion('strategy', [
  z.object({ strategy: z.literal('maximize_clicks'), maxCpcMicros: BidMicros.optional() }),
  z.object({ strategy: z.literal('maximize_conversions'), targetCpaMicros: BidMicros.optional() }),
  z.object({ strategy: z.literal('manual_cpc') }),
]);
export const NetworkBidding = z.union([Bidding, z.object({ strategy: z.literal('external'), name: z.string() })]);
export type Bidding = z.output<typeof Bidding>;
export type NetworkBidding = z.output<typeof NetworkBidding>;

export const defaultBidding = { strategy: 'maximize_clicks' } as const;
