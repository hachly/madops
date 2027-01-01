// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Checkbox, Icon, Input, Label, Mono, Notice, PageHeader, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Stat, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { useNavigate, useParams } from '@tanstack/react-router';
import { ArrowLeft, Plus, Save, Trash2, UserPlus, Users } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useOptionalApi, useToolQuery } from '../api/api-context.tsx';
import { useOwnCurrency } from '../api/boot.ts';
import type { ToolInput } from '../api/tools.generated.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { ContactName, ReadState, useAct } from '../money/common.tsx';
import { ModulePage } from '../pages/module-page.tsx';
import { useFormKey, withServer } from '../shared/drafts.ts';
import { Unparked } from '../shell/parked.tsx';
import { MoneyInput } from '../shared/money-input.tsx';
import { AFFILIATE_READS, AddAffiliateDialog, AffiliateSheet, AffiliateTable, CurrencySelect, type Program } from './affiliates.tsx';
import { PeriodPicker, periodInput, useFigureText, useMetrics, type PeriodChoice } from './figures.tsx';
import { useZone } from './common.tsx';
import { ListedPickers, PRODUCTS } from '../shared/listed-picker.tsx';

interface Draft {
  name: string;
  type: 'percent' | 'fixed';
  percent: string;
  amount: number | null;
  currency: string;
  per: 'sale' | 'contact';
  duration: 'first' | 'months' | 'lifetime';
  months: string;
  window: string;
  landingUrl: string;
  waitingDays: string;
  levels: string[];
  steps: { afterSales: string; percent: string }[];
  productIds: string[];
  offerIds: string[];
}

const blank: Draft = { name: '', type: 'percent', percent: '20', amount: null, currency: '', per: 'sale', duration: 'lifetime', months: '12', window: '30', landingUrl: '', waitingDays: '30', levels: [], steps: [], productIds: [], offerIds: [] };

function draftOf(p: Program): Draft {
  return {
    name: p.name,
    type: p.commission.type,
    percent: p.commission.percent === null ? '' : String(p.commission.percent),
    amount: p.commission.amount?.amountMicros ?? null,
    currency: p.commission.amount?.currency ?? '',
    per: p.commission.per,
    duration: p.duration.kind,
    months: String(p.duration.months ?? 12),
    window: String(p.referralWindowDays),
    landingUrl: p.landingUrl ?? '',
    waitingDays: String(p.waitingDays),
    levels: p.levels.map((l) => String(l.percent)),
    steps: p.rateSteps.map((s) => ({ afterSales: String(s.afterSales), percent: String(s.percent) })),
    productIds: p.productIds,
    offerIds: p.offerIds,
  };
}

const num = (text: string) => Number(text.replace(',', '.'));

export function AffiliateProgramScreen() {
  const { subAccountId, programId } = useParams({ strict: false });
  const api = useOptionalApi();
  const { key, becomes } = useFormKey(String(programId));
  if (!api || !subAccountId || !programId) return <ModulePage module="marketing" />;
  return (
    <Unparked module="affiliates">
      <ProgramPage key={key} subAccountId={subAccountId} programId={programId} onMade={becomes} />
    </Unparked>
  );
}

