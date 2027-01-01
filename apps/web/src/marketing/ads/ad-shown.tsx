// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Notice } from '@mados/ui';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { useCountryName } from '../../shared/country-picker.tsx';
import { useZonedFormat } from '../common.tsx';
import { useAdMoney } from './common.tsx';
import { keywordText } from './editor/editor-keywords.tsx';
import { useWord } from './editor/editor-parts.tsx';
import type { Ad } from './editor/editor-model.ts';

type Whole = NonNullable<ToolOutput<'campaigns.review-links.open'>['campaign']['ad']>;
type Shown = Pick<Whole, 'budget' | 'currency'> & Partial<Whole>;

export function useBiddingText() {
  const money = useAdMoney();
  const word = useWord();
  return (bidding: Shown['bidding'], currency: string) => {
    if (!bidding) return '';
    const cap = 'maxCpcMicros' in bidding ? bidding.maxCpcMicros : 'targetCpaMicros' in bidding ? bidding.targetCpaMicros : undefined;
    return [bidding.strategy === 'external' ? bidding.name : word('ads.editor.bidding', bidding.strategy), cap ? money(cap, currency) : ''].filter(Boolean).join(' · ');
  };
}

export function AdShown({ ad }: { ad: Shown }) {
  const { t, format, prefs } = useApp();
  const inAccount = useZonedFormat(ad.daysIn ?? prefs.timeZone);
  const money = useAdMoney();
  const word = useWord();
  const countryName = useCountryName();
  const biddingText = useBiddingText();
  const creatives = [...new Map(Object.values(ad.creatives ?? {}).map((c) => [JSON.stringify(c), c])).values()];
  const day = (at: string) => (ad.daysIn ? inAccount.date(new Date(at)) : format.dateTime(new Date(at)));
  const names = (list: readonly { name: string }[] | undefined) => (list ?? []).map((x) => x.name).join(', ');
  const who = ad.targeting;
  const places = [...(who?.countries ?? []).map(countryName), ...(who?.places ?? []).map((p) => (p.exclude ? t('ads.editor.excluding', { name: p.name }) : p.name))];
  const facts: [string, string][] = [
    [t(ad.budgetAt === 'ad-set' ? 'ads.editor.budgetAt.adSet' : 'ads.editor.budget'), ad.budget ? t(ad.budget.kind === 'daily' ? 'ads.editor.perDay' : 'ads.editor.inAll', { amount: money(ad.budget.amountMicros, ad.currency) }) : ''],
    [t('ads.editor.budget'), ad.shareBudget ? t('ads.editor.onSetsShared') : ''],
    [t('ads.editor.categories'), (ad.specialAdCategories ?? []).map((c) => word('ads.editor.category', c)).join(', ')],
    [t('ads.editor.schedule'), ad.startsAt || ad.endsAt !== undefined ? [ad.startsAt ? day(ad.startsAt) : '', ad.endsAt ? day(ad.endsAt) : t('ads.editor.noEnd')].filter(Boolean).join(' – ') : ''],
    [t('ads.editor.where'), who ? places.join(', ') || t('ads.editor.anywhere') : ''],
    [t('ads.editor.age'), who ? t('ads.editor.ageRange', { from: format.number(who.ageMin ?? 18), to: format.number(who.ageMax ?? 65) }) : ''],
    [t('ads.editor.genders'), who?.genders?.length === 1 ? word('ads.editor.gender', who.genders[0] ?? 'all') : ''],
    [t('ads.editor.languages'), names(who?.languages)],
    [t('ads.editor.interests'), names(who?.interests)],
    [t('ads.editor.keywords'), (who?.keywords ?? []).map(keywordText).join(', ')],
    [t('ads.editor.negativeKeywords'), (ad.negativeKeywords ?? []).map(keywordText).join(', ')],
    [t('ads.editor.customAudience'), ad.audience ?? ''],
    [t('ads.editor.bidding'), biddingText(ad.bidding, ad.currency)],
    [t('ads.editor.bidding.setBid'), ad.cpcBidMicros ? money(ad.cpcBidMicros, ad.currency) : ad.cpcBidMicros === null && ad.startsAt === undefined ? '—' : ''],
  ];
  if (ad.leadForm?.length) facts.push([t('ads.editor.leadForm'), ad.leadForm.map((x) => (/^[a-z_]+$/.test(x) ? word('ads.editor.question', x) : x)).join(' · ')]);
  const known = facts.filter(([, value]) => value !== '');
  return (
    <div className="flex flex-col gap-4" data-testid="ad-shown">
      {creatives.map((c, i) => {
        const pictures = c.cards?.length ? c.cards : [{ mediaUrl: c.mediaUrl, headline: '', description: '', link: null }];
        return (
          <div key={i} className="flex flex-col gap-3 rounded-md border border-border bg-surface p-4">
            {[c.text, ...(c.moreTexts ?? [])].filter(Boolean).map((x, n) => <p key={n} className="whitespace-pre-line text-body text-text wrap-anywhere">{x}</p>)}
            <div className="flex flex-wrap gap-3">
              {pictures.map((p, n) =>
                p.mediaUrl || p.headline ? (
                  <figure key={n} className="flex w-40 flex-col gap-1">
                    {p.mediaUrl ? <img src={p.mediaUrl} alt={p.headline} className="aspect-square w-full rounded-md border border-border object-cover" /> : null}
                    {p.headline ? <figcaption className="text-small text-text wrap-anywhere">{p.headline}</figcaption> : null}
                    {p.description ? <span className="text-small text-text-secondary wrap-anywhere">{p.description}</span> : null}
                    {p.link ? <span className="text-small text-text-accent wrap-anywhere">{p.link}</span> : null}
                  </figure>
                ) : null,
              )}
            </div>
            {[c.headline, ...(c.moreHeadlines ?? [])].filter(Boolean).map((x, n) => <p key={n} className="text-body-medium text-text wrap-anywhere">{x}</p>)}
            {(c.descriptions ?? []).map((x, n) => <p key={n} className="text-small text-text-secondary wrap-anywhere">{x}</p>)}
            {c.callToAction ? <p className="text-small-medium text-text">{word('ads.editor.cta', c.callToAction)}</p> : null}
            {c.link ? <p className="text-small text-text-accent wrap-anywhere">{c.link}</p> : null}
          </div>
        );
      })}
      {known.length ? (
        <dl className="grid gap-3 sm:grid-cols-2">
          {known.map(([label, value]) => (
            <div key={label} className="flex min-w-0 flex-col">
              <dt className="text-small text-text-muted">{label}</dt>
              <dd className="text-body text-text wrap-anywhere">{value}</dd>
            </div>
          ))}
        </dl>
      ) : null}
    </div>
  );
}

export function AskedChange({ ads, daysIn }: { ads: readonly Ad[]; daysIn: string | null }) {
  const { t } = useApp();
  const [ad] = ads.filter((a) => a.askedChange !== null);
  if (!ad?.askedChange) return null;
  const approved = ads.every((a) => a.askedChange === null || a.approval === 'approved');
  return (
    <div className="mb-4 flex flex-col gap-3" data-testid="ad-asked-change">
      <Notice tone={approved ? 'success' : 'warning'} title={t(approved ? 'ads.editor.changeApproved' : 'ads.editor.changeWaits')} />
      <AdShown ad={{ daysIn, creatives: ad.askedChange.creatives ?? {}, budget: ad.askedChange.budget, bidding: ad.askedChange.bidding, ...(ad.askedChange.cpcBidMicros === undefined ? {} : { cpcBidMicros: ad.askedChange.cpcBidMicros }), currency: ad.currency, ...(ad.askedChange.endsAt === undefined ? {} : { endsAt: ad.askedChange.endsAt }) }} />
    </div>
  );
}
