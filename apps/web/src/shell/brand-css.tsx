// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useRouterState } from '@tanstack/react-router';
import { useApp } from '../app-context.tsx';
import { scopedBrandCss } from '../brand.ts';

const PROTECTED_SECTIONS = new Set(['api-keys', 'roles', 'staff', 'agency-staff', 'security', 'payment-accounts', 'own-providers', 'brands', 'handover', 'handovers', 'close-account']);
const PROTECTED_SCREENS = new Set(['wallet', 'approvals']);

export function isProtectedPath(pathname: string): boolean {
  const parts = pathname.split('/').filter(Boolean);
  if (parts[0] !== 's') return true;
  const screen = parts[2] ?? '';
  if (PROTECTED_SCREENS.has(screen)) return true;
  return screen === 'settings' && PROTECTED_SECTIONS.has(parts[3] ?? 'preferences');
}

export function BrandCss() {
  const { brand } = useApp();
  const pathname = useRouterState({ select: (state) => state.location.pathname });
  const css = scopedBrandCss(brand.css);
  if (!css || isProtectedPath(pathname)) return null;
  return (
    <style id="brand-css" data-testid="brand-css">
      {css}
    </style>
  );
}