function ProgramPage({ subAccountId, programId, onMade }: { subAccountId: string; programId: string; onMade: (id: string) => void }) {
  const { t } = useApp();
  const navigate = useNavigate();
  const act = useAct();
  const isNew = programId === 'new';
  const program = useToolQuery('affiliate-programs.get', isNew ? null : { id: programId });
  const offers = useToolQuery('memberships.offers.list', {});
  const [draft, setDraft] = useState<Draft>(blank);
  const server = useRef(blank);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [adding, setAdding] = useState(false);
  const [open, setOpen] = useState<string | null>(null);
  const p = program.data;
  const own = useOwnCurrency() ?? '';
  const currency = draft.currency || own;
  useEffect(() => {
    if (!p) return;
    const was = server.current;
    const now = draftOf(p);
    server.current = now;
    setDraft((d) => withServer(d, was, now));
  }, [p]);
  const set = (change: Partial<Draft>) => setDraft((d) => ({ ...d, ...change }));
  const back = () => void navigate({ to: '/s/$subAccountId/marketing', params: { subAccountId }, search: { type: 'affiliates' } });
  const fail = (e: ToolCallError) => {
    setError(e);
    return true;
  };

  const input = (): ToolInput<'affiliate-programs.create'> => ({
    name: draft.name.trim(),
    productIds: draft.productIds,
    offerIds: draft.offerIds,
    commission: draft.type === 'percent' ? { type: 'percent', percent: num(draft.percent) } : { type: 'fixed', amount: { amountMicros: draft.amount ?? 0, currency }, per: draft.per },
    duration: draft.duration === 'months' ? { kind: 'months', months: num(draft.months) } : { kind: draft.duration },
    referralWindowDays: num(draft.window),
    waitingDays: num(draft.waitingDays),
    levels: draft.levels.map((l) => ({ percent: num(l) })),
    rateSteps: draft.steps.map((s) => ({ afterSales: num(s.afterSales), percent: num(s.percent) })),
  });

  const save = async () => {
    setError(null);
    if (isNew) {
      const made = await act({
        tool: 'affiliate-programs.create',
        input: { ...input(), ...(draft.landingUrl.trim() ? { landingUrl: draft.landingUrl.trim() } : {}) },
        done: () => t('marketing.aff.programSaved'),
        refresh: AFFILIATE_READS,
        onError: fail,
      });
      if (!made) return;
      server.current = draft;
      onMade(made.id);
      void navigate({ to: '/s/$subAccountId/marketing/affiliates/programs/$programId', params: { subAccountId, programId: made.id }, replace: true });
      return;
    }
    await act({ tool: 'affiliate-programs.update', input: { id: programId, ...input(), landingUrl: draft.landingUrl.trim() || null }, done: () => t('marketing.aff.programSaved'), refresh: AFFILIATE_READS, onError: fail });
  };
  const remove = async () => {
    const done = await act({ tool: 'affiliate-programs.delete', input: { id: programId }, done: () => t('marketing.aff.programDeleted'), refresh: AFFILIATE_READS, onError: fail });
    if (done) back();
  };

  const terms = (
    <Card title={t('marketing.aff.terms')}>
      <div className="grid gap-3 p-3 sm:grid-cols-2">
        <div className="flex flex-col gap-1 sm:col-span-2">
          <Label htmlFor="program-name">{t('marketing.aff.programName')}</Label>
          <Input id="program-name" value={draft.name} onChange={(e) => set({ name: e.target.value })} data-testid="program-name" />
        </div>
        <div className="flex flex-col gap-1">
          <Label htmlFor="program-type">{t('marketing.aff.commissionType')}</Label>
          <Select value={draft.type} onValueChange={(v) => set({ type: v as Draft['type'] })}>
            <SelectTrigger id="program-type" data-testid="program-type">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="percent">{t('marketing.aff.type.percent')}</SelectItem>
              <SelectItem value="fixed">{t('marketing.aff.type.fixed')}</SelectItem>
            </SelectContent>
          </Select>
        </div>
        {draft.type === 'percent' ? (
          <div className="flex flex-col gap-1">
            <Label htmlFor="program-percent">{t('marketing.aff.percent')}</Label>
            <Input id="program-percent" inputMode="decimal" value={draft.percent} onChange={(e) => set({ percent: e.target.value })} data-testid="program-percent" />
          </div>
        ) : (
          <>
            <div className="flex flex-col gap-1">
              <Label htmlFor="program-amount">{t('marketing.aff.amount')}</Label>
              <div className="flex gap-2">
                <MoneyInput id="program-amount" className="flex-1" value={draft.amount} onChange={(amount) => set({ amount })} currency={currency} />
                <CurrencySelect value={currency} onChange={(currency) => set({ currency })} />
              </div>
            </div>
            <div className="flex flex-col gap-1">
              <Label htmlFor="program-per">{t('marketing.aff.per')}</Label>
              <Select value={draft.per} onValueChange={(v) => set({ per: v as Draft['per'] })}>
                <SelectTrigger id="program-per">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="sale">{t('marketing.aff.per.sale')}</SelectItem>
                  <SelectItem value="contact">{t('marketing.aff.per.contact')}</SelectItem>
                </SelectContent>
              </Select>
            </div>
          </>
        )}
        <div className="flex flex-col gap-1">
          <Label htmlFor="program-duration">{t('marketing.aff.lasts')}</Label>
          <div className="flex gap-2">
            <Select value={draft.duration} onValueChange={(v) => set({ duration: v as Draft['duration'] })}>
              <SelectTrigger id="program-duration" className="flex-1" data-testid="program-duration">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="first">{t('marketing.aff.duration.first')}</SelectItem>
                <SelectItem value="months">{t('marketing.aff.duration.months')}</SelectItem>
                <SelectItem value="lifetime">{t('marketing.aff.duration.lifetime')}</SelectItem>
              </SelectContent>
            </Select>
            {draft.duration === 'months' ? <Input className="w-20" inputMode="numeric" aria-label={t('marketing.aff.duration.months')} value={draft.months} onChange={(e) => set({ months: e.target.value })} data-testid="program-months" /> : null}
          </div>
        </div>
        <div className="flex flex-col gap-1">
          <Label htmlFor="program-window">{t('marketing.aff.window')}</Label>
          <Input id="program-window" inputMode="numeric" value={draft.window} onChange={(e) => set({ window: e.target.value })} data-testid="program-window" />
        </div>
        <div className="flex flex-col gap-1">
          <Label htmlFor="program-waiting">{t('marketing.aff.waitingDays')}</Label>
          <Input id="program-waiting" inputMode="numeric" value={draft.waitingDays} onChange={(e) => set({ waitingDays: e.target.value })} />
        </div>
        <div className="flex flex-col gap-1 sm:col-span-2">
          <Label htmlFor="program-landing">{t('marketing.aff.landing')}</Label>
          <Input id="program-landing" type="url" value={draft.landingUrl} onChange={(e) => set({ landingUrl: e.target.value })} placeholder={t('marketing.aff.landingHint')} />
        </div>
        <div className="flex flex-col gap-1">
          <span className="text-small-medium text-text-muted">{t('marketing.aff.products')}</span>
          <ListedPickers of={PRODUCTS} label={t('marketing.aff.products')} value={draft.productIds} onChange={(productIds) => set({ productIds })} testId="program-products" />
        </div>
        <div className="flex flex-col gap-1">
          <span className="text-small-medium text-text-muted">{t('marketing.aff.offers')}</span>
          <div className="flex max-h-40 flex-col gap-1 overflow-y-auto" data-testid="program-offers">
            {(offers.data?.offers ?? []).map((offer) => (
              <label key={offer.id} className="flex min-h-control items-center gap-2 text-body">
                <Checkbox checked={draft.offerIds.includes(offer.id)} onCheckedChange={(on) => set({ offerIds: on === true ? [...draft.offerIds, offer.id] : draft.offerIds.filter((id) => id !== offer.id) })} />
                {offer.name}
              </label>
            ))}
            {offers.data?.offers.length === 0 ? <p className="text-body text-text-muted">{t('marketing.aff.noneYet')}</p> : null}
          </div>
        </div>
        <p className="text-small text-text-muted sm:col-span-2">{t('marketing.aff.paysOnHint')}</p>
      </div>
    </Card>
  );

  const tiers = (
    <Card title={t('marketing.aff.tiers')}>
      <div className="flex flex-col gap-3 p-3">
        <fieldset className="flex flex-col gap-2">
          <legend className="pb-1 text-small-medium text-text-muted">{t('marketing.aff.levels')}</legend>
          {draft.levels.map((l, i) => (
            <div key={`level-${String(i)}`} className="flex items-center gap-2">
              <span className="w-28 text-body text-text-secondary">{t('marketing.aff.levelAbove', { level: i + 2 })}</span>
              <Input className="w-24" inputMode="decimal" aria-label={t('marketing.aff.percent')} value={l} onChange={(e) => set({ levels: draft.levels.map((x, j) => (j === i ? e.target.value : x)) })} data-testid={`program-level-${String(i + 2)}`} />
              <span className="text-text-muted">%</span>
              <Button size="icon-sm" variant="ghost" aria-label={t('marketing.slots.remove')} onClick={() => set({ levels: draft.levels.filter((_, j) => j !== i) })}>
                <Icon icon={Trash2} size="sm" />
              </Button>
            </div>
          ))}
          <Button size="sm" className="self-start" disabled={draft.levels.length >= 9} onClick={() => set({ levels: [...draft.levels, '5'] })} data-testid="program-level-add">
            <Icon icon={Plus} size="sm" />
            {t('marketing.aff.addLevel')}
          </Button>
        </fieldset>
        <fieldset className="flex flex-col gap-2">
          <legend className="pb-1 text-small-medium text-text-muted">{t('marketing.aff.steps')}</legend>
          {draft.steps.map((s, i) => (
            <div key={`step-${String(i)}`} className="flex flex-wrap items-center gap-2">
              <span className="text-body text-text-secondary">{t('marketing.aff.stepAfter')}</span>
              <Input className="w-20" inputMode="numeric" aria-label={t('marketing.aff.stepSales')} value={s.afterSales} onChange={(e) => set({ steps: draft.steps.map((x, j) => (j === i ? { ...x, afterSales: e.target.value } : x)) })} />
              <span className="text-body text-text-secondary">{t('marketing.aff.stepPays')}</span>
              <Input className="w-20" inputMode="decimal" aria-label={t('marketing.aff.percent')} value={s.percent} onChange={(e) => set({ steps: draft.steps.map((x, j) => (j === i ? { ...x, percent: e.target.value } : x)) })} />
              <span className="text-text-muted">%</span>
              <Button size="icon-sm" variant="ghost" aria-label={t('marketing.slots.remove')} onClick={() => set({ steps: draft.steps.filter((_, j) => j !== i) })}>
                <Icon icon={Trash2} size="sm" />
              </Button>
            </div>
          ))}
          <Button size="sm" className="self-start" disabled={draft.steps.length >= 20} onClick={() => set({ steps: [...draft.steps, { afterSales: '10', percent: '25' }] })}>
            <Icon icon={Plus} size="sm" />
            {t('marketing.aff.addStep')}
          </Button>
        </fieldset>
      </div>
    </Card>
  );

  const body = (
    <div className="flex flex-col gap-4 px-6 py-4" data-testid="program-editor">
      {error ? <Notice tone="danger" title={error.message} data-testid="program-error" /> : null}
      {!isNew ? <p className="text-small text-text-muted">{t('marketing.aff.newOnly')}</p> : null}
      <div className="grid gap-4 lg:grid-cols-3">
        <div className="flex min-w-0 flex-col gap-4 lg:col-span-2">{terms}</div>
        <div className="flex min-w-0 flex-col gap-4">{tiers}</div>
      </div>
      {!isNew && p ? (
        <>
          <ProgramFigures programId={p.id} />
          <Card
            title={t('marketing.aff.list.affiliates')}
            actions={
              <Button size="sm" onClick={() => setAdding(true)} data-testid="program-affiliate-add">
                <Icon icon={UserPlus} size="sm" />
                {t('marketing.aff.add')}
              </Button>
            }
          >
            <div className="p-3">
              <AffiliateTable programId={p.id} status={undefined} onOpen={setOpen} />
            </div>
          </Card>
          <AddAffiliateDialog open={adding} onClose={() => setAdding(false)} programId={p.id} />
          <AffiliateSheet id={open} onClose={() => setOpen(null)} />
        </>
      ) : null}
    </div>
  );

  return (
    <div className="flex min-h-full flex-col" data-testid="program-page">
      <PageHeader
        title={
          <span className="flex items-center gap-2">
            <Button size="icon-sm" variant="ghost" onClick={back} aria-label={t('marketing.back')}>
              <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
            </Button>
            {isNew ? t('marketing.aff.newProgram') : p?.name || t('marketing.aff.program')}
          </span>
        }
        actions={
          <>
            {!isNew ? (
              <Button variant="ghost" onClick={() => void remove()} data-testid="program-delete">
                <Icon icon={Trash2} size="sm" />
                <span className="max-md:sr-only">{t('marketing.aff.deleteProgram')}</span>
              </Button>
            ) : null}
            <Button variant="primary" disabled={!draft.name.trim()} onClick={() => void save()} data-testid="program-save">
              <Icon icon={Save} size="sm" />
              {t('marketing.save')}
            </Button>
          </>
        }
      />
      {isNew || server.current !== blank ? (
        body
      ) : (
        <ReadState query={program} empty={() => false} icon={Users} emptyTitle="" testId="program">
          {() => body}
        </ReadState>
      )}
    </div>
  );
}

