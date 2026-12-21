// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, ChoiceCards, Dialog, DialogContent, EmptyState, Icon, Notice } from '@mados/ui';
import { useNavigate } from '@tanstack/react-router';
import { LayoutTemplate, Megaphone, PenLine, Sparkles, type LucideIcon } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { CreateFooter } from '../../shared/create-dialog.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { AD_READS, useAdNetworks, type AdAccountRow } from './common.tsx';
import { DraftDialog } from './draft-dialog.tsx';
import type { AdsSearch } from './search.ts';
import { TemplateLibrary } from './templates-library.tsx';

type Start = 'scratch' | 'template' | 'ai';
const STARTS: readonly { id: Start; icon: LucideIcon }[] = [
  { id: 'scratch', icon: PenLine },
  { id: 'template', icon: LayoutTemplate },
  { id: 'ai', icon: Sparkles },
];

const tomorrowMorning = (): string => {
  const d = new Date();
  d.setDate(d.getDate() + 1);
  d.setHours(9, 0, 0, 0);
  return d.toISOString();
};

export function CreateFlow({ subAccountId, onClose }: { subAccountId: string; onClose: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const navigate = useNavigate();
  const { networks, byName } = useAdNetworks();
  const list = useToolQuery('ad-accounts.list', {});
  const usable = (list.data?.adAccounts ?? []).filter((a) => a.status !== 'disconnected');
  const [step, setStep] = useState<'platform' | 'start' | 'template' | 'ai'>('platform');
  const [accountId, setAccountId] = useState<string | null>(null);
  const [start, setStart] = useState<Start>('scratch');
  const [working, setWorking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const account: AdAccountRow | undefined = usable.find((a) => a.id === accountId) ?? usable[0];

  const openEditor = (adCampaignId: string) => void navigate({ to: '/s/$subAccountId/marketing/ad-campaigns/$adCampaignId', params: { subAccountId, adCampaignId } });
  const connect = (network: string) => void navigate({ to: '/s/$subAccountId/marketing/ads', params: { subAccountId }, search: { tab: 'settings', part: `${network}/accounts` } satisfies AdsSearch });

  const fromScratch = async (on: AdAccountRow) => {
    const rules = byName.get(on.network)?.rules;
    const objective = rules?.objectives[0];
    if (!objective) {
      setError(t('ads.create.noObjective', { network: on.networkLabel }));
      return;
    }
    setError(null);
    setWorking(true);
    let campaignId: string;
    try {
      const made = await api.change('ad-campaigns.create', {
        adAccountId: on.id,
        name: t('ads.create.untitled', { when: format.dateTime(new Date()) }),
        objective,
        budget: { kind: 'daily', amountMicros: Math.max(1, rules?.minDailyBudgetMicros ?? 1) },
      });
      campaignId = made.data.id;
    } catch (caught) {
      setWorking(false);
      setError(caught instanceof ToolCallError ? caught.message : String(caught));
      return;
    }
    let refused: string | null = null;
    try {
      const set = await api.change('ad-sets.create', { adCampaignId: campaignId, name: t('ads.create.firstAdSet'), startsAt: tomorrowMorning() });
      await api.change('ads.create', { adSetId: set.data.id, name: t('ads.create.firstAd') });
    } catch (caught) {
      refused = caught instanceof ToolCallError ? caught.message : String(caught);
    }
    api.cache.invalidate(...AD_READS);
    toast(refused === null ? { message: t('ads.create.made') } : { message: t('ads.create.madePartly', { reason: refused }), tone: 'danger' });
    openEditor(campaignId);
  };

  const next = () => {
    if (!account) return;
    if (start === 'scratch') void fromScratch(account);
    else setStep(start);
  };

  if (step === 'template' && account) return <TemplateLibrary account={account} onBack={() => setStep('start')} onUsed={openEditor} />;
  if (step === 'ai' && account)
    return (
      <DraftDialog
        account={account}
        onBack={() => setStep('start')}
        onDrafted={(id) => {
          if (id) openEditor(id);
          else onClose();
        }}
      />
    );

  return (
    <Dialog open onOpenChange={(o) => (o || working ? null : onClose())}>
      <DialogContent
        title={t('ads.create.title')}
        {...(step === 'platform' ? {} : { description: t('ads.create.startLine', { account: account?.name ?? '' }) })}
        closeLabel={t('shell.close')}
        className="sm:max-w-200"
        data-testid={step === 'platform' ? 'ads-create-platform' : 'ads-create-start'}
      >
        {step === 'platform' ? (
          <>
            {list.data !== undefined && networks.length === 0 ? <EmptyState icon={Megaphone} title={t('ads.noNetwork.title')} description={t('ads.noNetwork.line')} className="py-8" data-testid="ads-no-network" /> : null}
            <div className="flex flex-col gap-3">
              {networks.map((n) => {
                const mine = usable.filter((a) => a.network === n.name);
                if (mine.length === 0)
                  return (
                    <div key={n.name} className="flex min-h-12 items-center gap-3 rounded-md border border-border px-3 text-text-muted" data-testid={`ads-create-network-${n.name}`}>
                      <Icon icon={Megaphone} size="sm" />
                      <span className="min-w-0 flex-1 truncate text-body-medium">{n.label}</span>
                      <span className="text-small">{t('ads.create.notConnected')}</span>
                      <Button size="sm" variant="ghost" className="text-text-accent" onClick={() => connect(n.name)} data-testid={`ads-create-connect-${n.name}`}>
                        {t('ads.create.connect')}
                      </Button>
                    </div>
                  );
                return (
                  <div key={n.name} role="group" aria-label={n.label} className="flex flex-col gap-1.5" data-testid={`ads-create-network-${n.name}`}>
                    <p className="flex items-center gap-2 text-small-medium text-text-secondary">
                      <Icon icon={Megaphone} size="sm" className="text-text-muted" />
                      {n.label}
                    </p>
                    <ChoiceCards
                      rows
                      label={n.label}
                      value={mine.some((a) => a.id === account?.id) ? (account?.id ?? null) : null}
                      onValueChange={setAccountId}
                      options={mine.map((a) => ({ value: a.id, icon: Megaphone, title: a.name, description: t('ads.create.accountFacts', { currency: a.currency, zone: a.timeZone }) }))}
                      itemTestId={(id) => `ads-create-account-${mine.find((a) => a.id === id)?.name ?? id}`}
                    />
                  </div>
                );
              })}
            </div>
            <CreateFooter onCancel={onClose} action={t('ads.create.next')} disabled={!account} onAction={() => setStep('start')} testId="ads-create-next" />
          </>
        ) : (
          <>
            <ChoiceCards
              label={t('ads.create.startLine', { account: account?.name ?? '' })}
              value={start}
              onValueChange={(id) => (working ? undefined : setStart(id as Start))}
              options={STARTS.map((s) => ({ value: s.id, icon: s.icon, title: t(`ads.create.start.${s.id}` as MessageKey) }))}
              itemTestId={(id) => `ads-create-start-${id}`}
              className="lg:grid-cols-3"
            />
            {error ? <Notice tone="danger" title={t('ads.create.refused')} description={error} data-testid="ads-create-error" /> : null}
            <CreateFooter onBack={() => setStep('platform')} onCancel={onClose} action={working ? t('ads.create.making') : t('ads.create.next')} disabled={!account} busy={working} onAction={next} testId="ads-create-go" />
          </>
        )}
      </DialogContent>
    </Dialog>
  );
}
