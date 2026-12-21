// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { useId, type ReactNode } from 'react';
import { ReadCache, useApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from './access.tsx';
import { SettingsCard, SettingsCardBody, SettingsField, SettingsSection } from './section.tsx';

interface DuplicateRules {
  duplicates: 'allowed' | 'not-allowed';
  matchFirst: 'email' | 'phone';
}

function Row({ label, children }: { label: string; children: (id: string) => ReactNode }) {
  const id = useId();
  return (
    <SettingsField half label={label} htmlFor={id}>
      {children(id)}
    </SettingsField>
  );
}

export function ContactsSettingsSection() {
  const { t } = useApp();
  const query = useToolQuery('contacts.settings.get', {});
  return (
    <SettingsSection width="form" data-testid="settings-contacts">
      <SectionHeader title={t('settings.section.contacts')} />
      <ReadOnlyNotice />
      {query.error ? <ReadError error={query.error} onRetry={() => void query.refresh()} /> : null}
      <DuplicateRulesCard />
    </SettingsSection>
  );
}

export function DuplicateRulesCard() {
  const { t } = useApp();
  const api = useApi();
  const query = useToolQuery('contacts.settings.get', {});
  const { refused } = useSettingsAccess();
  const { change } = useSettingsChange();
  const rules = query.data;
  const key = ReadCache.key('contacts.settings.get', {});
  const { subAccountId } = useParams({ strict: false });

  const set = (next: Partial<DuplicateRules>) => {
    if (!rules) return;
    const before = rules;
    api.cache.set(key, { ...rules, ...next });
    void change({
      tool: 'contacts.settings.update',
      input: next,
      done: () => t('settings.contacts.saved'),
      refresh: ['contacts.settings.get'],
      apply: (saved) => api.cache.set(key, saved),
    }).then((result) => {
      if (!result.ok) api.cache.set(key, before);
    });
  };

  const option = <V extends string>(value: V, label: MessageKey) => (
    <SelectItem key={value} value={value}>
      {t(label)}
    </SelectItem>
  );

  if (query.error) return null;
  return (
    <SettingsCard
      data-testid="contacts-duplicate-rules"
      footer={
        subAccountId ? (
          <Button variant="secondary" asChild>
            <Link to="/s/$subAccountId/contacts/duplicates" params={{ subAccountId }} data-testid="contacts-duplicates-open">
              {t('settings.contacts.duplicatesList')}
            </Link>
          </Button>
        ) : null
      }
    >
      <SettingsCardBody>
        <Row label={t('settings.contacts.duplicates')}>
          {(id) =>
            rules ? (
              <Select value={rules.duplicates} disabled={refused !== null} onValueChange={(value) => set({ duplicates: value as DuplicateRules['duplicates'] })}>
                <SelectTrigger id={id} data-testid="contacts-duplicates">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {option('allowed', 'settings.contacts.duplicates.allowed')}
                  {option('not-allowed', 'settings.contacts.duplicates.not-allowed')}
                </SelectContent>
              </Select>
            ) : (
              <Skeleton className="h-control w-full" />
            )
          }
        </Row>
        <Row label={t('settings.contacts.matchFirst')}>
          {(id) =>
            rules ? (
              <Select value={rules.matchFirst} disabled={refused !== null} onValueChange={(value) => set({ matchFirst: value as DuplicateRules['matchFirst'] })}>
                <SelectTrigger id={id} data-testid="contacts-match-first">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {option('email', 'settings.contacts.matchFirst.email')}
                  {option('phone', 'settings.contacts.matchFirst.phone')}
                </SelectContent>
              </Select>
            ) : (
              <Skeleton className="h-control w-full" />
            )
          }
        </Row>
      </SettingsCardBody>
    </SettingsCard>
  );
}
