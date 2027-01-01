// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Combobox, Icon, Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Tag } from '@mados/ui';
import { MapPin, Users, X } from 'lucide-react';
import { useMemo, useState } from 'react';
import { DateTimeInput } from '../../../shared/date-input.tsx';
import { useToolQuery } from '../../../api/api-context.tsx';
import type { ToolCallError } from '../../../api/tools.ts';
import { useApp } from '../../../app-context.tsx';
import { useCountries, useCountryName } from '../../../shared/country-picker.tsx';
import { MoneyInput } from '../../../shared/money-input.tsx';
import { adDaysIn, type AdAccountRow, type AdRules } from '../common.tsx';
import { useZone } from '../../common.tsx';
import { Keywords } from './editor-keywords.tsx';
import { atNetwork, merged, normTargeting, type AdSet, type Campaign, type SetPatch, type Targeting } from './editor-model.ts';
import { Field, FigureStrip, FixedLine, LevelNotices, RefusalNotice, Section, Segmented, useWord } from './editor-parts.tsx';

export interface SetFormProps {
  saved: AdSet;
  patch: SetPatch;
  onPatch: (next: SetPatch) => void;
  campaign: Campaign;
  account: AdAccountRow;
  rules: AdRules;
  error: ToolCallError | null;
}

const NONE = 'none';
const AGES = Array.from({ length: 48 }, (_, i) => i + 18);

function useNamedCountries(): { code: string; name: string }[] {
  const codes = useCountries();
  const name = useCountryName();
  return useMemo(() => codes.map((code) => ({ code, name: name(code) })).sort((x, y) => x.name.localeCompare(y.name)), [codes, name]);
}

function TargetSearch({ adAccountId, kind, onPick, disabled, label, placeholder, testId }: { adAccountId: string; kind: 'places' | 'languages' | 'interests'; onPick: (found: { ref: string; name: string; kind: string | null; detail: string | null }) => void; disabled: boolean; label: string; placeholder: string; testId: string }) {
  const { t } = useApp();
  const [query, setQuery] = useState('');
  const found = useToolQuery('ad-targeting.search', query.trim() !== '' ? { adAccountId, kind, query: query.trim() } : null);
  const results = found.data?.results ?? [];
  return (
    <div data-testid={testId}>
      <Combobox
        className="w-full"
        options={results.map((r) => ({ id: r.ref, label: r.name, ...(r.detail || r.kind ? { hint: [r.detail, r.kind].filter(Boolean).join(' · ') } : {}) }))}
        value={null}
        onValueChange={(ref) => {
          const pick = results.find((r) => r.ref === ref);
          if (pick) onPick(pick);
        }}
        onQueryChange={setQuery}
        loading={found.loading}
        disabled={disabled}
        text={{ label, placeholder, search: t('ads.editor.searchTyping'), empty: query.trim() === '' ? t('ads.editor.searchStart') : t('ads.editor.searchNone'), loading: t('ads.editor.searching') }}
      />
    </div>
  );
}

