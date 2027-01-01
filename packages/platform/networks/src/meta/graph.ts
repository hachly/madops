// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHmac } from 'node:crypto';

export function appSecretProof(appSecret: string, token: string): string {
  return createHmac('sha256', appSecret).update(token, 'utf8').digest('hex');
}
