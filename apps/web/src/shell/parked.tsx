// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { EmptyState } from '@mados/ui';
import { Building2, Database, Handshake, Store, type LucideIcon } from 'lucide-react';
import { createContext, useContext, useMemo, type ReactNode } from 'react';
import { useBoot } from '../api/boot.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';

export type ParkableModule = 'affiliates' | 'prospecting' | 'marketplace' | 'app-backends';

const PARKABLE: Record<ParkableModule, { label: MessageKey; icon: LucideIcon; pages: readonly string[] }> = {
  affiliates: { label: 'marketing.command.affiliates', icon: Handshake, pages: ['p.marketing-affiliates'] },
  prospecting: { label: 'marketing.command.prospecting', icon: Building2, pages: ['p.marketing-prospecting'] },
  marketplace: { label: 'settings.section.marketplace', icon: Store, pages: ['marketplace', 's.marketplace'] },
  'app-backends': { label: 'sites.backend.title', icon: Database, pages: [] },
};

const Parked = createContext<ReadonlySet<string> | undefined>(new Set());

export function ParkedFromBoot({ children }: { children: ReactNode }) {
  const boot = useBoot();
  const list = boot.data ? (boot.data.parked ?? []).join(',') : undefined;
  const parked = useMemo(() => (list === undefined ? undefined : new Set(list.split(',').filter(Boolean))), [list]);
  return <Parked.Provider value={parked}>{children}</Parked.Provider>;
}

export function useParked(module: ParkableModule | null): boolean | undefined {
  const parked = useContext(Parked);
  if (module === null) return false;
  return parked?.has(module);
}

export function useParkedPage(): (key: string) => boolean {
  const parked = useContext(Parked);
  return (key) => parked !== undefined && Object.entries(PARKABLE).some(([module, { pages }]) => parked.has(module) && pages.includes(key));
}

function ParkedPage({ module }: { module: ParkableModule }) {
  const { t } = useApp();
  const { label, icon } = PARKABLE[module];
  return <EmptyState size="page" icon={icon} title={t(label)} action={<p className="text-body text-text-muted">{t('shell.parked.ask')}</p>} data-testid={`parked-page-${module}`} />;
}

export function Unparked({ module, children }: { module: ParkableModule | null; children: ReactNode }) {
  const parked = useParked(module);
  if (parked === undefined) return null;
  return parked && module !== null ? <ParkedPage module={module} /> : <>{children}</>;
}
