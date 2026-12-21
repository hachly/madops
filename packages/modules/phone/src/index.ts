// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { TenantDatabase } from '@mados/db';
import { type FilePut } from '@mados/record-core';
import type { Pool } from 'pg';
import type { Carrier } from './carrier.ts';
import { type CallPrices, type Pricing } from './common.ts';
export { monthItem, monthPrice } from './prices.ts';
export { AREA_CODES } from './area-codes.ts';
export { CALL_FALLBACK_ANSWER, CARRIER_SEAM, relayCarrier, simulatedRequirements, type BundleRequirements, type Carrier } from './carrier.ts';
export { campaignMonthItem } from './campaigns.ts';
export { ARREARS_NOTICE_MS, ARREARS_WARN_MS, fundAt, monthStart, nextMonth } from './months.ts';

export interface PhoneOptions {
  pools: { app: Pool };
  db: TenantDatabase;
  carrier: Carrier;
  now?: () => number;
  recordingOrigin?: string;
  scriptOrigin?: string;
  recordingSecret?: string;
  files?: FilePut & { get(place: { accountId: string; subAccountId: string }, key: string): Promise<Buffer | null> };
  links?: { publicUrl(place: { accountId: string; subAccountId: string }, fileId: string): string };
  guidePrice?: (item: string, units: number) => number;
  pricing?: Pricing;
  prices?: () => CallPrices | null;
}
