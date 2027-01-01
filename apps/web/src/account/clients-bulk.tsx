// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, FieldRow, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch } from '@mados/ui';
import { useEffect, useState } from 'react';
import { useApi, useToolQuery, useEvery } from '../api/api-context.tsx';
import type { ToolInput, ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { Segments } from '../money/payments/list-parts.tsx';
import { featureLabel } from '../shell/features.ts';
import { errorOf, FormDialog } from './parts.tsx';
import { RunningAds, useRunningAds } from './running-ads.tsx';
import { FEATURE_GROUPS } from './selling-plan-editor.tsx';
import { bpsOf } from './client-rebilling.tsx';

type Change = ToolInput<'clients.bulk.start'>['change'];
type Job = ToolOutput<'clients.bulk.start'>;
type RebillItem = NonNullable<Change['rebilling']>['item'];
type Switching = 'keep' | 'on' | 'off';

const REBILL_ITEMS: readonly RebillItem[] = ['texts', 'calls', 'email', 'ai', 'numbers', 'registrations'];
const STATUS_TONE = { pending: 'neutral', done: 'success', skipped: 'neutral', failed: 'danger' } as const;

export function BulkChangeDialog({ clients, mayRebill, onClose, onDone }: { clients: readonly { id: string; name: string }[] | null; mayRebill: boolean; onClose: () => void; onDone: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const open = clients !== null;
  const [switches, setSwitches] = useState<Record<string, Switching>>({});
  const [rebillItem, setRebillItem] = useState<RebillItem | 'none'>('none');
  const [rebill, setRebill] = useState(true);
  const [markup, setMarkup] = useState('2');
  const [preview, setPreview] = useState<ToolOutput<'clients.bulk.preview'> | null>(null);
  const [started, setStarted] = useState<Job | null>(null);
  const [seen, setSeen] = useState(open);
  if (open !== seen) {
    setSeen(open);
    setSwitches({});
    setRebillItem('none');
    setRebill(true);
    setMarkup('2');
    setPreview(null);
    setStarted(null);
  }

  const ads = useRunningAds(preview !== null && started === null && preview.losingMarketing.length > 0, { within: preview?.losingMarketing ?? [] });
  const progress = useToolQuery('clients.bulk.get', started && started.status !== 'finished' ? { id: started.id } : null);
  const job = progress.data ?? started;
  const running = job !== null && job.status !== 'finished';
  useEvery(running, progress.refresh);
  useEffect(() => {
    if (job?.status === 'finished') api.cache.invalidate('clients.list', 'clients.get', 'client-plans.seats.get', 'rebilling.get');
  }, [job?.status, api]);

  const features = Object.fromEntries(Object.entries(switches).filter(([, s]) => s !== 'keep').map(([m, s]) => [m, s === 'on']));
  const bps = bpsOf(markup);
  const rebilling = mayRebill && rebillItem !== 'none' ? (rebill ? (bps === null ? null : { item: rebillItem, rebill: true, markupBps: bps }) : { item: rebillItem, rebill: false }) : undefined;
  const change: Change = { ...(Object.keys(features).length > 0 ? { features } : {}), ...(rebilling ? { rebilling } : {}) };
  const chosen = Object.keys(change).length > 0 && rebilling !== null;
  const ids = (clients ?? []).map((c) => c.id);
  const count = ids.length;
  const nameOf = (module: string) => t(featureLabel(module)) || module;

  const step = job ? 'job' : preview ? 'preview' : 'edit';
  const submit = step === 'job' ? t('agency.clients.bulkChange.close') : step === 'preview' ? t('agency.clients.bulkChange.start', { count }) : t('agency.clients.bulkChange.preview');

  return (
    <FormDialog
      open={open}
      onClose={onClose}
      testId="clients-bulk-change"
      title={t('agency.clients.bulkChange.title', { count })}
      submit={submit}
      keepOpen
      wide
      disabled={step === 'edit' ? !chosen : step === 'job' ? running : ads.loading}
      fields={['change', 'change.features', 'change.rebilling', 'subAccountIds']}
      onSubmit={async () => {
        try {
          if (step === 'edit') {
            setPreview(await api.call('clients.bulk.preview', { subAccountIds: ids, change }));
          } else if (step === 'preview') {
            const { data } = await api.change('clients.bulk.start', { subAccountIds: ids, change, ...ads.answer });
            setStarted(data);
            onDone();
          } else {
            onClose();
          }
          return null;
        } catch (caught) {
          if (step === 'preview') ads.refresh();
          return errorOf(caught);
        }
      }}
    >
      {(error) =>
        step === 'edit' ? (
          <div className="flex flex-col gap-4">
            {error?.fieldMessage('change') ? <p className="text-small text-danger">{error.fieldMessage('change')}</p> : null}
            <div className="grid gap-x-6 gap-y-2 sm:grid-cols-2" data-testid="clients-bulk-features">
              {FEATURE_GROUPS.flatMap((g) => g.modules).map((m) => (
                <div key={m} className="flex items-center justify-between gap-3">
                  <span className="text-body text-text">{nameOf(m)}</span>
                  <Segments
                    label={nameOf(m)}
                    value={switches[m] ?? 'keep'}
                    onChange={(next) => setSwitches((all) => ({ ...all, [m]: next }))}
                    segments={[
                      { id: 'keep', label: t('agency.clients.bulkChange.keep') },
                      { id: 'on', label: t('agency.clients.bulkChange.on') },
                      { id: 'off', label: t('agency.clients.bulkChange.off') },
                    ]}
                    testId={`clients-bulk-feature-${m}`}
                  />
                </div>
              ))}
            </div>
            {mayRebill ? (
              <div className="flex flex-wrap items-end gap-3 border-t border-border pt-3" data-testid="clients-bulk-rebilling">
                <FieldRow label={t('agency.clients.bulkChange.rebilling')} htmlFor="clients-bulk-rebill-item" className="w-56">
                  <Select value={rebillItem} onValueChange={(v) => setRebillItem(REBILL_ITEMS.find((i) => i === v) ?? 'none')}>
                    <SelectTrigger id="clients-bulk-rebill-item">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="none">{t('agency.clients.bulkChange.rebillingNone')}</SelectItem>
                      {REBILL_ITEMS.map((item) => (
                        <SelectItem key={item} value={item}>
                          {t(`agency.rebilling.items.${item}`)}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </FieldRow>
                {rebillItem !== 'none' ? (
                  <>
                    <label className="flex h-control items-center gap-2 text-body text-text">
                      <Switch checked={rebill} onCheckedChange={setRebill} aria-label={t('agency.rebilling.rebill')} />
                      {t('agency.rebilling.rebill')}
                    </label>
                    {rebill ? (
                      <FieldRow label={t('agency.rebilling.markup')} htmlFor="clients-bulk-markup" className="w-32" error={bps === null ? t('agency.clients.bulkChange.markupHint') : (error?.fieldMessage('change.rebilling') ?? null)}>
                        <Input id="clients-bulk-markup" inputMode="decimal" value={markup} onChange={(e) => setMarkup(e.target.value)} />
                      </FieldRow>
                    ) : null}
                  </>
                ) : null}
              </div>
            ) : null}
          </div>
        ) : step === 'preview' && preview ? (
          <div className="flex flex-col gap-2" data-testid="clients-bulk-preview">
            <ChangeWords change={preview.change} nameOf={nameOf} />
            {preview.stops ? <Notice tone="warning" title={preview.stops} data-testid="clients-bulk-stops" /> : null}
            <RunningAds ads={ads} named />
            <ul className="flex max-h-64 flex-col divide-y divide-border overflow-y-auto">
              {preview.items.map((item) => (
                <li key={item.subAccountId} className="py-1.5 text-body text-text">
                  {item.name || item.subAccountId}
                </li>
              ))}
            </ul>
          </div>
        ) : job ? (
          <div className="flex flex-col gap-2" data-testid="clients-bulk-job">
            <p className="text-body text-text-secondary" role="status">
              {running
                ? t('agency.clients.bulkChange.running', { done: job.items.filter((i) => i.status !== 'pending').length, count: job.items.length })
                : t('agency.clients.bulkChange.finished', { done: job.items.filter((i) => i.status === 'done').length, count: job.items.length })}
            </p>
            <ul className="flex max-h-64 flex-col divide-y divide-border overflow-y-auto">
              {job.items.map((item) => (
                <li key={item.subAccountId} className="flex flex-wrap items-center gap-2 py-1.5 text-body" data-testid="clients-bulk-job-item">
                  <span className="min-w-0 flex-1 text-text">{item.name || item.subAccountId}</span>
                  {item.status === 'done' ? null : <Badge tone={STATUS_TONE[item.status]}>{t(`agency.clients.bulkChange.status.${item.status}`)}</Badge>}
                  {item.reason ? <span className="basis-full text-small text-text-muted">{item.reason}</span> : null}
                </li>
              ))}
            </ul>
          </div>
        ) : null
      }
    </FormDialog>
  );
}

function ChangeWords({ change, nameOf }: { change: ToolOutput<'clients.bulk.preview'>['change']; nameOf: (module: string) => string }) {
  const { t, format } = useApp();
  const entries = Object.entries(change.features ?? {});
  const on = entries.filter(([, v]) => v).map(([m]) => nameOf(m));
  const off = entries.filter(([, v]) => !v).map(([m]) => nameOf(m));
  const r = change.rebilling;
  return (
    <ul className="flex list-disc flex-col gap-0.5 ps-5 text-body text-text">
      {on.length > 0 ? <li>{t('agency.clients.bulkChange.turnsOn', { features: on.join(', ') })}</li> : null}
      {off.length > 0 ? <li>{t('agency.clients.bulkChange.turnsOff', { features: off.join(', ') })}</li> : null}
      {r ? (
        <li>
          {r.rebill
            ? t('agency.clients.bulkChange.rebillOn', { item: t(`agency.rebilling.items.${r.item}`), markup: format.number((r.markupBps ?? 0) / 10_000) })
            : t('agency.clients.bulkChange.rebillOff', { item: t(`agency.rebilling.items.${r.item}`) })}
        </li>
      ) : null}
    </ul>
  );
}
