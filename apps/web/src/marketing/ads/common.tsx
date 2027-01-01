// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Notice } from '@mados/ui';
import { createContext, useCallback, useContext, type ReactNode } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { today } from '../../i18n/format.ts';
import type { MessageKey } from '../../i18n/translator.ts';
import { mayShow, useMay } from '../../shared/may.tsx';
import { addDays, instantOf } from '../date-range.ts';

export type AdNetworkInfo = ToolOutput<'ad-accounts.networks'>['networks'][number];
export type AdRules = AdNetworkInfo['rules'];
export type AdAccountRow = ToolOutput<'ad-accounts.list'>['adAccounts'][number];
export type AdCampaignRow = ToolOutput<'ad-campaigns.list'>['adCampaigns'][number];
export type AdSetRow = ToolOutput<'ad-sets.list'>['adSets'][number];
export type AdRow = ToolOutput<'ads.list'>['ads'][number];
export type AdFigures = AdCampaignRow['figures'];

export function MakesAdsNote({ account, network, inline = false }: { account: Pick<AdAccountRow, 'makesAds' | 'name'>; network: string; inline?: boolean }) {
  const { t } = useApp();
  if (account.makesAds !== 'no') return null;
  const words = t('marketing.adAccounts.makesAds.no', { network });
  const testId = `ad-account-makes-ads-${account.name}`;
  return inline ? (
    <span className="max-w-64 truncate text-small text-text-muted" title={words} data-testid={testId}>
      {words}
    </span>
  ) : (
    <Notice tone="info" title={words} data-testid={testId} />
  );
}

export const AD_READS = ['ad-campaigns.list', 'ad-campaigns.get', 'ad-sets.list', 'ad-sets.get', 'ads.list', 'ads.get', 'ad-accounts.list', 'ad-templates.list', 'ad-rules.list', 'ad-audiences.list', 'campaigns.list'] as const;

export function useAdNetworks(): { networks: readonly AdNetworkInfo[]; byName: ReadonlyMap<string, AdNetworkInfo>; loading: boolean } {
  const query = useToolQuery('ad-accounts.networks', {});
  const networks = query.data?.networks ?? [];
  return { networks, byName: new Map(networks.map((n) => [n.name, n])), loading: query.loading };
}

type InZone = { network: string; timeZone: string };

export const adDaysIn = (account: InZone | undefined): string | null => (account?.network === 'google-ads' ? account.timeZone : null);

export function adStart(account: InZone, zone: string, day?: string): string {
  const days = adDaysIn(account);
  return instantOf(day ?? addDays(today(days ?? zone), 1), days ? '00:00' : '09:00', days ?? zone);
}

export function useNetworkLabel(): (network: string) => string {
  const { byName } = useAdNetworks();
  return (network) => byName.get(network)?.label ?? network;
}

const DELIVERY_TONE: Record<string, 'neutral' | 'accent' | 'danger' | 'warning' | 'success'> = {
  draft: 'neutral',
  'in-review': 'accent',
  active: 'success',
  held: 'danger',
  paused: 'warning',
  rejected: 'danger',
  ended: 'neutral',
};

export function DeliveryChip({ delivery }: { delivery: string }) {
  const { t } = useApp();
  return (
    <Badge tone={DELIVERY_TONE[delivery] ?? 'neutral'} data-delivery={delivery}>
      {t(`marketing.ads.delivery.${delivery}` as MessageKey)}
    </Badge>
  );
}

export const switchOf = (level: { delivery: string; paused: boolean; adSetId?: string | null }): 'pause' | 'resume' | null =>
  ['draft', 'ended'].includes(level.delivery) || (level.delivery === 'rejected' && 'adSetId' in level) ? null : level.paused ? 'resume' : 'pause';

export function useSwitched(): (paused: boolean, level: { name: string; delivery: string; deliveryReason: string | null }) => string {
  const { t } = useApp();
  return (paused, { name, delivery, deliveryReason }) =>
    paused ? t('ads.campaigns.paused', { name }) : delivery === 'active' ? t('ads.campaigns.resumed', { name }) : t('ads.campaigns.resumedNothing', { name, reason: deliveryReason ?? '' });
}

export function useObjectiveLabel(): (objective: string) => string {
  const { t } = useApp();
  return (objective) => {
    const key = `ads.objective.${objective}` as MessageKey;
    const words = t(key);
    return words === key ? objective : words;
  };
}

const AD_CHANGES = [
  'ad-accounts.connect',
  'ad-leads.sources.list',
  'ad-leads.webhook.prepare',
  'ad-leads.received.list',
  'ad-accounts.update',
  'ad-accounts.disconnect',
  'ad-conversions.configure',
  'ad-audiences.create',
  'ad-audiences.activity.create',
  'ad-audiences.sync',
  'ad-audiences.delete',
  'ad-rules.create',
  'ad-rules.update',
  'ad-templates.create',
  'ad-templates.update',
  'ad-templates.use',
  'ad-campaigns.create',
  'ad-campaigns.draft',
  'ad-campaigns.update',
  'ad-campaigns.pause',
  'ad-campaigns.duplicate',
  'ad-campaigns.delete',
  'ad-sets.create',
  'ad-sets.update',
  'ad-sets.pause',
  'ad-sets.duplicate',
  'ad-sets.delete',
  'ads.create',
  'ads.update',
  'ads.pause',
  'ads.duplicate',
  'ads.delete',
  'ads.publish',
] as const;

const AdMayContext = createContext<(tool: string) => boolean>(() => false);

export function AdMayProvider({ children }: { children: ReactNode }) {
  const { may, probe } = useMay(AD_CHANGES);
  const can = useCallback((tool: string) => may !== undefined && mayShow(may, tool), [may]);
  return (
    <AdMayContext.Provider value={can}>
      {probe}
      {children}
    </AdMayContext.Provider>
  );
}

export function useAdCan(): (tool: string) => boolean {
  return useContext(AdMayContext);
}

export function AdIf({ tool, children }: { tool: string; children: ReactNode }) {
  return useAdCan()(tool) ? children : null;
}

export function refusalDetail(error: ToolCallError | null | undefined): { description?: string } {
  return error && error.code !== 'not_found' ? { description: error.message } : {};
}

export function useAdMoney(): (micros: number | null | undefined, currency: string) => string {
  const { format } = useApp();
  return (micros, currency) => (micros === null || micros === undefined || currency === '' ? '—' : format.micros(Math.round(micros), currency));
}
