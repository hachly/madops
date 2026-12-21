// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import * as z from 'zod';
import { BoundedInstant } from '@mados/shared/local-time';

export const Instant = BoundedInstant;

export const ChannelKind = z.union([
  z.enum(['sms', 'mms', 'email', 'call', 'whatsapp', 'facebook', 'instagram', 'telegram', 'tiktok', 'live-chat', 'social-comment']),
  z.string().length(45).regex(/^provider:[0-9a-f-]{36}$/),
]);
export type ChannelKind = z.infer<typeof ChannelKind>;

export const WhatsAppStanding = z.object({
  nameStatus: z.enum(['approved', 'available-without-review', 'pending-review', 'declined', 'expired', 'none']).nullable(),
  nameRejection: z.string().nullable(),
  businessVerification: z.enum(['verified', 'pending', 'not-verified', 'rejected', 'expired', 'revoked', 'ineligible', 'failed']).nullable(),
  checkedAt: Instant.nullable(),
});
