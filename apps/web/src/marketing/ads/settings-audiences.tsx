// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, EmptyState, FieldRow, Icon, Input, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { FileText, Globe, ListChecks, Plus, Trash2, Users, type LucideIcon } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useAct } from '../../money/common.tsx';
import { CountryPicker, useCountryName } from '../../shared/country-picker.tsx';
import { AgreedBox, asksAgreed, SendAgain } from './audience-send.tsx';
import { AdIf, type AdAccountRow } from './common.tsx';
import { PartCard, SETTINGS_READS, TableBox } from './settings-common.tsx';

type Audience = ToolOutput<'ad-audiences.list'>['audiences'][number];
type Source = 'website' | 'page' | 'lead-form' | 'smart-list';
const SOURCES: readonly { id: Source; icon: LucideIcon }[] = [
  { id: 'website', icon: Globe },
  { id: 'page', icon: FileText },
  { id: 'lead-form', icon: ListChecks },
  { id: 'smart-list', icon: Users },
];

export function AudiencesPart({ label, accounts }: { label: string; accounts: readonly AdAccountRow[] }) {
  const { t, format } = useApp();
  const act = useAct();
  const list = useToolQuery('ad-audiences.list', {});
  const lists = useToolQuery('records.smart-lists.list', { kind: 'contact' });
  const [making, setMaking] = useState(false);
  const [removing, setRemoving] = useState<Audience | null>(null);
  const ids = new Set(accounts.map((a) => a.id));
  const audiences = (list.data?.audiences ?? []).filter((a) => ids.has(a.adAccountId));
  const accountName = (id: string) => accounts.find((a) => a.id === id)?.name ?? '';
  const listName = (id: string) => lists.data?.smartLists.find((l) => l.id === id)?.name ?? t('ads.settings.audiences.aSmartList');
  const countryName = useCountryName();
  const sourceOf = (a: Audience): string => {
    const base = a.source ? t(`ads.settings.audiences.from.${a.source.kind}` as MessageKey, { days: a.source.days }) : a.smartListId ? t('ads.settings.audiences.from.smart-list', { list: listName(a.smartListId) }) : '—';
    return a.lookalike ? `${base} · ${t('ads.settings.audiences.withLookalike', { percent: a.lookalike.percent, country: countryName(a.lookalike.country) })}` : base;
  };
  const usable = accounts.filter((a) => a.status !== 'disconnected');
  return (
    <PartCard
      icon={Users}
      title={t('ads.settings.audiences.title')}
      testId="ads-settings-audiences"
      actions={
        <AdIf tool="ad-audiences.create">
          <Button variant="primary" onClick={() => setMaking(true)} disabled={usable.length === 0} data-testid="ads-settings-audience-new">
            <Icon icon={Plus} size="sm" />
            {t('ads.settings.audiences.new')}
          </Button>
        </AdIf>
      }
    >
      {list.error && list.data === undefined ? (
        <Notice tone="danger" title={t('ads.settings.audiences.readError')} description={list.error.message} />
      ) : list.data === undefined ? null : audiences.length === 0 ? (
        <EmptyState icon={Users} title={t('ads.settings.audiences.empty')} className="py-12" data-testid="ads-settings-audiences-empty" />
      ) : (
        <TableBox>
          <Table aria-label={t('ads.settings.audiences.title')}>
            <TableHeader>
              <TableRow>
                <TableHead>{t('ads.settings.col.audience')}</TableHead>
                <TableHead>{t('ads.settings.col.source')}</TableHead>
                <TableHead>{t('ads.settings.col.sizeOrStatus')}</TableHead>
                <TableHead>{t('ads.settings.col.sent')}</TableHead>
                <TableHead className="w-12">
                  <span className="sr-only">{t('ads.settings.col.actions')}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {audiences.map((a) => (
                <TableRow key={a.id} className="h-auto" data-testid={`ads-settings-audience-${a.name}`}>
                  <TableCell className="py-2">
                    <div className="flex min-w-0 flex-col">
                      <span className="truncate text-body-medium text-text">{a.name}</span>
                      <span className="truncate text-small text-text-muted">{accountName(a.adAccountId)}</span>
                    </div>
                  </TableCell>
                  <TableCell title={sourceOf(a)}>{sourceOf(a)}</TableCell>
                  <TableCell>
                    {a.status === 'ready' && a.size > 0 ? (
                      <Mono>{t('ads.settings.audiences.people', { count: a.size, people: format.number(a.size) })}</Mono>
                    ) : (
                      <span className="flex min-w-0 items-center gap-2">
                        {t(`marketing.audiences.status.${a.status}` as MessageKey)}
                        {a.statusReason ? (
                          <span className="truncate text-small text-text-muted" title={a.statusReason}>
                            {a.statusReason}
                          </span>
                        ) : null}
                      </span>
                    )}
                  </TableCell>
                  <TableCell>{a.syncedAt ? format.dateTime(new Date(a.syncedAt)) : '—'}</TableCell>
                  <TableCell className="text-end whitespace-nowrap">
                    {a.smartListId ? (
                      <AdIf tool="ad-audiences.sync">
                        <SendAgain audience={a} network={accounts.find((x) => x.id === a.adAccountId)?.network} refresh={[...SETTINGS_READS]} testId={`ads-settings-audience-sync-${a.name}`} />
                      </AdIf>
                    ) : null}
                    <AdIf tool="ad-audiences.delete">
                      <Button size="icon-sm" variant="ghost" aria-label={t('ads.settings.audiences.delete', { name: a.name })} onClick={() => setRemoving(a)} data-testid={`ads-settings-audience-delete-${a.name}`}>
                        <Icon icon={Trash2} size="sm" />
                      </Button>
                    </AdIf>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </TableBox>
      )}
      {making ? <CreateAudience accounts={usable} lists={lists.data?.smartLists ?? []} onClose={() => setMaking(false)} /> : null}
      <Dialog open={removing !== null} onOpenChange={(o) => (o ? null : setRemoving(null))}>
        <DialogContent title={t('ads.settings.audiences.deleteTitle', { name: removing?.name ?? '' })} description={t('ads.settings.audiences.deleteLine', { network: label })} closeLabel={t('shell.close')} data-testid="ads-settings-audience-delete-dialog">
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={() => setRemoving(null)}>
              {t('records.cancel')}
            </Button>
            <Button
              variant="danger"
              onClick={() => {
                const a = removing;
                setRemoving(null);
                if (a) void act({ tool: 'ad-audiences.delete', input: { id: a.id }, done: () => t('ads.settings.audiences.deleted', { name: a.name }), refresh: [...SETTINGS_READS], undoable: false });
              }}
              data-testid="ads-settings-audience-delete-confirm"
            >
              {t('ads.settings.audiences.delete', { name: removing?.name ?? '' })}
            </Button>
          </div>
        </DialogContent>
      </Dialog>
    </PartCard>
  );
}

function CreateAudience({ accounts, lists, onClose }: { accounts: readonly AdAccountRow[]; lists: readonly { id: string; name: string }[]; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const [step, setStep] = useState<'source' | 'form'>('source');
  const [source, setSource] = useState<Source | null>(null);
  const [accountId, setAccountId] = useState(accounts[0]?.id ?? '');
  const account = accounts.find((a) => a.id === accountId);
  const [name, setName] = useState('');
  const [days, setDays] = useState(30);
  const [ref, setRef] = useState('');
  const [pageRef, setPageRef] = useState(account?.defaultPageRef ?? account?.pages[0]?.ref ?? '');
  const [smartListId, setSmartListId] = useState('');
  const [lookalike, setLookalike] = useState(false);
  const [agreed, setAgreed] = useState(false);
  const [country, setCountry] = useState('US');
  const [percent, setPercent] = useState(1);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const datasets = useToolQuery('ad-accounts.datasets', step === 'form' && source === 'website' && accountId ? { id: accountId } : null);
  const forms = useToolQuery('ad-leads.forms.list', step === 'form' && source === 'lead-form' && accountId && pageRef ? { adAccountId: accountId, pageRef } : null);

  const pickAccount = (id: string) => {
    setAccountId(id);
    const next = accounts.find((a) => a.id === id);
    setPageRef(next?.defaultPageRef ?? next?.pages[0]?.ref ?? '');
    setRef('');
  };
  const onError = (e: { message: string }) => {
    setError(e.message);
    return true;
  };
  const make = async () => {
    if (!source || !account) return;
    setError(null);
    setBusy(true);
    const done = () => t('ads.settings.audiences.made', { name: name.trim() });
    const out =
      source === 'smart-list'
        ? await act({ tool: 'ad-audiences.create', input: { adAccountId: account.id, name: name.trim(), smartListId, ...(lookalike ? { lookalike: { country, percent } } : {}), ...(asksAgreed(account.network) ? { adsConsent: agreed } : {}) }, done, refresh: [...SETTINGS_READS], onError })
        : await act({ tool: 'ad-audiences.activity.create', input: { adAccountId: account.id, name: name.trim(), source: { kind: source, ref: source === 'page' ? pageRef : ref, days } }, done, refresh: [...SETTINGS_READS], onError, undoable: false });
    setBusy(false);
    if (out) onClose();
  };
  const ready =
    !!account &&
    name.trim() !== '' &&
    (source === 'smart-list' ? smartListId !== '' && (!lookalike || (country.length === 2 && percent >= 1 && percent <= 10)) : days >= 1 && days <= 365 && (source === 'page' ? pageRef !== '' : ref !== ''));

  return (
    <Dialog open onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent
        title={step === 'source' ? t('ads.settings.audiences.sourceTitle') : t(`ads.settings.audiences.source.${source ?? 'website'}` as MessageKey)}
        closeLabel={t('shell.close')}
        className="max-w-160"
        data-testid="ads-audience-dialog"
      >
        {step === 'source' ? (
          <>
            <fieldset className="flex flex-col gap-2">
              <legend className="pb-2 text-body-medium text-text">{t('ads.settings.audiences.pickSource')}</legend>
              <div role="radiogroup" aria-label={t('ads.settings.audiences.pickSource')} className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                {SOURCES.map((s) => (
                  <button
                    key={s.id}
                    type="button"
                    role="radio"
                    aria-checked={source === s.id}
                    onClick={() => setSource(s.id)}
                    className="flex items-start gap-3 rounded-md border border-border bg-surface p-3 text-start transition-colors hover:bg-hover aria-checked:border-accent aria-checked:bg-accent-soft"
                    data-testid={`ads-audience-source-${s.id}`}
                  >
                    <span className="inline-flex size-8 shrink-0 items-center justify-center rounded-full bg-chip text-text-secondary">
                      <Icon icon={s.icon} size="sm" />
                    </span>
                    <span className="flex min-w-0 flex-col gap-0.5">
                      <span className="text-body-medium text-text">{t(`ads.settings.audiences.source.${s.id}` as MessageKey)}</span>
                      <span className="text-small text-text-muted">{t(`ads.settings.audiences.source.${s.id}.line` as MessageKey)}</span>
                    </span>
                  </button>
                ))}
              </div>
            </fieldset>
            <div className="flex justify-end gap-2">
              <Button onClick={onClose} data-testid="ads-audience-cancel">
                {t('ads.settings.cancel')}
              </Button>
              <Button variant="primary" disabled={source === null} onClick={() => setStep('form')} data-testid="ads-audience-continue">
                {t('ads.settings.continue')}
              </Button>
            </div>
          </>
        ) : (
          <form
            className="flex flex-col gap-4"
            onSubmit={(e) => {
              e.preventDefault();
              if (ready && !busy) void make();
            }}
          >
            {accounts.length > 1 ? (
              <FieldRow label={t('ads.settings.account')} htmlFor="ads-audience-account">
                <Select value={accountId} onValueChange={pickAccount}>
                  <SelectTrigger id="ads-audience-account" data-testid="ads-audience-account">
                    <SelectValue placeholder={t('ads.settings.pickAccount')} />
                  </SelectTrigger>
                  <SelectContent>
                    {accounts.map((a) => (
                      <SelectItem key={a.id} value={a.id}>
                        {a.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FieldRow>
            ) : null}
            <FieldRow label={t('ads.settings.audiences.name')} htmlFor="ads-audience-name">
              <Input id="ads-audience-name" value={name} onChange={(e) => setName(e.target.value)} placeholder={t(`ads.settings.audiences.namePlaceholder.${source ?? 'website'}` as MessageKey)} data-testid="ads-audience-name" />
            </FieldRow>
            {source === 'website' ? (
              <FieldRow label={t('ads.settings.audiences.dataset')} htmlFor="ads-audience-dataset" error={datasets.error?.message}>
                <Select value={ref} onValueChange={setRef} disabled={datasets.data === undefined}>
                  <SelectTrigger id="ads-audience-dataset" data-testid="ads-audience-dataset">
                    <SelectValue placeholder={datasets.data === undefined ? t('ads.settings.audiences.asking') : datasets.data.datasets.length === 0 ? t('ads.settings.audiences.noDatasets') : t('ads.settings.audiences.pickDataset')} />
                  </SelectTrigger>
                  <SelectContent>
                    {(datasets.data?.datasets ?? []).map((d) => (
                      <SelectItem key={d.ref} value={d.ref}>
                        {d.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FieldRow>
            ) : null}
            {source === 'page' || source === 'lead-form' ? (
              <FieldRow label={t('ads.settings.audiences.page')} htmlFor="ads-audience-page">
                <Select
                  value={pageRef}
                  onValueChange={(v) => {
                    setPageRef(v);
                    setRef('');
                  }}
                >
                  <SelectTrigger id="ads-audience-page" data-testid="ads-audience-page">
                    <SelectValue placeholder={(account?.pages.length ?? 0) === 0 ? t('ads.settings.audiences.noPages') : t('ads.settings.audiences.pickPage')} />
                  </SelectTrigger>
                  <SelectContent>
                    {(account?.pages ?? []).map((p) => (
                      <SelectItem key={p.ref} value={p.ref}>
                        {p.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FieldRow>
            ) : null}
            {source === 'lead-form' ? (
              <FieldRow label={t('ads.settings.audiences.form')} htmlFor="ads-audience-form" error={forms.error?.message}>
                <Select value={ref} onValueChange={setRef} disabled={forms.data === undefined}>
                  <SelectTrigger id="ads-audience-form" data-testid="ads-audience-form">
                    <SelectValue placeholder={pageRef === '' ? t('ads.settings.audiences.pickPageFirst') : forms.data === undefined ? t('ads.settings.audiences.asking') : forms.data.forms.length === 0 ? t('ads.settings.audiences.noForms') : t('ads.settings.audiences.pickForm')} />
                  </SelectTrigger>
                  <SelectContent>
                    {(forms.data?.forms ?? []).map((f) => (
                      <SelectItem key={f.ref} value={f.ref}>
                        {f.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FieldRow>
            ) : null}
            {source === 'smart-list' ? (
              <>
                <FieldRow label={t('ads.settings.audiences.smartList')} htmlFor="ads-audience-list">
                  <Select
                    value={smartListId}
                    onValueChange={(v) => {
                      setSmartListId(v);
                      setAgreed(false);
                    }}
                  >
                    <SelectTrigger id="ads-audience-list" data-testid="ads-audience-list">
                      <SelectValue placeholder={lists.length === 0 ? t('ads.settings.audiences.noLists') : t('ads.settings.audiences.pickList')} />
                    </SelectTrigger>
                    <SelectContent>
                      {lists.map((l) => (
                        <SelectItem key={l.id} value={l.id}>
                          {l.name}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </FieldRow>
                <label className="flex items-center gap-2 text-body text-text-secondary">
                  <Switch checked={lookalike} onCheckedChange={setLookalike} data-testid="ads-audience-lookalike" />
                  {t('ads.settings.audiences.lookalike')}
                </label>
                {lookalike ? (
                  <div className="flex flex-wrap gap-3">
                    <FieldRow label={t('ads.settings.audiences.country')} htmlFor="ads-audience-country" className="min-w-60 flex-1">
                      <CountryPicker id="ads-audience-country" testId="ads-audience-country" value={country} onChange={setCountry} />
                    </FieldRow>
                    <FieldRow label={t('ads.settings.audiences.percent')} htmlFor="ads-audience-percent">
                      <Input id="ads-audience-percent" data-testid="ads-audience-percent" className="w-24" type="number" min={1} max={10} value={percent} onChange={(e) => setPercent(Number(e.target.value) || 1)} />
                    </FieldRow>
                  </div>
                ) : null}
                {asksAgreed(account?.network) ? <AgreedBox agreed={agreed} onChange={setAgreed} /> : null}
                <p className="text-small text-text-muted">{t('marketing.audiences.privacy')}</p>
              </>
            ) : (
              <FieldRow label={t('ads.settings.audiences.days')} htmlFor="ads-audience-days">
                <div className="flex items-center gap-2">
                  <Input id="ads-audience-days" className="w-24" type="number" min={1} max={365} value={days} onChange={(e) => setDays(Math.trunc(Number(e.target.value)) || 0)} data-testid="ads-audience-days" />
                  <span className="text-body text-text-muted">{t('ads.settings.audiences.daysUnit')}</span>
                </div>
              </FieldRow>
            )}
            {error ? <Notice tone="danger" title={error} data-testid="ads-audience-error" /> : null}
            <div className="flex justify-end gap-2">
              <Button
                type="button"
                onClick={() => {
                  setError(null);
                  setStep('source');
                }}
                data-testid="ads-audience-back"
              >
                {t('ads.settings.back')}
              </Button>
              <Button type="submit" variant="primary" disabled={!ready || busy} data-testid="ads-audience-make">
                {t('ads.settings.audiences.make')}
              </Button>
            </div>
          </form>
        )}
      </DialogContent>
    </Dialog>
  );
}
