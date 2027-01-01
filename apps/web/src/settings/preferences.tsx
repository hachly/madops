// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { displayPhone } from '@mados/shared/phone';
import { Button, Mono, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { useId, useState, type ReactNode } from 'react';
import { useOptionalApi, useToolQuery } from '../api/api-context.tsx';
import { NameDialog, PhoneDialog } from '../account/team-settings.tsx';
import { useApp } from '../app-context.tsx';
import { LanguageLabel } from '../i18n/language-label.tsx';
import { languageName, locales, type MessageKey } from '../i18n/translator.ts';
import type { Preferences } from '../preferences.ts';
import { ZonePicker } from '../shared/zone-picker.tsx';
import { SectionHeader, SettingsCard, SettingsCardBody, SettingsField, SettingsSection } from './section.tsx';

function Field({ label, children }: { label: string; children: (id: string) => ReactNode }) {
  const id = useId();
  return (
    <SettingsField half label={label} htmlFor={id}>
      {children(id)}
    </SettingsField>
  );
}

function Choice<K extends keyof Preferences>({ id, name, options }: { id: string; name: K; options: { value: Preferences[K]; label: string }[] }) {
  const { prefs, setPrefs } = useApp();
  return (
    <Select value={String(prefs[name])} onValueChange={(value) => setPrefs({ [name]: value })}>
      <SelectTrigger id={id} data-testid={`pref-${name}`}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {options.map((o) => (
          <SelectItem key={String(o.value)} value={String(o.value)} textValue={o.label}>
            {name === 'locale' ? <LanguageLabel locale={String(o.value)} /> : o.label}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

function YourName({ userId }: { userId: string }) {
  const { t } = useApp();
  const me = useToolQuery('users.get', { id: userId });
  const [editing, setEditing] = useState(false);
  const user = me.data;
  return (
    <Field label={t('team.yourName')}>
      {(id) => (
        <div className="flex min-h-control items-center gap-2" id={id}>
          <span className="text-body text-text" data-testid="your-name">
            {user ? user.name : me.error ? me.error.message : ''}
          </span>
          <Button size="sm" variant="ghost" onClick={() => setEditing(true)} disabled={!user} data-testid="your-name-edit">
            {t('wallet.edit')}
          </Button>
          <NameDialog user={editing && user ? { id: userId, name: user.name, firstName: user.firstName, lastName: user.lastName } : null} onClose={() => setEditing(false)} />
        </div>
      )}
    </Field>
  );
}

function YourPhone({ userId, name }: { userId: string; name: string }) {
  const { t } = useApp();
  const me = useToolQuery('users.get', { id: userId });
  const [editing, setEditing] = useState(false);
  return (
    <Field label={t('team.yourPhone')}>
      {(id) => (
        <div className="flex min-h-control items-center gap-2" id={id}>
          {me.data?.phone ? <Mono data-testid="your-phone">{displayPhone(me.data.phone)}</Mono> : <span className="text-body text-text-muted">{me.error ? me.error.message : t('team.noPhone')}</span>}
          <Button size="sm" variant="ghost" onClick={() => setEditing(true)} data-testid="your-phone-edit">
            {me.data?.phone ? t('wallet.edit') : t('team.addPhone')}
          </Button>
          <PhoneDialog user={editing ? { id: userId, name, phone: me.data?.phone ?? null } : null} onClose={() => setEditing(false)} />
        </div>
      )}
    </Field>
  );
}

export function PreferencesSection() {
  const { t, prefs, setPrefs } = useApp();
  const api = useOptionalApi();
  const option = <V extends string>(value: V, key: MessageKey) => ({ value, label: t(key) });

  return (
    <SettingsSection width="form" data-testid="settings-preferences">
      <SectionHeader title={t('settings.preferences.title')} />
      {api ? (
        <SettingsCard title={t('settings.preferences.contact')}>
          <SettingsCardBody>
            <YourName userId={api.session.userId} />
            <YourPhone userId={api.session.userId} name={api.session.userName} />
          </SettingsCardBody>
        </SettingsCard>
      ) : null}
      <SettingsCard title={t('settings.preferences.region')}>
        <SettingsCardBody>
          <Field label={t('settings.language')}>
            {(id) => <Choice id={id} name="locale" options={locales.map((l) => ({ value: l, label: languageName(l) }))} />}
          </Field>
          <Field label={t('settings.timeZone')}>{(id) => <ZonePicker id={id} value={prefs.timeZone} onChange={(timeZone) => setPrefs({ timeZone })} label={t('settings.timeZone')} testId="pref-timeZone" />}</Field>
          <Field label={t('settings.hourCycle')}>
            {(id) => <Choice id={id} name="hourCycle" options={[option('h12', 'settings.hourCycle.h12'), option('h23', 'settings.hourCycle.h23')]} />}
          </Field>
        </SettingsCardBody>
      </SettingsCard>
      <SettingsCard title={t('settings.preferences.appearance')}>
        <SettingsCardBody>
          <Field label={t('settings.theme')}>
            {(id) => (
              <Choice
                id={id}
                name="theme"
                options={[option('light', 'settings.theme.light'), option('dark', 'settings.theme.dark'), option('system', 'settings.theme.system')]}
              />
            )}
          </Field>
          <Field label={t('settings.density')}>
            {(id) => <Choice id={id} name="density" options={[option('compact', 'settings.density.compact'), option('comfortable', 'settings.density.comfortable')]} />}
          </Field>
        </SettingsCardBody>
      </SettingsCard>
    </SettingsSection>
  );
}
