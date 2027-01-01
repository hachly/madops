// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export const UNSET_NEUTRAL_DOMAIN = 'brand-host.invalid';

export function routable(host: string): boolean {
  const name = host.trim().toLowerCase().replace(/\.$/, '');
  return name !== '' && name !== 'invalid' && !name.endsWith('.invalid');
}