export function SetForm({ saved, patch, onPatch, campaign, account, rules, error }: SetFormProps) {
  const { t, format } = useApp();
  const word = useWord();
  const zone = useZone();
  const countries = useNamedCountries();
  const view = merged(saved, patch);
  const fixed = atNetwork(saved);
  const audienceAsked = saved.audienceLeftOut !== null && patch?.audienceId === undefined;
  const set = (change: SetPatch) => onPatch({ ...patch, ...change });
  const daysIn = adDaysIn(account);
  const targeting: Targeting = normTargeting(view.targeting);
  const setTargeting = (change: Partial<Targeting>) => set({ targeting: { ...targeting, ...change } });
  const takes = (part: AdRules['targeting'][number]) => rules.targeting.includes(part);
  const setPart = (part: 'languages' | 'interests', list: { ref: string; name: string }[]) => setTargeting(part === 'languages' ? { languages: list } : { interests: list });
  const audiences = useToolQuery('ad-audiences.list', { adAccountId: account.id });
  const holdsBudget = campaign.budgetAt === 'ad-set';
  const budget = view.budget ?? null;
  const problem = (path: string) => error?.fieldMessage(path) ?? null;
  const countryName = (code: string) => countries.find((c) => c.code === code)?.name ?? code;
  const placesChoice = rules.placementChoices;
  const manual = view.placements !== null && view.placements !== undefined;

  return (
    <div className="flex flex-col gap-6" data-testid="ads-editor-set">
      <LevelNotices delivery={saved.delivery} reason={saved.deliveryReason} conflict={saved.conflict} />
      <RefusalNotice error={error} shown={['name', 'pageRef', 'conversionLocation', 'placements', 'budget', 'cpcBidMicros', 'startsAt', 'endsAt', 'targeting', 'audienceId']} />
      {fixed ? <FigureStrip kind="set" id={saved.id} currency={saved.currency} timeZone={account.timeZone} /> : null}
      {fixed ? <FixedLine /> : null}
      <Section>
        <Field id="ads-editor-set-name" label={t('ads.editor.setName')} error={problem('name')}>
          <Input id="ads-editor-set-name" className="max-w-100" value={view.name} onChange={(e) => set({ name: e.target.value })} data-testid="ads-editor-set-name" />
        </Field>
        {campaign.network === 'google-ads' && campaign.bidding?.strategy === 'manual_cpc' ? (
          <Field id="ads-editor-set-bid" label={t('ads.editor.bidding.setBid')} error={problem('cpcBidMicros')}>
            <MoneyInput id="ads-editor-set-bid" className="max-w-100" currency={saved.currency} value={view.cpcBidMicros ?? null} onChange={(cpcBidMicros) => set({ cpcBidMicros })} />
          </Field>
        ) : null}
        <Field id="ads-editor-page" label={t('ads.editor.page')} error={problem('pageRef')}>
          <Select value={view.pageRef ?? NONE} onValueChange={(v) => set({ pageRef: v === NONE ? null : v })} disabled={fixed}>
            <SelectTrigger id="ads-editor-page" className="max-w-100" data-testid="ads-editor-page">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={NONE}>{t('ads.editor.defaultPage')}</SelectItem>
              {account.pages.map((p) => (
                <SelectItem key={p.ref} value={p.ref}>
                  {p.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
        {rules.conversionLocations.length > 0 ? (
          <Field label={t('ads.editor.conversion')} error={problem('conversionLocation')}>
            <div role="radiogroup" aria-label={t('ads.editor.conversion')} className="flex flex-wrap gap-x-5 gap-y-2" data-testid="ads-editor-conversion">
              {rules.conversionLocations.map((c) => (
                <label key={c} className="flex items-center gap-2 text-body text-text">
                  <input type="radio" name="ads-editor-conversion" className="size-checkbox accent-accent" checked={view.conversionLocation === c} disabled={fixed} onChange={() => set({ conversionLocation: c })} data-testid={`ads-editor-conversion-${c}`} />
                  {word('ads.editor.location', c)}
                </label>
              ))}
            </div>
          </Field>
        ) : null}
        {placesChoice.length > 0 ? (
          <Field label={t('ads.editor.placements')} error={problem('placements')}>
            <Segmented
              value={manual ? 'manual' : 'auto'}
              options={[
                { value: 'auto', label: t('ads.editor.placementsAuto') },
                { value: 'manual', label: t('ads.editor.placementsManual') },
              ]}
              onChange={(v) => set({ placements: v === 'auto' ? null : [...placesChoice] })}
              label={t('ads.editor.placements')}
              disabled={fixed}
              testId="ads-editor-placements"
            />
            {manual ? (
              <div className="flex flex-wrap gap-x-5 gap-y-2">
                {placesChoice.map((p) => (
                  <label key={p} className="flex items-center gap-2 text-body text-text">
                    <Checkbox
                      checked={(view.placements ?? []).includes(p)}
                      disabled={fixed}
                      onCheckedChange={(c) => set({ placements: c === true ? [...(view.placements ?? []), p] : (view.placements ?? []).filter((x) => x !== p) })}
                      data-testid={`ads-editor-placement-${p}`}
                    />
                    {word('ads.editor.placement', p)}
                  </label>
                ))}
              </div>
            ) : null}
          </Field>
        ) : null}
      </Section>
      {holdsBudget ? (
        <Section title={t('ads.editor.budget')} testId="ads-editor-set-budget">
          <div className="flex max-w-120 flex-col gap-2 rounded-md border border-border bg-surface-subtle p-3">
            <Segmented
              value={budget?.kind ?? 'daily'}
              options={[
                { value: 'daily', label: t('ads.editor.daily') },
                { value: 'lifetime', label: t('ads.editor.lifetime') },
              ]}
              onChange={(kind) => set({ budget: { kind, amountMicros: budget?.amountMicros ?? rules.minDailyBudgetMicros } })}
              label={t('ads.editor.budgetKind')}
              testId="ads-editor-set-kind"
            />
            <MoneyInput label={t('ads.editor.amount')} value={budget?.amountMicros ?? null} onChange={(v) => (v === null ? undefined : set({ budget: { kind: budget?.kind ?? 'daily', amountMicros: v } }))} currency={saved.currency} />
            <span className="text-small text-text-muted">{t('ads.editor.least', { amount: format.micros(rules.minDailyBudgetMicros, saved.currency) })}</span>
            {problem('budget') ? (
              <p role="alert" className="text-small text-danger">
                {problem('budget')}
              </p>
            ) : null}
          </div>
        </Section>
      ) : null}
      <Section title={t('ads.editor.schedule')}>
        <div className="grid max-w-160 gap-4 sm:grid-cols-2">
          <Field id="ads-editor-starts" label={t('ads.editor.starts')} error={problem('startsAt')}>
            <DateTimeInput id="ads-editor-starts" zone={daysIn ?? zone} day={daysIn ? 'start' : undefined} value={view.startsAt} disabled={fixed} onChange={(startsAt) => (startsAt ? set({ startsAt }) : undefined)} data-testid="ads-editor-starts" />
          </Field>
          <Field id="ads-editor-ends" label={t('ads.editor.ends')} help={t('ads.editor.endsHint')} error={problem('endsAt')}>
            <DateTimeInput id="ads-editor-ends" zone={daysIn ?? zone} day={daysIn ? 'end' : undefined} value={view.endsAt} onChange={(endsAt) => set({ endsAt })} data-testid="ads-editor-ends" />
          </Field>
        </div>
      </Section>
      <Section title={t('ads.editor.audience')} icon={<Icon icon={Users} size="sm" className="text-text-muted" />} testId="ads-editor-audience">
        {problem('targeting') ? (
          <p role="alert" className="text-small text-danger">
            {problem('targeting')}
          </p>
        ) : null}
        {takes('places') ? (
          <Field label={<span className="flex items-center gap-1.5"><Icon icon={MapPin} size="sm" className="text-text-muted" />{t('ads.editor.places')}</span>}>
            <div className="flex max-w-160 flex-col gap-2 rounded-md border border-border bg-surface-subtle p-3">
              <TargetSearch
                adAccountId={account.id}
                kind="places"
                disabled={fixed}
                label={t('ads.editor.places')}
                placeholder={t('ads.editor.searchPlaces')}
                testId="ads-editor-places-search"
                onPick={(p) => (targeting.places ?? []).some((x) => x.ref === p.ref) || setTargeting({ places: [...(targeting.places ?? []), { ref: p.ref, name: p.name, ...(p.kind ? { kind: p.kind } : {}) }] })}
              />
              <ul className="flex flex-col divide-y divide-border" data-testid="ads-editor-places">
                {(targeting.places ?? []).map((p) => (
                  <li key={p.ref} className="flex items-center gap-2 py-2" data-testid={`ads-editor-place-${p.ref}`}>
                    <span className="flex min-w-0 flex-1 flex-col">
                      <span className="truncate text-body-medium text-text">{p.name}</span>
                      {p.kind ? <span className="truncate text-small text-text-muted">{word('ads.editor.placeKind', p.kind)}</span> : null}
                    </span>
                    <Select value={p.exclude === true ? 'exclude' : 'include'} disabled={fixed} onValueChange={(v) => setTargeting({ places: (targeting.places ?? []).map((x) => (x.ref === p.ref ? { ...x, exclude: v === 'exclude' } : x)) })}>
                      <SelectTrigger className="w-32" aria-label={t('ads.editor.includeOrExclude', { name: p.name })} data-testid={`ads-editor-place-mode-${p.ref}`}>
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="include">{t('ads.editor.include')}</SelectItem>
                        <SelectItem value="exclude">{t('ads.editor.exclude')}</SelectItem>
                      </SelectContent>
                    </Select>
                    {fixed ? null : (
                      <Button size="icon-sm" variant="ghost" aria-label={t('ads.editor.removeNamed', { name: p.name })} onClick={() => setTargeting({ places: (targeting.places ?? []).filter((x) => x.ref !== p.ref) })} data-testid={`ads-editor-place-remove-${p.ref}`}>
                        <Icon icon={X} size="sm" />
                      </Button>
                    )}
                  </li>
                ))}
                {(targeting.places ?? []).length === 0 ? <li className="py-2 text-small text-text-muted">{t('ads.editor.noPlaces')}</li> : null}
              </ul>
            </div>
          </Field>
        ) : null}
        {takes('countries') ? (
          <Field label={t('ads.editor.countries')} {...(rules.needsCountries ? { help: t('ads.editor.countriesNeeded') } : {})} required={rules.needsCountries} testId="ads-editor-countries">
            <div className="max-w-100" data-testid="ads-editor-countries-search">
              <Combobox
                className="w-full"
                options={countries.filter((c) => !(targeting.countries ?? []).includes(c.code)).map((c) => ({ id: c.code, label: c.name, hint: c.code, keywords: [c.code] }))}
                value={null}
                onValueChange={(code) => (code ? setTargeting({ countries: [...(targeting.countries ?? []), code] }) : undefined)}
                disabled={fixed}
                text={{ label: t('ads.editor.countries'), placeholder: t('ads.editor.addCountry'), search: t('ads.editor.searchTyping'), empty: t('ads.editor.searchNone') }}
              />
            </div>
            <div className="flex flex-wrap gap-1.5">
              {(targeting.countries ?? []).map((code) => (
                <Tag key={code} {...(fixed ? {} : { removeLabel: t('ads.editor.removeNamed', { name: countryName(code) }), onRemove: () => setTargeting({ countries: (targeting.countries ?? []).filter((c) => c !== code) }) })}>
                  {countryName(code)}
                </Tag>
              ))}
            </div>
          </Field>
        ) : null}
        <div className="grid max-w-160 gap-4 sm:grid-cols-2">
          {takes('age') ? (
            <Field label={t('ads.editor.age')} testId="ads-editor-age">
              <div className="flex items-center gap-2">
                <Select value={String(targeting.ageMin ?? 18)} disabled={fixed} onValueChange={(v) => setTargeting({ ageMin: Number(v) })}>
                  <SelectTrigger aria-label={t('ads.editor.ageFrom')} data-testid="ads-editor-age-min">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {AGES.filter((a) => a <= (targeting.ageMax ?? 65)).map((a) => (
                      <SelectItem key={a} value={String(a)}>
                        {format.number(a)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                <span className="text-text-muted">–</span>
                <Select value={String(targeting.ageMax ?? 65)} disabled={fixed} onValueChange={(v) => setTargeting({ ageMax: Number(v) })}>
                  <SelectTrigger aria-label={t('ads.editor.ageTo')} data-testid="ads-editor-age-max">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {AGES.filter((a) => a >= (targeting.ageMin ?? 18)).map((a) => (
                      <SelectItem key={a} value={String(a)}>
                        {a === 65 ? t('ads.editor.agePlus', { age: format.number(a) }) : format.number(a)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
            </Field>
          ) : null}
          {takes('genders') ? (
            <Field id="ads-editor-genders" label={t('ads.editor.genders')} testId="ads-editor-genders-field">
              <Select
                value={(targeting.genders ?? []).length === 1 ? (targeting.genders?.[0] ?? 'all') : 'all'}
                disabled={fixed}
                onValueChange={(v) => setTargeting({ genders: v === 'all' ? [] : [v as 'male' | 'female'] })}
              >
                <SelectTrigger id="ads-editor-genders" data-testid="ads-editor-genders">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="all">{t('ads.editor.gender.all')}</SelectItem>
                  <SelectItem value="female">{t('ads.editor.gender.female')}</SelectItem>
                  <SelectItem value="male">{t('ads.editor.gender.male')}</SelectItem>
                </SelectContent>
              </Select>
            </Field>
          ) : null}
        </div>
        {(['languages', 'interests'] as const)
          .filter((part) => takes(part))
          .map((part) => (
            <Field key={part} label={t(part === 'languages' ? 'ads.editor.languages' : 'ads.editor.interests')} {...(part === 'languages' ? { help: t('ads.editor.languagesHint') } : {})} testId={`ads-editor-${part}`}>
              <div className="max-w-100">
                <TargetSearch
                  adAccountId={account.id}
                  kind={part}
                  disabled={fixed}
                  label={t(part === 'languages' ? 'ads.editor.languages' : 'ads.editor.interests')}
                  placeholder={t(part === 'languages' ? 'ads.editor.searchLanguages' : 'ads.editor.searchInterests')}
                  testId={`ads-editor-${part}-search`}
                  onPick={(p) => (targeting[part] ?? []).some((x) => x.ref === p.ref) || setPart(part, [...(targeting[part] ?? []), { ref: p.ref, name: p.name }])}
                />
              </div>
              <div className="flex flex-wrap gap-1.5">
                {(targeting[part] ?? []).map((x) => (
                  <Tag key={x.ref} {...(fixed ? {} : { removeLabel: t('ads.editor.removeNamed', { name: x.name }), onRemove: () => setPart(part, (targeting[part] ?? []).filter((y) => y.ref !== x.ref)) })}>
                    {x.name}
                  </Tag>
                ))}
              </div>
            </Field>
          ))}
        {takes('keywords') ? <Keywords keywords={targeting.keywords ?? []} disabled={fixed} onChange={(keywords) => setTargeting({ keywords })} /> : null}
        <Field id="ads-editor-custom-audience" label={t('ads.editor.customAudience')} error={problem('audienceId') ?? (audienceAsked ? t('ads.editor.audienceLeftOut', { name: view.audienceLeftOut ?? '' }) : null)}>
          <Select value={audienceAsked ? '' : (view.audienceId ?? NONE)} disabled={fixed} onValueChange={(v) => set({ audienceId: v === NONE ? null : v })}>
            <SelectTrigger id="ads-editor-custom-audience" className="max-w-100" data-testid="ads-editor-custom-audience">
              <SelectValue placeholder={t('ads.editor.chooseAudience')} />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={NONE}>{t('ads.editor.noCustomAudience')}</SelectItem>
              {(audiences.data?.audiences ?? []).map((a) => (
                <SelectItem key={a.id} value={a.id}>
                  {a.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
      </Section>
    </div>
  );
}
