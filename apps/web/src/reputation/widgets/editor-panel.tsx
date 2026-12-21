// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Icon, Input, Label, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Textarea, cn } from '@mados/ui';
import { Check, Copy, LayoutGrid, Minus, Palette, Plus, RefreshCw, Settings2, Star, Type } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { Segmented } from './browse-panel.tsx';
import { COLOR_KEYS, FONTS, HEX, LAYOUTS, LAYOUT_ICONS, colorsOf, webLink, type ColorKey, type Design, type Draft, type ReviewWidget, type Templates } from './types.ts';

type Tab = 'layout' | 'text' | 'style' | 'settings';

export interface Source {
  id: string;
  siteLabel: string;
  name: string;
}

function Field({ label, htmlFor, hint, children }: { label: string; htmlFor?: string | undefined; hint?: string | undefined; children: ReactNode }) {
  return (
    <div className="flex flex-col gap-2">
      {htmlFor ? (
        <Label htmlFor={htmlFor} className="text-body-medium text-text">
          {label}
        </Label>
      ) : (
        <span className="text-body-medium text-text">{label}</span>
      )}
      {children}
      {hint ? <p className="text-small text-text-muted">{hint}</p> : null}
    </div>
  );
}

function Toggle({ label, checked, onChange, testId }: { label: string; checked: boolean; onChange: (next: boolean) => void; testId: string }) {
  return (
    <label className="flex min-h-control items-center justify-between gap-3 text-body text-text-secondary">
      {label}
      <Switch checked={checked} onCheckedChange={onChange} data-testid={testId} />
    </label>
  );
}

function Radios<T extends string>({ name, value, options, onChange }: { name: string; value: T; options: readonly { value: T; label: string }[]; onChange: (next: T) => void }) {
  return (
    <div role="radiogroup" className="flex flex-wrap gap-x-6 gap-y-2">
      {options.map((o) => (
        <label key={o.value} className="flex items-center gap-2 text-body text-text">
          <input type="radio" name={name} value={o.value} checked={o.value === value} onChange={() => onChange(o.value)} className="size-4 accent-accent" data-testid={`${name}-${o.value}`} />
          {o.label}
        </label>
      ))}
    </div>
  );
}

