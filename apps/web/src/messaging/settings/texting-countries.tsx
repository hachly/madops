// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Icon, Input, Mono, Notice, Skeleton } from '@mados/ui';
import { Globe2, MessageSquareOff, Send } from 'lucide-react';
import { useNavigate } from '@tanstack/react-router';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from '../../settings/access.tsx';
import { SettingsCard, SettingsCardBody, SettingsField, SettingsList, SettingsSection } from '../../settings/section.tsx';
import { useCountryName } from '../../shared/country-picker.tsx';
import { StatusBadge } from './phone-status.tsx';

const READS = ['sender-names.get', 'texting-countries.list', 'channel-accounts.list'] as const;

type Country = ToolOutput<'texting-countries.list'>['countries'][number];

function SenderNameCard({ current, readOnly }: { current: { id: string; name: string } | null; readOnly: boolean }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [name, setName] = useState(current?.name ?? '');
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const onError = (error: ToolCallError) => {
    setProblem(error.message);
    return true;
  };
  const save = async () => {
    setProblem(null);
    setBusy(true);
    await change({ tool: 'sender-names.set', input: { name: name.trim() }, done: (out) => t('messaging.abroad.senderName.saved', { name: out.senderName?.name ?? name.trim() }), refresh: READS, onError });
    setBusy(false);
  };
  const remove = async () => {
    setProblem(null);
    setBusy(true);
    await change({ tool: 'sender-names.remove', input: {}, done: () => t('messaging.abroad.senderName.removed'), refresh: READS, onError });
    setBusy(false);
    setName('');
  };
  const unchanged = name.trim() === '' || name.trim() === current?.name;
  return (
    <SettingsCard title={t('messaging.abroad.senderName.title')} data-testid="sender-name">
      <SettingsCardBody className="flex flex-col gap-3">
        <Notice tone="info" title={t('messaging.abroad.senderName.oneWay')} data-testid="sender-name-one-way" />
        <SettingsField label={t('messaging.abroad.senderName.label')} htmlFor="sender-name-input" hint={t('messaging.abroad.senderName.hint')} error={problem ?? undefined}>
          <div className="flex flex-wrap items-center gap-2">
            <Input id="sender-name-input" className="w-48 font-mono" maxLength={11} value={name} disabled={readOnly || busy} placeholder={t('messaging.abroad.senderName.placeholder')} onChange={(e) => setName(e.target.value)} data-testid="sender-name-input" />
            <Button disabled={readOnly || busy || unchanged} onClick={() => void save()} data-testid="sender-name-save">
              {current ? t('messaging.abroad.senderName.change') : t('messaging.abroad.senderName.set')}
            </Button>
            {current ? (
              <Button variant="ghost" disabled={readOnly || busy} onClick={() => void remove()} data-testid="sender-name-remove">
                {t('messaging.abroad.senderName.remove')}
              </Button>
            ) : null}
          </div>
        </SettingsField>
      </SettingsCardBody>
    </SettingsCard>
  );
}

function HowItGoes({ country }: { country: Country }) {
  const { t } = useApp();
  if (country.route === null) {
    return (
      <span className="flex items-center gap-1.5 text-small text-text-muted">
        <Icon icon={MessageSquareOff} size="sm" />
        {country.missing?.reason ?? t('messaging.abroad.nothing')}
      </span>
    );
  }
  return (
    <span className="flex flex-wrap items-center gap-1.5 text-small text-text">
      <Icon icon={Send} size="sm" />
      {t(`messaging.abroad.how.${country.route.how}` as MessageKey, { name: country.route.name })}
      {country.route.replies ? null : <Badge>{t('messaging.abroad.noReplies')}</Badge>}
      {country.route.shownAsIs ? null : <Badge tone="warning">{t('messaging.abroad.replaced')}</Badge>}
    </span>
  );
}

