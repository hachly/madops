// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, FieldRow, Icon, Input, Notice, Textarea } from '@mados/ui';
import { Plus, Trash2 } from 'lucide-react';
import { useState } from 'react';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useLeaveGuard } from '../../shared/leave-guard.tsx';
import { useAct } from '../../money/common.tsx';
import { FORM_READS } from './common.ts';
import type { Form, ScoreRange, Scoring } from './types.ts';
import { LinkField } from '../../shared/link-field.tsx';

const HEX = /^#[0-9a-f]{6}$/i;

function maxPoints(form: Form): number {
  let most = 0;
  for (const field of form.fields) {
    const points = Object.values(field.scoring ?? {}).filter((v): v is number => typeof v === 'number');
    if (points.length === 0) continue;
    most += field.type === 'checkbox' ? points.filter((p) => p > 0).reduce((a, b) => a + b, 0) : points.reduce((a, b) => Math.max(a, b), 0);
  }
  return most;
}

function startingTiers(max: number, words: { low: string; mid: string; high: string; lowText: string; midText: string; highText: string }): ScoreRange[] {
  const third = Math.max(1, Math.round(max / 3));
  return [
    { from: 0, to: third - 1, title: words.low, result: words.lowText },
    { from: third, to: 2 * third - 1, title: words.mid, result: words.midText },
    { from: 2 * third, to: Math.max(max, 2 * third), title: words.high, result: words.highText },
  ];
}

