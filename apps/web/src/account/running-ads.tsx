// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox } from '@mados/ui';
import { useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { useSettingsChange, type ChangeOptions } from '../settings/access.tsx';
import { FormDialog } from './parts.tsx';

const SHOWN = 5;

export type RunningAdsRead = {
  list: ToolOutput<'ad-campaigns.running'>['ads'];
  hidden: boolean;
  beyond: boolean;
  loading: boolean;
  pause: boolean;
  setPause: (pause: boolean) => void;
  refresh: () => void;
  answer: { runningAds?: 'pause' | 'keep' };
};

type Whose = { subAccountId?: string; adAccountId?: string; network?: string; signedIn?: boolean; within?: readonly string[]; clientPlanId?: string };

export function useRunningAds(open: boolean, { subAccountId, adAccountId, within, clientPlanId }: Whose = {}, unreached = false): RunningAdsRead {
  const across = useToolQuery('ad-campaigns.running', open && !adAccountId ? (subAccountId ? { subAccountId } : clientPlanId ? { clientPlanId } : {}) : null);
  const inOne = useToolQuery('ad-accounts.running', open && adAccountId ? { id: adAccountId } : null);
  const { data, loading, refresh, error } = adAccountId ? inOne : across;
  const [ticked, setPause] = useState(true);
  const [seen, setSeen] = useState(open);
  if (open !== seen) {
    setSeen(open);
    setPause(true);
  }
  const list = (data?.ads ?? []).filter((ad) => within?.includes(ad.subAccount.id) ?? true);
  const hidden = error?.code === 'forbidden' || (data?.hidden ?? []).some((h) => h.count > 0 && (within?.includes(h.subAccountId) ?? true));
  const beyond = unreached || (clientPlanId !== undefined && hidden);
  const pause = ticked && !beyond;
  return { list, hidden, beyond, loading: open && loading, pause, setPause, refresh: () => void refresh(), answer: list.length > 0 || beyond ? { runningAds: pause ? 'pause' : 'keep' } : {} };
}

export function RunningAds({ ads, named = false, leaving = false }: { ads: RunningAdsRead; named?: boolean; leaving?: boolean }) {
  const { t, format } = useApp();
  const [all, setAll] = useState(false);
  const { list, beyond, pause, setPause } = ads;
  const places = new Set(list.map((ad) => ad.subAccount.id)).size;
  return list.length === 0 && !beyond ? null : (
    <div className="flex flex-col gap-1 rounded-md border border-border bg-surface-subtle p-3" data-testid="running-ads">
      <p className="text-body-medium text-text">
        {t(beyond ? 'agency.runningAds.beyond' : 'agency.runningAds.title')}
        {places > 1 ? <span className="ms-2 text-small text-text-muted">{t('brands.clients', { count: format.number(places) })}</span> : null}
      </p>
      <ul className="flex flex-col divide-y divide-border">
        {(all ? list : list.slice(0, SHOWN)).map((ad) => (
          <li key={ad.id} className="flex min-h-11 flex-wrap items-center justify-between gap-x-3 gap-y-0.5 py-1.5" data-testid="running-ad">
            <span className="flex min-w-0 flex-col">
              <span className="break-words text-body text-text">{ad.name}</span>
              <span className="break-words text-small text-text-muted">{named ? t('agency.runningAds.in', { network: ad.network, name: ad.subAccount.name }) : ad.network}</span>
              {ad.unanswered ? <span className="text-small text-warning" data-testid="running-ad-unanswered">{t('agency.runningAds.unanswered')}</span> : null}
            </span>
            <span className="shrink-0 text-small text-text-secondary">
              {t(ad.budget.kind === 'daily' ? 'agency.runningAds.daily' : 'agency.runningAds.total', { amount: format.micros(Math.round(ad.budget.amountMicros), ad.currency) })}
            </span>
          </li>
        ))}
      </ul>
      {!all && list.length > SHOWN ? (
        <Button size="sm" variant="ghost" className="self-start" onClick={() => setAll(true)}>
          {t('account.billing.active.all', { count: format.number(list.length) })}
        </Button>
      ) : null}
      {beyond ? null : (
        <label className="flex min-h-11 items-center gap-2 text-body text-text">
          <Checkbox checked={pause} onCheckedChange={(on) => setPause(on === true)} data-testid="running-ads-pause" />
          {t('agency.runningAds.pause')}
        </label>
      )}
      {pause ? null : (
        <p className="text-small text-text-secondary" data-testid="running-ads-go-on">
          {t(beyond ? 'agency.runningAds.goOnBeyond' : named ? 'agency.runningAds.goOnAll' : 'agency.runningAds.goOn')}
          {leaving ? ` ${t('agency.runningAds.emptied')}` : null}
        </p>
      )}
    </div>
  );
}

type Asks = ChangeOptions<'ad-accounts.disconnect' | 'clients.features.set' | 'client-plans.assign'>;

export function useAsksAds(whose: Whose, title: string, submit: string) {
  const api = useApi();
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [asking, setAsking] = useState<Asks | null>(null);
  const [staying, setStaying] = useState<string[]>([]);
  const ads = useRunningAds(asking !== null, whose);
  const [busy, setBusy] = useState(false);
  const shown = (saved: ToolOutput<Asks['tool']>) => {
    if ('networkLabel' in saved) api.cache.update<ToolOutput<'ad-accounts.list'>>('ad-accounts.list', (list) => ({ ...list, adAccounts: list.adAccounts.map((a) => (a.id === saved.id ? { ...a, ...saved } : a)) }));
  };
  const send = async (options: Asks, answer: RunningAdsRead['answer'], onError: Asks['onError']) => {
    setBusy(true);
    const result = await change({ ...options, input: { ...options.input, ...answer }, apply: (saved) => (shown(saved), options.apply?.(saved)), ...(onError ? { onError } : {}) });
    setBusy(false);
    return result;
  };
  const start = async (options: Asks) => {
    if (whose.adAccountId) {
      setBusy(true);
      const sent = await api.call('ad-audiences.list', { adAccountId: whose.adAccountId }).then((d) => d.audiences.filter((a) => a.smartListId && a.size > 0), () => []);
      setBusy(false);
      setStaying(sent.map((a) => a.name));
      if (sent.length > 0) return setAsking(options);
    }
    void send(options, {}, (refused) => {
      const ask = refused.fieldMessage('runningAds') !== null;
      if (ask) setAsking(options);
      return ask;
    });
  };
  const dialog = asking && (
    <FormDialog
      open
      onClose={() => setAsking(null)}
      testId="running-ads-dialog"
      title={title}
      submit={submit}
      disabled={ads.loading || ads.hidden}
      onSubmit={async () => {
        const result = await send(asking, ads.answer, () => true);
        if (result.ok) return null;
        ads.refresh();
        return result.error;
      }}
    >
      {() => (
        <div className="flex flex-col gap-3">
          {staying.length > 0 ? <p className="break-words text-body text-text" data-testid="audiences-staying">{t(whose.signedIn ? 'agency.runningAds.staying' : 'agency.runningAds.stayingSignedOut', { network: whose.network ?? '', names: staying.join(', ') })}</p> : null}
          {ads.hidden ? <p className="break-words text-body text-text" data-testid="running-ads-hidden">{t('agency.runningAds.hidden')}</p> : <RunningAds ads={ads} />}
        </div>
      )}
    </FormDialog>
  );
  return { start: (options: Asks) => void start(options), busy, dialog };
}
