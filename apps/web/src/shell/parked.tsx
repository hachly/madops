// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { EmptyState } from '@mados/ui';
import { Building2, Database, Handshake, Lock, Power, Store, type LucideIcon } from 'lucide-react';
import { createContext, useCallback, useContext, useMemo, type ReactNode } from 'react';
import { useAllowed, useBoot } from '../api/boot.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { featureAt, featureLabel, featureReadAt } from './features.ts';
import { pageNeeding } from './menu-pages.ts';

export type ParkableModule = 'affiliates' | 'prospecting' | 'marketplace' | 'app-backends';

const PARKABLE: Record<ParkableModule, { label: MessageKey; icon: LucideIcon; pages: readonly string[] }> = {
  affiliates: { label: 'marketing.command.affiliates', icon: Handshake, pages: ['p.marketing-affiliates'] },
  prospecting: { label: 'marketing.command.prospecting', icon: Building2, pages: ['p.marketing-prospecting'] },
  marketplace: { label: 'settings.section.marketplace', icon: Store, pages: ['marketplace', 's.marketplace'] },
  'app-backends': { label: 'sites.backend.title', icon: Database, pages: [] },
};

const Parked = createContext<ReadonlySet<string> | undefined>(new Set());
const NONE: readonly string[] = [];
const Off = createContext(NONE);

export function ParkedFromBoot({ children }: { children: ReactNode }) {
  const boot = useBoot();
  const list = boot.data ? (boot.data.parked ?? []).join(',') : undefined;
  const parked = useMemo(() => (list === undefined ? undefined : new Set(list.split(',').filter(Boolean))), [list]);
  return (
    <Parked.Provider value={parked}>
      <Off.Provider value={boot.data?.off ?? NONE}>{children}</Off.Provider>
    </Parked.Provider>
  );
}

export function useSwitchedOff(): (path: string) => string | null {
  const off = useContext(Off);
  return useCallback(
    (path) => {
      return [featureAt(path), featureReadAt(path)].find((feature) => feature !== null && off.includes(feature)) ?? null;
    },
    [off],
  );
}

export function SwitchedOffPage({ feature }: { feature: string }) {
  const { t, brand } = useApp();
  return <EmptyState size="page" icon={Power} title={t('shell.off.title', { name: t(featureLabel(feature)) })} description={t('shell.off.ask', { brand: brand.name })} data-testid="switched-off-page" />;
}

export function AllowedPage({ path, search, children }: { path: string; search: string; children: ReactNode }) {
  const { t } = useApp();
  const page = pageNeeding(path, search);
  return (
    <PageNeeds tools={page?.tools ?? NONE} name={page ? t(page.name) : ''}>
      <PageNeeds tools={page?.reads ?? NONE} name={page ? t(page.label) : ''}>
        {children}
      </PageNeeds>
    </PageNeeds>
  );
}

export function PageNeeds({ tools, name, children }: { tools: readonly string[]; name: string; children: ReactNode }) {
  const { t } = useApp();
  const { allowed } = useAllowed(tools.length === 0 ? null : tools);
  if (tools.length === 0 || allowed === undefined || tools.some((tool) => allowed.has(tool))) return children;
  return <EmptyState size="page" icon={Lock} title={t('shell.notAllowed.title', { name })} description={t('shell.notAllowed.ask')} data-testid="not-allowed-page" />;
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
