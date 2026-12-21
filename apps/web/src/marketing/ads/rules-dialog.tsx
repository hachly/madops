// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Dialog, DialogContent, FieldRow, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch } from '@mados/ui';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useAct } from '../../money/common.tsx';
import { MoneyInput } from '../../shared/money-input.tsx';
import { AD_READS, useAdMoney, type AdAccountRow } from './common.tsx';

export type AdRule = ToolOutput<'ad-rules.list'>['rules'][number];
type Metric = AdRule['metric'];
type Level = AdRule['level'];

export const RULE_METRICS: readonly Metric[] = ['cost-per-lead', 'cost-per-conversion', 'cpc', 'spend', 'ctr', 'leads', 'conversions', 'clicks', 'impressions'];
export const RULE_LEVELS: readonly Level[] = ['campaign', 'ad-set', 'ad'];
const MONEY: ReadonlySet<Metric> = new Set(['cost-per-lead', 'cost-per-conversion', 'cpc', 'spend']);

export const unitOf = (metric: Metric): 'money' | 'percent' | 'count' => (MONEY.has(metric) ? 'money' : metric === 'ctr' ? 'percent' : 'count');

export function useRuleValue(): (metric: Metric, value: number, currency: string) => string {
  const { t, format } = useApp();
  const money = useAdMoney();
  return (metric, value, currency) => {
    const unit = unitOf(metric);
    if (unit === 'money') return money(value, currency);
    if (unit === 'percent') return t('ads.rules.percent', { value: format.number(value) });
    return format.number(value);
  };
}

export function useRuleTargets(level: Level | null, adAccountId: string | null): { id: string; name: string }[] {
  const input = adAccountId ? { adAccountId, limit: 200 } : null;
  const campaigns = useToolQuery('ad-campaigns.list', level === 'campaign' ? input : null);
  const sets = useToolQuery('ad-sets.list', level === 'ad-set' ? input : null);
  const ads = useToolQuery('ads.list', level === 'ad' ? input : null);
  if (level === 'campaign') return (campaigns.data?.adCampaigns ?? []).map((c) => ({ id: c.id, name: c.name }));
  if (level === 'ad-set') return (sets.data?.adSets ?? []).map((s) => ({ id: s.id, name: s.name }));
  if (level === 'ad') return (ads.data?.ads ?? []).map((a) => ({ id: a.id, name: a.name }));
  return [];
}