export function ResultsEditor({ form }: { form: Form }) {
  const { t } = useApp();
  const act = useAct();
  const start: Scoring = form.scoring ?? { mode: 'points', ranges: [], categories: [], saveTo: null };
  const [tiers, setTiers] = useState<ScoreRange[]>(start.ranges);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const max = maxPoints(form);
  const dirty = JSON.stringify(tiers) !== JSON.stringify(start.ranges);
  const guard = useLeaveGuard(() => dirty, { place: (search) => search['view'] ?? 'fields' });
  const change = (i: number, patch: Partial<ScoreRange>) => setTiers((now) => now.map((tier, j) => (j === i ? clean({ ...tier, ...patch }) : tier)));

  const save = async () => {
    setBusy(true);
    setError(null);
    await act({
      tool: 'sites.forms.update',
      input: { id: form.id, scoring: { ...start, ranges: tiers } },
      done: () => t('sites.form.saved'),
      refresh: FORM_READS,
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    setBusy(false);
  };
  const fieldError = (i: number, key: string) => error?.fieldMessage(`scoring.ranges.${i}.${key}`) ?? null;

  return (
    <section className="flex flex-col gap-4" data-testid="form-results" aria-labelledby="form-results-title">
      {guard.question}
      <div className="flex flex-col gap-0.5">
        <h2 id="form-results-title" className="text-title-sm text-text">
          {t('sites.results.title')}
        </h2>
        <p className="text-body text-text-muted">{t('sites.results.description', { max })}</p>
      </div>
      {error ? <Notice tone="danger" title={t('sites.form.notSaved')} description={error.message} /> : null}
      {start.mode === 'category' ? <Notice tone="info" title={t('sites.results.categoryMode')} /> : null}
      {tiers.length === 0 ? (
        <Card>
          <div className="flex flex-col items-start gap-2 p-3">
            <Button
              variant="secondary"
              onClick={() =>
                setTiers(
                  startingTiers(
                    max,
                    {
                      low: t('sites.results.low'),
                      mid: t('sites.results.mid'),
                      high: t('sites.results.high'),
                      lowText: t('sites.results.lowText'),
                      midText: t('sites.results.midText'),
                      highText: t('sites.results.highText'),
                    },
                  ),
                )
              }
              data-testid="results-start"
            >
              <Icon icon={Plus} size="sm" />
              {t('sites.results.start')}
            </Button>
          </div>
        </Card>
      ) : null}
      {tiers.map((tier, i) => (
        <Card
          key={i}
          title={tier.title || t('sites.results.tier', { n: i + 1 })}
          actions={
            <Button size="icon-sm" variant="ghost" aria-label={t('sites.results.remove')} onClick={() => setTiers(tiers.filter((_, j) => j !== i))}>
              <Icon icon={Trash2} size="sm" />
            </Button>
          }
          data-testid="result-tier"
        >
          <div className="flex flex-col gap-1 p-3">
            <FieldRow label={t('sites.results.name')} htmlFor={`tier-${i}-title`} error={fieldError(i, 'title')}>
              <Input id={`tier-${i}-title`} value={tier.title ?? ''} maxLength={80} onChange={(e) => change(i, { title: e.target.value })} />
            </FieldRow>
            <FieldRow label={t('sites.results.range')} htmlFor={`tier-${i}-from`} error={fieldError(i, 'from') ?? fieldError(i, 'to')}>
              <div className="flex items-center gap-2">
                <Input id={`tier-${i}-from`} type="number" className="w-24" aria-label={t('sites.results.from')} value={String(tier.from)} onChange={(e) => change(i, { from: Number(e.target.value) || 0 })} />
                <span className="text-text-muted">{t('sites.results.to')}</span>
                <Input type="number" className="w-24" aria-label={t('sites.results.toLabel')} value={String(tier.to)} onChange={(e) => change(i, { to: Number(e.target.value) || 0 })} />
              </div>
            </FieldRow>
            <FieldRow label={t('sites.results.colour')} htmlFor={`tier-${i}-colour`} error={fieldError(i, 'colour')}>
              <div className="flex items-center gap-2">
                <input type="color" aria-label={t('sites.results.colour')} className="size-control shrink-0 cursor-pointer rounded-md border border-border bg-surface p-0.5" value={HEX.test(tier.colour ?? '') ? tier.colour : undefined} onChange={(e) => change(i, { colour: e.target.value })} />
                <Input id={`tier-${i}-colour`} className="font-mono" value={tier.colour ?? ''} onChange={(e) => change(i, { colour: e.target.value })} />
              </div>
            </FieldRow>
            <FieldRow label={t('sites.results.words')} htmlFor={`tier-${i}-words`} error={fieldError(i, 'result')}>
              <Textarea id={`tier-${i}-words`} rows={2} value={tier.result} onChange={(e) => change(i, { result: e.target.value })} />
            </FieldRow>
            <FieldRow label={t('sites.results.button')} htmlFor={`tier-${i}-button`} error={fieldError(i, 'button')}>
              <div className="flex flex-col gap-2 sm:flex-row">
                <Input id={`tier-${i}-button`} placeholder={t('sites.results.buttonText')} value={tier.button?.text ?? ''} onChange={(e) => change(i, { button: { text: e.target.value, url: tier.button?.url ?? '' } })} />
                <LinkField label={t('sites.results.buttonUrl')} value={tier.button?.url ?? ''} onChange={(url) => change(i, { button: { text: tier.button?.text ?? '', url } })} />
              </div>
            </FieldRow>
          </div>
        </Card>
      ))}
      <div className="flex flex-wrap justify-between gap-2">
        {tiers.length > 0 ? (
          <Button variant="ghost" onClick={() => setTiers([...tiers, { from: (tiers.at(-1)?.to ?? -1) + 1, to: max, result: '' }])} data-testid="results-add">
            <Icon icon={Plus} size="sm" />
            {t('sites.results.add')}
          </Button>
        ) : (
          <span />
        )}
        <Button variant="primary" disabled={!dirty || busy} onClick={() => void save()} data-testid="results-save">
          {t('records.save')}
        </Button>
      </div>
    </section>
  );
}

function clean(tier: ScoreRange): ScoreRange {
  const out: ScoreRange = { from: tier.from, to: tier.to, result: tier.result };
  if (tier.title?.trim()) out.title = tier.title;
  if (tier.colour?.trim()) out.colour = tier.colour.trim();
  if (tier.button && (tier.button.text.trim() || tier.button.url.trim())) out.button = tier.button;
  return out;
}
