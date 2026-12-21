// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Checkbox, Icon, Notice, Select, SelectContent, SelectItem, SelectTrigger, Tag, Textarea } from '@mados/ui';
import { Info } from 'lucide-react';
import type { ToolCallError } from '../../../api/tools.ts';
import { useApp } from '../../../app-context.tsx';
import { MoneyInput } from '../../../shared/money-input.tsx';
import type { AdRules } from '../common.tsx';
import { Keywords } from './editor-keywords.tsx';
import { atNetwork, merged, type Campaign, type CampaignPatch } from './editor-model.ts';
import { ChoiceCard, Field, FigureStrip, FixedLine, LevelNotices, RefusalNotice, Section, Segmented, useWord } from './editor-parts.tsx';

export interface CampaignFormProps {
  saved: Campaign;
  patch: CampaignPatch;
  onPatch: (next: CampaignPatch) => void;
  rules: AdRules;
  timeZone: string;
  error: ToolCallError | null;
}

export function CampaignForm({ saved, patch, onPatch, rules, timeZone, error }: CampaignFormProps) {
  const { t, format } = useApp();
  const word = useWord();
  const view = merged(saved, patch);
  const fixed = atNetwork(saved);
  const set = (change: CampaignPatch) => onPatch({ ...patch, ...change });
  const objectives = rules.objectives.includes(view.objective) || view.objective === '' ? rules.objectives : [view.objective, ...rules.objectives];
  const levels = rules.budgetLevels;
  const budget = view.budget ?? null;
  const bidding = view.bidding ?? { strategy: 'maximize_clicks' };
  const strategies = ['maximize_clicks', 'maximize_conversions', 'manual_cpc'] as const;

  const placeBudget = (at: 'campaign' | 'ad-set') => {
    if (at === view.budgetAt) return;
    const next: CampaignPatch = { ...patch, budgetAt: at };
    if (at === 'ad-set') {
      delete next.budget;
    } else {
      next.shareBudget = false;
      if (!view.budget) next.budget = { kind: 'daily', amountMicros: rules.minDailyBudgetMicros };
    }
    onPatch(next);
  };

  return (
    <div className="flex flex-col gap-6" data-testid="ads-editor-campaign">
      <LevelNotices delivery={saved.delivery} reason={saved.deliveryReason} conflict={saved.conflict} />
      <RefusalNotice error={error} shown={['objective', 'budget', 'bidding', 'specialAdCategories']} />
      {fixed ? <FigureStrip kind="campaign" id={saved.id} currency={saved.currency} timeZone={timeZone} /> : null}
      {fixed ? <FixedLine /> : null}
      <Section>
        <Field id="ads-editor-objective" label={t('ads.editor.objective')} required error={error?.fieldMessage('objective') ?? null}>
          <Select value={view.objective} onValueChange={(v) => set({ objective: v })} disabled={fixed}>
            <SelectTrigger id="ads-editor-objective" className="max-w-100" data-testid="ads-editor-objective">
              <span className="truncate">{view.objective ? word('ads.objective', view.objective) : t('ads.editor.pickObjective')}</span>
            </SelectTrigger>
            <SelectContent>
              {objectives.map((o) => (
                <SelectItem key={o} value={o}>
                  {word('ads.objective', o)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
        {view.network === 'google-ads' ? (
          <Field id="ads-editor-bidding" label={t('ads.editor.bidding')} error={error?.fieldMessage('bidding') ?? null}>
            <Select value={bidding.strategy} disabled={bidding.strategy === 'external'} onValueChange={(value) => {
              const strategy = strategies.find((s) => s === value);
              if (strategy) set({ bidding: { strategy } });
            }}>
              <SelectTrigger id="ads-editor-bidding" className="max-w-100">
                {bidding.strategy === 'external' ? bidding.name : word('ads.editor.bidding', bidding.strategy)}
              </SelectTrigger>
              <SelectContent>
                {strategies.map((s) => <SelectItem key={s} value={s}>{word('ads.editor.bidding', s)}</SelectItem>)}
              </SelectContent>
            </Select>
            {bidding.strategy === 'external' ? <span className="text-small text-text-muted">{t('ads.editor.bidding.external')}</span> : null}
            {bidding.strategy === 'manual_cpc' ? <span className="text-small text-text-muted">{t('ads.editor.bidding.setHint')}</span> : null}
          </Field>
        ) : null}
        {view.network === 'google-ads' && (bidding.strategy === 'maximize_clicks' || bidding.strategy === 'maximize_conversions') ? (
          <Field id="ads-editor-bidding-amount" label={t(bidding.strategy === 'maximize_clicks' ? 'ads.editor.bidding.maxCpc' : 'ads.editor.bidding.targetCpa')}>
            <MoneyInput id="ads-editor-bidding-amount" className="max-w-100" currency={saved.currency}
              value={(bidding.strategy === 'maximize_clicks' ? bidding.maxCpcMicros : bidding.targetCpaMicros) ?? null}
              onChange={(amount) => set({ bidding: bidding.strategy === 'maximize_clicks'
                ? { strategy: bidding.strategy, ...(amount === null ? {} : { maxCpcMicros: amount }) }
                : { strategy: bidding.strategy, ...(amount === null ? {} : { targetCpaMicros: amount }) } })}
            />
          </Field>
        ) : null}
        {rules.targeting.includes('keywords') ? (
          <Keywords exclusions keywords={view.negativeKeywords} disabled={fixed} onChange={(words) => set({ negativeKeywords: words.map(({ text, matchType }) => ({ text, matchType })) })} />
        ) : null}
        {rules.specialAdCategories.length > 0 ? (
          <Field id="ads-editor-categories" label={t('ads.editor.categories')} help={t('ads.editor.categoriesHint')} error={error?.fieldMessage('specialAdCategories') ?? null}>
            <Select value="" onValueChange={(v) => set({ specialAdCategories: [...view.specialAdCategories, v] })} disabled={fixed || rules.specialAdCategories.every((c) => view.specialAdCategories.includes(c))}>
              <SelectTrigger id="ads-editor-categories" className="max-w-100" data-testid="ads-editor-categories">
                <span className="truncate text-text-placeholder">{t('ads.editor.addCategory')}</span>
              </SelectTrigger>
              <SelectContent>
                {rules.specialAdCategories
                  .filter((c) => !view.specialAdCategories.includes(c))
                  .map((c) => (
                    <SelectItem key={c} value={c}>
                      {word('ads.editor.category', c)}
                    </SelectItem>
                  ))}
              </SelectContent>
            </Select>
            <div className="flex flex-wrap gap-1.5" data-testid="ads-editor-category-chips">
              {view.specialAdCategories.length === 0 ? (
                <Tag>{t('ads.editor.noCategory')}</Tag>
              ) : (
                view.specialAdCategories.map((c) => (
                  <Tag key={c} {...(fixed ? {} : { removeLabel: t('ads.editor.removeNamed', { name: word('ads.editor.category', c) }), onRemove: () => set({ specialAdCategories: view.specialAdCategories.filter((x) => x !== c) }) })}>
                    {word('ads.editor.category', c)}
                  </Tag>
                ))
              )}
            </div>
          </Field>
        ) : null}
      </Section>
      <Section title={t('ads.editor.budget')} testId="ads-editor-campaign-budget">
        {levels.length > 1 ? (
          <div role="radiogroup" aria-label={t('ads.editor.budget')} className="flex flex-col gap-3 sm:flex-row">
            <ChoiceCard selected={view.budgetAt === 'campaign'} title={t('ads.editor.budgetAt.campaign')} onSelect={() => placeBudget('campaign')} disabled={fixed} testId="ads-editor-budget-at-campaign" />
            <ChoiceCard selected={view.budgetAt === 'ad-set'} title={t('ads.editor.budgetAt.adSet')} onSelect={() => placeBudget('ad-set')} disabled={fixed} testId="ads-editor-budget-at-set" />
          </div>
        ) : null}
        {view.budgetAt === 'ad-set' ? (
          <label className="flex items-start gap-2">
            <Checkbox className="mt-0.5" checked={view.shareBudget} disabled={fixed} onCheckedChange={(c) => set({ shareBudget: c === true })} data-testid="ads-editor-share-budget" />
            <span className="text-body-medium text-text">{t('ads.editor.share')}</span>
          </label>
        ) : null}
        {view.budgetAt === 'campaign' ? (
          <Field id="ads-editor-campaign-amount" label={t('ads.editor.campaignBudget')} error={error?.fieldMessage('budget') ?? null}>
            <div className="flex max-w-120 flex-col gap-2 rounded-md border border-border bg-surface-subtle p-3">
              <Segmented
                value={budget?.kind ?? 'daily'}
                options={[
                  { value: 'daily', label: t('ads.editor.daily') },
                  { value: 'lifetime', label: t('ads.editor.lifetime') },
                ]}
                onChange={(kind) => set({ budget: { kind, amountMicros: budget?.amountMicros ?? rules.minDailyBudgetMicros } })}
                label={t('ads.editor.budgetKind')}
                testId="ads-editor-campaign-kind"
              />
              <MoneyInput id="ads-editor-campaign-amount" value={budget?.amountMicros ?? null} onChange={(v) => (v === null ? undefined : set({ budget: { kind: budget?.kind ?? 'daily', amountMicros: v } }))} currency={saved.currency} />
              <span className="text-small text-text-muted">{t('ads.editor.least', { amount: format.micros(rules.minDailyBudgetMicros, saved.currency) })}</span>
            </div>
          </Field>
        ) : null}
        {levels.length > 1 && !fixed ? (
          <div className="flex items-start gap-2 rounded-md bg-surface-subtle p-3 text-body text-text-secondary" data-testid="ads-editor-budget-note">
            <Icon icon={Info} size="sm" className="mt-0.5 shrink-0 text-text-muted" />
            <span>{t('ads.editor.budgetNote')}</span>
          </div>
        ) : null}
        {view.budgetAt === 'ad-set' && levels.length === 1 ? <Notice tone="info" title={t('ads.editor.budgetOnSets')} /> : null}
      </Section>
      <Section>
        <Field id="ads-editor-campaign-notes" label={t('ads.editor.notes')}>
          <Textarea id="ads-editor-campaign-notes" rows={3} value={view.notes} onChange={(e) => set({ notes: e.target.value })} data-testid="ads-editor-campaign-notes" />
        </Field>
      </Section>
    </div>
  );
}