function SenderNameThere({ country, named, readOnly }: { country: Country; named: boolean; readOnly: boolean }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [busy, setBusy] = useState(false);
  if (country.senderNames === 'none') return <span className="text-small text-text-muted">{t('messaging.abroad.names.none')}</span>;
  if (country.senderNames === 'free' || country.senderNames === 'replaced') return <span className="text-small text-text-muted">{t(`messaging.abroad.names.${country.senderNames}`)}</span>;
  if (country.registration !== null) {
    return (
      <span className="flex flex-wrap items-center gap-1.5">
        <StatusBadge status={country.registration.status} />
        {country.registration.status === 'rejected' && country.registration.reason ? <span className="text-small text-text-muted">{country.registration.reason}</span> : null}
      </span>
    );
  }
  const weeks = country.registrationWeeks;
  const register = async () => {
    setBusy(true);
    await change({ tool: 'sender-names.registrations.request', input: { country: country.country }, done: () => t('messaging.abroad.names.requested'), refresh: READS });
    setBusy(false);
  };
  return (
    <span className="flex flex-wrap items-center gap-2">
      <span className="text-small text-text-muted">{weeks === null ? t('messaging.abroad.names.registered') : t('messaging.abroad.names.registeredWeeks', { weeks })}</span>
      {named ? (
        <Button
          size="sm"
          variant="secondary"
          disabled={readOnly || busy}
          data-testid={`register-${country.country}`}
          onClick={() => void register()}
        >
          {t('messaging.abroad.names.register')}
        </Button>
      ) : null}
    </span>
  );
}

export function TextingCountriesSection() {
  const { t, format } = useApp();
  const countryName = useCountryName();
  const navigate = useNavigate();
  const list = useToolQuery('texting-countries.list', {});
  const { refused } = useSettingsAccess();
  const readOnly = refused !== null;
  const data = list.data;
  const countries = [...(data?.countries ?? [])].sort((a, b) => countryName(a.country).localeCompare(countryName(b.country)));
  const reached = countries.filter((c) => c.route !== null).length;
  return (
    <SettingsSection>
      <SectionHeader title={t('settings.section.texting-countries')} />
      <ReadOnlyNotice />
      {list.error ? <ReadError error={list.error} onRetry={() => void list.refresh()} /> : null}
      {data === undefined ? <Skeleton className="h-24" /> : <SenderNameCard key={data.senderName?.name ?? 'none'} current={data.senderName} readOnly={readOnly} />}
      <SettingsList
        toolbar={
          <span className="flex flex-wrap items-center gap-2 px-4 py-3 text-small text-text-muted">
            <Icon icon={Globe2} size="sm" />
            {data === undefined ? null : t('messaging.abroad.reached', { reached, total: countries.length })}
            <span>{data?.rule ?? ''}</span>
          </span>
        }
      >
        {data === undefined ? (
          <Skeleton className="m-4 h-40" />
        ) : (
          <ul className="flex flex-col divide-y divide-border" aria-label={t('settings.section.texting-countries')} data-testid="texting-countries">
            {countries.map((c) => (
              <li key={c.country} className="flex flex-col gap-2 px-4 py-3" data-testid={`country-${c.country}`}>
                <div className="flex flex-wrap items-baseline justify-between gap-2">
                  <span className="text-body-medium text-text">{countryName(c.country)}</span>
                  <Mono className="text-mono-meta text-text-secondary">{c.price === null ? t('messaging.abroad.unpriced') : t('messaging.abroad.perSegment', { price: format.micros(c.price.amountMicros, c.price.currency) })}</Mono>
                </div>
                <HowItGoes country={c} />
                <div className="flex flex-col gap-1 md:flex-row md:items-center md:justify-between">
                  <SenderNameThere country={c} named={data.senderName !== null} readOnly={readOnly} />
                  {c.route === null && c.missing?.fix.url && !c.missing.fix.url.endsWith('/settings/texting-countries') ? (
                    <Button size="sm" variant="ghost" className="self-start" onClick={() => void navigate({ href: c.missing?.fix.url ?? '' })} data-testid={`fix-${c.country}`}>
                      {c.missing.fix.label}
                    </Button>
                  ) : null}
                </div>
                {c.rules.length > 0 || c.marketingHours !== null ? (
                  <p className="text-small text-text-muted">
                    {[...(c.marketingHours === null ? [] : [t('messaging.abroad.marketingHours', { hours: c.marketingHours })]), ...c.rules].join(' ')}
                  </p>
                ) : null}
              </li>
            ))}
          </ul>
        )}
      </SettingsList>
    </SettingsSection>
  );
}