const AFFILIATE_FIGURES = ['affiliates.clicks', 'affiliates.new-contacts', 'affiliates.sales', 'affiliates.revenue', 'affiliates.commissions-owed', 'affiliates.commissions-paid'] as const;

function ProgramFigures({ programId }: { programId: string }) {
  const { t } = useApp();
  const zone = useZone();
  const text = useFigureText();
  const [period, setPeriod] = useState<PeriodChoice>({ preset: 'this-month' });
  const base = periodInput(period, zone);
  const results = useMetrics(AFFILIATE_FIGURES, base ? { period: base, breakdowns: ['affiliateId'], filter: { field: 'programId', op: 'is', value: programId } } : null);
  const failed = results.find((r) => r.error)?.error ?? null;
  const affiliates = useToolQuery('affiliates.list', { programId });
  const ids = new Set<string>();
  for (const r of results) for (const row of r.data?.rows ?? []) if (row.key['affiliateId']) ids.add(row.key['affiliateId']);
  const contactOf = (id: string) => affiliates.data?.affiliates.find((a) => a.id === id)?.contactId ?? null;
  const cell = (i: number, id: string) => {
    const result = results[i]?.data;
    if (!result) return '';
    return text(result.rows.find((x) => x.key['affiliateId'] === id) ?? { value: 0, currency: null, byCurrency: [] }, result.unit);
  };
  return (
    <Card title={t('marketing.aff.figures')} actions={<PeriodPicker value={period} onChange={setPeriod} zone={zone} testId="program-period" />}>
      <div className="flex flex-col gap-3 p-3" data-testid="program-figures">
        {failed ? <Notice tone="danger" title={failed.message} data-testid="program-figures-error" /> : null}
        <div className="grid grid-cols-2 gap-2 sm:grid-cols-3 lg:grid-cols-6">
          {AFFILIATE_FIGURES.map((metric, i) => {
            const r = results[i];
            return <Stat key={metric} label={t(`marketing.aff.figure.${metric}` as MessageKey)} value={r?.data ? text(r.data.total, r.data.unit) : '—'} loading={base !== null && r?.data === undefined && !r?.error} />;
          })}
        </div>
        {ids.size ? (
          <Table data-testid="program-figures-table">
            <TableHeader>
              <TableRow>
                <TableHead>{t('marketing.aff.col.affiliate')}</TableHead>
                {AFFILIATE_FIGURES.map((metric) => (
                  <TableHead key={metric} className="text-end">
                    {t(`marketing.aff.figure.${metric}` as MessageKey)}
                  </TableHead>
                ))}
              </TableRow>
            </TableHeader>
            <TableBody>
              {[...ids].map((id) => (
                <TableRow key={id} data-testid={`program-figures-row-${id}`}>
                  <TableCell>
                    <ContactName id={contactOf(id)} />
                  </TableCell>
                  {AFFILIATE_FIGURES.map((metric, i) => (
                    <TableCell key={metric} className="text-end">
                      <Mono>{cell(i, id)}</Mono>
                    </TableCell>
                  ))}
                </TableRow>
              ))}
            </TableBody>
          </Table>
        ) : null}
      </div>
    </Card>
  );
}