export function EditorPanel({
  draft,
  onChange,
  sources,
  sample,
  themes,
  saved,
  summarising,
  onSummarise,
}: {
  draft: Draft;
  onChange: (next: Draft) => void;
  sources: readonly Source[];
  sample: boolean;
  themes: Templates['themes'] | undefined;
  saved: ReviewWidget | null;
  summarising: boolean;
  onSummarise: () => void;
}) {
  const { t } = useApp();
  const [handOnlyNoted, setHandOnlyNoted] = useState(false);
  const [tab, setTab] = useState<Tab>('layout');
  const [copied, setCopied] = useState(false);
  const d = draft.design;
  const set = (patch: Partial<Draft>) => onChange({ ...draft, ...patch });
  const design = (patch: Partial<Design>) => onChange({ ...draft, design: { ...d, ...patch } });
  const colors = colorsOf(d, themes);
  const colour = (key: ColorKey, value: string) => design({ theme: 'custom', colors: { ...colors, [key]: value.toLowerCase() } });
  const linkBad = d.writeReviewUrl !== null && d.writeReviewUrl.trim() !== '' && webLink(d.writeReviewUrl) === null;

  const tabs = [
    { value: 'layout' as const, label: t('reputation.widget.tab.layout'), icon: <Icon icon={LayoutGrid} size="md" /> },
    { value: 'text' as const, label: t('reputation.widget.tab.text'), icon: <Icon icon={Type} size="md" /> },
    { value: 'style' as const, label: t('reputation.widget.tab.style'), icon: <Icon icon={Palette} size="md" /> },
    { value: 'settings' as const, label: t('reputation.widget.tab.settings'), icon: <Icon icon={Settings2} size="md" /> },
  ];

  return (
    <div className="flex flex-col gap-5" data-testid="widget-editor">
      <Segmented value={tab} options={tabs} onChange={setTab} label={t('reputation.widget.parts')} testId="widget-tab" />

      {tab === 'layout' ? (
        <>
          <Field label={t('reputation.widget.reviewType')} htmlFor="widget-review-type">
            <Select value={d.reviewType} onValueChange={(v) => design({ reviewType: v as Design['reviewType'] })}>
              <SelectTrigger id="widget-review-type" data-testid="widget-review-type">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {(['reviews', 'videos'] as const).map((v) => (
                  <SelectItem key={v} value={v}>
                    {t(`reputation.widget.reviewType.${v}` as MessageKey)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Field>

          <Field label={t('reputation.widget.sources')} hint={sources.length === 0 ? t('reputation.widget.sourcesNone') : undefined}>
            <div className="flex flex-col gap-1 rounded-md border border-border px-3 py-2" data-testid="widget-sources">
              {sources.map((s) => (
                <label key={s.id} className="flex min-h-control items-center gap-2 text-body text-text">
                  <Checkbox checked={draft.sourceIds.includes(s.id)} onCheckedChange={(c) => set({ sourceIds: c === true ? [...draft.sourceIds, s.id] : draft.sourceIds.filter((x) => x !== s.id) })} />
                  {s.siteLabel}
                  <span className="truncate text-text-muted">· {s.name}</span>
                </label>
              ))}
              <label className="flex min-h-control items-center gap-2 text-body text-text">
                <Checkbox checked={draft.handReviews} onCheckedChange={(c) => set({ handReviews: c === true })} data-testid="widget-hand-reviews" />
                {t('reputation.widget.handReviews')}
              </label>
            </div>
          </Field>

          {draft.sourceIds.length === 0 && draft.handReviews && !handOnlyNoted ? (
            <Notice
              tone="info"
              title={t('reputation.widget.handOnly.title')}
              {...(sample ? { description: t('reputation.widget.handOnly.descriptionEmpty') } : {})}
              action={
                <Button variant="ghost" size="sm" onClick={() => setHandOnlyNoted(true)} data-testid="widget-hand-only-dismiss">
                  {t('reputation.widget.handOnly.dismiss')}
                </Button>
              }
              data-testid="widget-hand-only"
            />
          ) : null}

          <Field label={t('reputation.widget.type')}>
            <div className="flex flex-wrap gap-2" role="radiogroup" aria-label={t('reputation.widget.type')}>
              {LAYOUTS.map((l) => (
                <button
                  key={l}
                  type="button"
                  role="radio"
                  aria-checked={draft.layout === l}
                  onClick={() => set({ layout: l })}
                  className={cn(
                    'flex h-17 w-20 flex-col items-center justify-center gap-1.5 rounded-md border text-small transition-colors',
                    draft.layout === l ? 'border-accent-border bg-accent-soft text-text-accent' : 'border-border-control text-text-secondary hover:bg-hover',
                  )}
                  data-testid={`widget-type-${l}`}
                >
                  <Icon icon={LAYOUT_ICONS[l]} size="md" />
                  {t(`reputation.widget.type.${l}` as MessageKey)}
                </button>
              ))}
            </div>
          </Field>

          <Field label={t('reputation.widget.maxReviews')} htmlFor="widget-max">
            <div className="flex items-center gap-1">
              <Input id="widget-max" type="number" min={1} max={100} value={draft.maxReviews} onChange={(e) => set({ maxReviews: Math.min(100, Math.max(1, Math.round(Number(e.target.value)) || 1)) })} data-testid="widget-max" />
              <Button size="icon" variant="ghost" aria-label={t('reputation.widget.fewer')} disabled={draft.maxReviews <= 1} onClick={() => set({ maxReviews: Math.max(1, draft.maxReviews - 1) })}>
                <Icon icon={Minus} size="sm" />
              </Button>
              <Button size="icon" variant="ghost" aria-label={t('reputation.widget.more')} disabled={draft.maxReviews >= 100} onClick={() => set({ maxReviews: Math.min(100, draft.maxReviews + 1) })}>
                <Icon icon={Plus} size="sm" />
              </Button>
            </div>
          </Field>

          <Field label={t('reputation.widget.minRating')} htmlFor="widget-min">
            <Select value={String(draft.minRating)} onValueChange={(v) => set({ minRating: Number(v) })}>
              <SelectTrigger id="widget-min" data-testid="widget-min">
                <span className="flex items-center gap-2">
                  <Icon icon={Star} size="sm" className="text-warning" fill="currentColor" />
                  <SelectValue />
                </span>
              </SelectTrigger>
              <SelectContent>
                {[1, 2, 3, 4, 5].map((n) => (
                  <SelectItem key={n} value={String(n)}>
                    {n === 1 ? t('reputation.widget.minRating.any') : t('reputation.widget.minRating.n', { n })}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Field>

          <Field label={t('reputation.widget.writeReviewLink')} htmlFor="widget-link" hint={linkBad ? t('reputation.widget.writeReviewLinkBad') : t('reputation.widget.writeReviewLinkHint')}>
            <Input id="widget-link" type="url" inputMode="url" placeholder={t('reputation.widget.writeReviewLinkPlaceholder')} value={d.writeReviewUrl ?? ''} aria-invalid={linkBad} onChange={(e) => design({ writeReviewUrl: e.target.value === '' ? null : e.target.value })} data-testid="widget-link" />
          </Field>

          <Toggle label={t('reputation.widget.poweredBy')} checked={d.poweredBy} onChange={(c) => design({ poweredBy: c })} testId="widget-powered-by" />
          {d.reviewType === 'reviews' ? <Toggle label={t('reputation.widget.videos')} checked={draft.videos} onChange={(c) => set({ videos: c })} testId="widget-videos" /> : null}
        </>
      ) : null}

      {tab === 'text' ? (
        <>
          <Field label={t('reputation.widget.heading')} htmlFor="widget-heading">
            <Input id="widget-heading" maxLength={200} value={d.title} onChange={(e) => design({ title: e.target.value })} data-testid="widget-heading" />
          </Field>
          <Field label={t('reputation.widget.description')} htmlFor="widget-description">
            <Textarea id="widget-description" rows={2} maxLength={500} value={d.description} onChange={(e) => design({ description: e.target.value })} data-testid="widget-description" />
          </Field>
          <Field label={t('reputation.widget.header')}>
            <div className="flex flex-col">
              <Toggle label={t('reputation.widget.showRating')} checked={d.showRating} onChange={(c) => design({ showRating: c })} testId="widget-show-rating" />
              <Toggle label={t('reputation.widget.showCount')} checked={d.showCount} onChange={(c) => design({ showCount: c })} testId="widget-show-count" />
              <Toggle label={t('reputation.widget.showWriteReview')} checked={d.showWriteReview} onChange={(c) => design({ showWriteReview: c })} testId="widget-show-write" />
            </div>
          </Field>
          <Field label={t('reputation.widget.sliderSeconds')} htmlFor="widget-interval">
            <Input id="widget-interval" type="number" min={2} max={30} value={d.sliderSeconds} onChange={(e) => design({ sliderSeconds: Math.min(30, Math.max(2, Math.round(Number(e.target.value)) || 2)) })} data-testid="widget-interval" />
          </Field>
        </>
      ) : null}

      {tab === 'style' ? (
        <>
          <Field label={t('reputation.widget.theme')}>
            <Radios name="widget-theme" value={d.theme} onChange={(v) => design(v === 'custom' ? { theme: v, colors } : { theme: v })} options={(['light', 'dark', 'custom'] as const).map((v) => ({ value: v, label: t(`reputation.widget.theme.${v}` as MessageKey) }))} />
          </Field>
          <Field label={t('reputation.widget.pagination')}>
            <Radios name="widget-pagination" value={d.pagination} onChange={(v) => design({ pagination: v })} options={(['numbers', 'dots'] as const).map((v) => ({ value: v, label: t(`reputation.widget.pagination.${v}` as MessageKey) }))} />
          </Field>
          <Field label={t('reputation.widget.font')} htmlFor="widget-font">
            <Select value={d.font} onValueChange={(v) => design({ font: v as Design['font'] })}>
              <SelectTrigger id="widget-font" data-testid="widget-font">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {FONTS.map((f) => (
                  <SelectItem key={f} value={f}>
                    {t(`reputation.widget.font.${f}` as MessageKey)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Field>
          <Field label={t('reputation.widget.colors')}>
            <div className="flex flex-col divide-y divide-border rounded-md border border-border px-3" data-testid="widget-colors">
              {COLOR_KEYS.map((key) => (
                <label key={key} className="flex h-control-lg items-center justify-between gap-3 text-body text-text-secondary">
                  {t(`reputation.widget.color.${key}` as MessageKey)}
                  <input type="color" value={HEX.test(colors[key]) ? colors[key] : ''} onChange={(e) => colour(key, e.target.value)} className="size-6 shrink-0 pointer-coarse:size-control-sm cursor-pointer rounded-full border border-border bg-transparent" data-testid={`widget-color-${key}`} />
                </label>
              ))}
            </div>
          </Field>
        </>
      ) : null}

      {tab === 'settings' ? (
        <>
          <Field label={t('reputation.widget.aiSummary')}>
            <Toggle label={t('reputation.widget.aiSummaryOn')} checked={draft.aiSummary} onChange={(c) => set({ aiSummary: c })} testId="widget-ai-summary" />
            {draft.aiSummary ? (
              <div className="flex flex-col gap-3">
                <div className="grid gap-3 sm:grid-cols-2">
                  <div className="flex flex-col gap-1">
                    <Label htmlFor="widget-summary-type">{t('reputation.widget.summaryType')}</Label>
                    <Select value={d.summaryType} onValueChange={(v) => design({ summaryType: v as Design['summaryType'] })}>
                      <SelectTrigger id="widget-summary-type" data-testid="widget-summary-type">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {(['short', 'detailed', 'action-points'] as const).map((v) => (
                          <SelectItem key={v} value={v}>
                            {t(`reputation.widget.summaryType.${v}` as MessageKey)}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </div>
                  <div className="flex flex-col gap-1">
                    <Label htmlFor="widget-summary-position">{t('reputation.widget.summaryPosition')}</Label>
                    <Select value={d.summaryPosition} onValueChange={(v) => design({ summaryPosition: v as Design['summaryPosition'] })}>
                      <SelectTrigger id="widget-summary-position" data-testid="widget-summary-position">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {(['inline', 'top'] as const).map((v) => (
                          <SelectItem key={v} value={v}>
                            {t(`reputation.widget.summaryPosition.${v}` as MessageKey)}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </div>
                </div>
                <p className="rounded-md border border-border bg-surface-subtle px-3 py-2 text-body text-text-secondary" data-testid="widget-summary">
                  {saved?.summary ?? t('reputation.widget.summaryNone')}
                </p>
                {saved ? (
                  <div className="flex flex-wrap items-center gap-3">
                    <Button size="sm" onClick={onSummarise} disabled={summarising} data-testid="widget-summarise">
                      <Icon icon={RefreshCw} size="sm" />
                      {t('reputation.widget.summaryRefresh')}
                    </Button>
                    <span className="text-small text-text-muted">{t('reputation.widget.summaryCharged')}</span>
                  </div>
                ) : (
                  <p className="text-small text-text-muted">{t('reputation.widget.summarySaveFirst')}</p>
                )}
              </div>
            ) : null}
          </Field>
          <Field label={t('reputation.widget.elements')}>
            <div className="flex flex-col">
              <Toggle label={t('reputation.widget.showDate')} checked={d.showDate} onChange={(c) => design({ showDate: c })} testId="widget-show-date" />
              <Toggle label={t('reputation.widget.showAvatar')} checked={d.showAvatar} onChange={(c) => design({ showAvatar: c })} testId="widget-show-avatar" />
              <Toggle label={t('reputation.widget.excludeEmpty')} checked={d.excludeEmpty} onChange={(c) => design({ excludeEmpty: c })} testId="widget-exclude-empty" />
            </div>
          </Field>
          <Field label={t('reputation.widget.publishing')} hint={draft.sourceIds.length === 0 && !draft.handReviews ? t('reputation.widget.publishedHint') : undefined}>
            <Toggle label={t('reputation.widget.publishedSwitch')} checked={draft.status === 'published'} onChange={(c) => set({ status: c ? 'published' : 'draft' })} testId="widget-published" />
          </Field>
          <Field label={t('reputation.widget.embedOnSite')} htmlFor="widget-embed-code">
            {saved ? (
              <>
                <Textarea id="widget-embed-code" readOnly rows={3} className="font-mono text-mono-small" value={saved.scriptCode} data-testid="widget-embed-code" />
                <Button
                  size="sm"
                  className="self-end"
                  onClick={() =>
                    void navigator.clipboard.writeText(saved.scriptCode).then(
                      () => setCopied(true),
                      () => setCopied(false),
                    )
                  }
                >
                  <Icon icon={copied ? Check : Copy} size="sm" />
                  {copied ? t('reputation.widget.copied') : t('reputation.widget.copy')}
                </Button>
              </>
            ) : (
              <p className="text-small text-text-muted">{t('reputation.widget.embedSaveFirst')}</p>
            )}
          </Field>
        </>
      ) : null}
    </div>
  );
}