export function RuleDialog({ rule, accounts, onClose }: { rule: AdRule | null; accounts: readonly AdAccountRow[]; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const [name, setName] = useState(rule?.name ?? '');
  const [adAccountId, setAdAccountId] = useState(rule?.adAccountId ?? accounts[0]?.id ?? '');
  const [level, setLevel] = useState<Level>(rule?.level ?? 'ad');
  const [only, setOnly] = useState((rule?.targetIds.length ?? 0) > 0);
  const [targetIds, setTargetIds] = useState<string[]>(rule?.targetIds ?? []);
  const [metric, setMetric] = useState<Metric>(rule?.metric ?? 'cost-per-lead');
  const [op, setOp] = useState<AdRule['op']>(rule?.op ?? 'above');
  const [value, setValue] = useState<number | null>(rule?.value ?? null);
  const [days, setDays] = useState(rule?.days ?? 3);
  const [action, setAction] = useState<AdRule['action']>(rule?.action ?? 'pause');
  const [active, setActive] = useState(rule?.active ?? true);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const account = accounts.find((a) => a.id === adAccountId);
  const targets = useRuleTargets(only ? level : null, adAccountId || null);
  const unit = unitOf(metric);
  const ready = name.trim() !== '' && adAccountId !== '' && value !== null && value >= 0 && days >= 1 && days <= 90 && (!only || targetIds.length > 0);

  const save = async () => {
    if (value === null) return;
    setError(null);
    setBusy(true);
    const fields = { name: name.trim(), level, targetIds: only ? targetIds : [], metric, op, value, days, action, active } satisfies Omit<ToolInput<'ad-rules.create'>, 'adAccountId'>;
    const onError = (e: { message: string }) => {
      setError(e.message);
      return true;
    };
    const out = rule
      ? await act({ tool: 'ad-rules.update', input: { id: rule.id, ...fields }, done: () => t('ads.rules.saved', { name: fields.name }), refresh: [...AD_READS], onError })
      : await act({ tool: 'ad-rules.create', input: { adAccountId, ...fields }, done: () => t('ads.rules.added', { name: fields.name }), refresh: [...AD_READS], onError });
    setBusy(false);
    if (out) onClose();
  };

  return (
    <Dialog open onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={rule ? t('ads.rules.edit') : t('ads.rules.new')} closeLabel={t('shell.close')} data-testid="ads-rule-dialog">
        <form
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            if (ready && !busy) void save();
          }}
        >
          <FieldRow label={t('ads.rules.name')} htmlFor="ads-rule-name">
            <Input id="ads-rule-name" value={name} onChange={(e) => setName(e.target.value)} placeholder={t('ads.rules.namePlaceholder')} data-testid="ads-rule-name" />
          </FieldRow>
          <FieldRow label={t('ads.rules.account')} htmlFor="ads-rule-account">
            <Select
              value={adAccountId}
              disabled={rule !== null}
              onValueChange={(v) => {
                setAdAccountId(v);
                setTargetIds([]);
                setValue(null);
              }}
            >
              <SelectTrigger id="ads-rule-account" data-testid="ads-rule-account">
                <SelectValue placeholder={t('ads.rules.pickAccount')} />
              </SelectTrigger>
              <SelectContent>
                {accounts.map((a) => (
                  <SelectItem key={a.id} value={a.id}>
                    {a.name} · {a.networkLabel}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
          <fieldset className="flex flex-col gap-2">
            <legend className="pb-1.5 text-body-medium text-text">{t('ads.rules.watches')}</legend>
            <Select
              value={level}
              onValueChange={(v) => {
                setLevel(v as Level);
                setTargetIds([]);
              }}
            >
              <SelectTrigger aria-label={t('ads.rules.level')} data-testid="ads-rule-level">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {RULE_LEVELS.map((l) => (
                  <SelectItem key={l} value={l}>
                    {t(`ads.rules.level.${l}` as MessageKey)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <div role="radiogroup" aria-label={t('ads.rules.which')} className="flex flex-wrap gap-4 pt-1">
              {[false, true].map((o) => (
                <label key={String(o)} className="flex items-center gap-2 text-body text-text">
                  <input type="radio" name="ads-rule-which" className="size-4 accent-accent" checked={only === o} onChange={() => setOnly(o)} data-testid={o ? 'ads-rule-only' : 'ads-rule-all'} />
                  {o ? t('ads.rules.onlyThese') : t(`ads.rules.every.${level}` as MessageKey)}
                </label>
              ))}
            </div>
            {only ? (
              <div className="flex max-h-48 flex-col gap-0.5 overflow-y-auto rounded-md border border-border p-2" data-testid="ads-rule-targets">
                {targets.length === 0 ? <p className="px-1 py-1 text-small text-text-muted">{t(`ads.rules.noTargets.${level}` as MessageKey)}</p> : null}
                {targets.map((x) => (
                  <label key={x.id} className="flex min-h-control items-center gap-2 rounded-sm px-1 text-body hover:bg-hover">
                    <Checkbox checked={targetIds.includes(x.id)} onCheckedChange={(c) => setTargetIds((now) => (c === true ? [...now, x.id] : now.filter((id) => id !== x.id)))} data-testid={`ads-rule-target-${x.name}`} />
                    <span className="min-w-0 truncate">{x.name}</span>
                  </label>
                ))}
              </div>
            ) : null}
          </fieldset>
          <fieldset className="flex flex-col gap-2">
            <legend className="pb-1.5 text-body-medium text-text">{t('ads.rules.when')}</legend>
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
              <Select
                value={metric}
                onValueChange={(v) => {
                  if (unitOf(v as Metric) !== unit) setValue(null);
                  setMetric(v as Metric);
                }}
              >
                <SelectTrigger aria-label={t('ads.rules.metric')} data-testid="ads-rule-metric">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {RULE_METRICS.map((m) => (
                    <SelectItem key={m} value={m}>
                      {t(`ads.rules.metric.${m}` as MessageKey)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              <Select value={op} onValueChange={(v) => setOp(v as AdRule['op'])}>
                <SelectTrigger aria-label={t('ads.rules.op')} data-testid="ads-rule-op">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="above">{t('ads.rules.op.above')}</SelectItem>
                  <SelectItem value="below">{t('ads.rules.op.below')}</SelectItem>
                </SelectContent>
              </Select>
              <div data-testid="ads-rule-value">
                {unit === 'money' ? (
                  account ? <MoneyInput value={value} onChange={setValue} currency={account.currency} label={t('ads.rules.value')} /> : null
                ) : (
                  <div className="flex items-center gap-2">
                    <Input
                      type="number"
                      min={0}
                      step={unit === 'percent' ? 0.01 : 1}
                      aria-label={t('ads.rules.value')}
                      data-testid="ads-rule-value-input"
                      value={value ?? ''}
                      onChange={(e) => setValue(e.target.value === '' ? null : unit === 'percent' ? Number(e.target.value) : Math.trunc(Number(e.target.value)))}
                    />
                    {unit === 'percent' ? <span className="text-body text-text-muted">{t('ads.rules.percentSign')}</span> : null}
                  </div>
                )}
              </div>
              <div className="flex items-center gap-2">
                <span className="shrink-0 text-body text-text-muted">{t('ads.rules.overLast')}</span>
                <Input type="number" min={1} max={90} className="w-20" aria-label={t('ads.rules.days')} value={days} onChange={(e) => setDays(Math.trunc(Number(e.target.value)) || 0)} data-testid="ads-rule-days" />
                <span className="text-body text-text-muted">{t('ads.rules.daysUnit', { count: days })}</span>
              </div>
            </div>
          </fieldset>
          <fieldset className="flex flex-col gap-2">
            <legend className="pb-1.5 text-body-medium text-text">{t('ads.rules.then')}</legend>
            <div role="radiogroup" aria-label={t('ads.rules.then')} className="flex flex-col gap-2">
              {(['pause', 'notify'] as const).map((a) => (
                <label key={a} className="flex items-center gap-2 text-body text-text">
                  <input type="radio" name="ads-rule-action" className="size-4 accent-accent" checked={action === a} onChange={() => setAction(a)} data-testid={`ads-rule-action-${a}`} />
                  {t(`ads.rules.action.${a}.${level}` as MessageKey)}
                </label>
              ))}
            </div>
          </fieldset>
          <label className="flex items-center gap-2 text-body text-text">
            <Switch checked={active} onCheckedChange={setActive} data-testid="ads-rule-active" />
            {t('ads.rules.isOn')}
          </label>
          {error ? <Notice tone="danger" title={error} data-testid="ads-rule-error" /> : null}
          <div className="flex justify-end gap-2">
            <Button type="button" onClick={onClose} data-testid="ads-rule-cancel">
              {t('ads.rules.cancel')}
            </Button>
            <Button type="submit" variant="primary" disabled={!ready || busy} data-testid="ads-rule-save">
              {rule ? t('ads.rules.save') : t('ads.rules.add')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
