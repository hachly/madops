// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export function neutralPortalHost(neutralHost: string): string {
  const dot = neutralHost.indexOf('.');
  return dot === -1 ? `${neutralHost}-portal` : `${neutralHost.slice(0, dot)}-portal${neutralHost.slice(dot)}`;
}

export const SIGNED_OUT = 'You are not signed in, or your session ended. Sign in again.';

export const LINK_GONE = 'The address may be incomplete, or the link was replaced. Ask whoever sent it for a new one.';
