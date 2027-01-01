// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, cn, EmptyState, Icon, Input, Switch } from '@mados/ui';
import { Blocks, ChevronDown } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { useAsksAds } from './running-ads.tsx';
import { useSettingsChange } from '../settings/access.tsx';
import { SettingsCard, SettingsCardBody, SettingsField, SettingsSearch } from '../settings/section.tsx';
import { featureLabel } from '../shell/features.ts';
import { clientTabHref, type ClientDetails } from './client-parts.ts';
import { AppLink, Loaded } from './parts.tsx';

type Seats = ToolOutput<'client-plans.seats.get'>;
type Feature = Seats['features'][number];

const FEATURE_GROUPS: readonly { id: 'today' | 'customers' | 'grow' | 'run'; modules: readonly string[] }[] = [
  { id: 'today', modules: ['dashboard', 'conversations', 'calendars', 'tasks'] },
  { id: 'customers', modules: ['contacts', 'companies', 'opportunities', 'projects', 'custom-objects'] },
  { id: 'grow', modules: ['marketing', 'email', 'sites', 'memberships', 'reputation', 'media'] },
  { id: 'run', modules: ['workflows', 'ai', 'payments', 'phone', 'reporting'] },
];

export function ClientFeatures({ client, mayChange }: { client: ClientDetails; mayChange: boolean }) {
  const seats = useToolQuery('client-plans.seats.get', { subAccountId: client.id });
  return (
    <div className="flex max-w-240 flex-col gap-6">
      <Loaded query={seats} rows={6}>
        {(data) => (
          <>
            <fieldset className="contents" disabled={!mayChange}>
              <Limits client={client} seats={data} />
            </fieldset>
            <Features client={client} features={data.features} mayChange={mayChange} />
          </>
        )}
      </Loaded>
    </div>
  );
}

const limitOf = (text: string): number | null | undefined => {
  const trimmed = text.trim();
  if (trimmed === '') return null;
  return /^\d+$/.test(trimmed) && Number(trimmed) >= 1 ? Number(trimmed) : undefined;
};

function Limits({ client, seats }: { client: ClientDetails; seats: Seats }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const key = `${client.limits.users.own ?? ''}:${client.limits.contacts.own ?? ''}`;
  const line = (label: string, used: number, limit: number | null, testId: string) => (
    <div className="flex min-w-0 flex-col gap-1" data-testid={testId}>
      <dt className="text-small text-text-muted">{label}</dt>
      <dd className="font-mono text-mono text-text">
        {limit === null ? t('agency.client.limits.unlimited', { used: format.number(used) }) : t('agency.client.limits.of', { used: format.number(used), limit: format.number(limit) })}
      </dd>
    </div>
  );
  return (
    <SettingsCard
      title={t('agency.client.limits')}
      aside={<AppLink href={clientTabHref(client.id, 'plan')} className="text-body-medium text-text-accent hover:underline">{t('agency.client.limits.plan')}</AppLink>}
      data-testid="client-limits"
    >
      <dl className="grid gap-4 border-b border-border p-6 sm:grid-cols-2">
        {line(t('agency.client.limits.users'), seats.users.used, seats.users.limit, 'client-limit-users')}
        {line(t('agency.client.limits.contacts'), seats.contacts.used, seats.contacts.limit, 'client-limit-contacts')}
      </dl>
      <LimitsForm key={key} client={client} change={change} />
    </SettingsCard>
  );
}

function LimitsForm({ client, change }: { client: ClientDetails; change: ReturnType<typeof useSettingsChange>['change'] }) {
  const { t, format } = useApp();
  const { users, contacts } = client.limits;
  const [usersText, setUsersText] = useState(users.own === null ? '' : String(users.own));
  const [contactsText, setContactsText] = useState(contacts.own === null ? '' : String(contacts.own));
  const [saving, setSaving] = useState(false);
  const usersNext = limitOf(usersText);
  const contactsNext = limitOf(contactsText);
  const valid = usersNext !== undefined && contactsNext !== undefined;
  const input = {
    id: client.id,
    ...(usersNext !== undefined && usersNext !== users.own ? { users: usersNext } : {}),
    ...(contactsNext !== undefined && contactsNext !== contacts.own ? { contacts: contactsNext } : {}),
  };
  const changed = 'users' in input || 'contacts' in input;
  const locked = client.deletedAt !== null;
  const placeholder = (plan: number | null) => (plan === null ? t('agency.limits.unlimited') : t('agency.limits.followsPlan', { limit: format.number(plan) }));
  const save = async () => {
    setSaving(true);
    await change({
      tool: 'clients.limits.set',
      input,
      done: (out) => (out.message === null ? t('agency.limits.saved') : t('agency.limits.savedOver', { message: out.message })),
      refresh: ['clients.get', 'client-plans.seats.get'],
      manage: false,
    });
    setSaving(false);
  };
  return (
    <form
      onSubmit={(e) => {
        e.preventDefault();
        if (valid && changed && !saving) void save();
      }}
    >
      <SettingsCardBody>
        <SettingsField label={t('agency.limits.users')} htmlFor="client-limit-users-input" half hint={t('agency.limits.usersHint')} error={usersNext === undefined ? t('agency.limits.wholeNumber') : null}>
          <Input id="client-limit-users-input" inputMode="numeric" placeholder={placeholder(users.plan)} value={usersText} disabled={locked} onChange={(e) => setUsersText(e.target.value)} data-testid="client-limit-users-input" />
        </SettingsField>
        <SettingsField label={t('agency.limits.contacts')} htmlFor="client-limit-contacts-input" half hint={t('agency.limits.contactsHint')} error={contactsNext === undefined ? t('agency.limits.wholeNumber') : null}>
          <Input id="client-limit-contacts-input" inputMode="numeric" placeholder={placeholder(contacts.plan)} value={contactsText} disabled={locked} onChange={(e) => setContactsText(e.target.value)} data-testid="client-limit-contacts-input" />
        </SettingsField>
      </SettingsCardBody>
      <div className="flex justify-end border-t border-border px-6 py-4">
        <Button type="submit" disabled={locked || !valid || !changed || saving} data-testid="client-limits-save">
          {t('agency.limits.save')}
        </Button>
      </div>
    </form>
  );
}

function Features({ client, features, mayChange }: { client: ClientDetails; features: Feature[]; mayChange: boolean }) {
  const { t } = useApp();
  const { start, dialog } = useAsksAds({ subAccountId: client.id }, t('agency.clients.bulkChange.turnsOff', { features: t(featureLabel('marketing')) }), t('agency.clients.bulkChange.start', { count: 1 }));
  const [q, setQ] = useState('');
  const [closed, setClosed] = useState<readonly string[]>([]);
  const nameOf = (module: string) => (module.startsWith('ai.') ? t(`ai.feature.${module.slice(3)}` as Parameters<typeof t>[0]) : t(featureLabel(module))) || module;
  const set = (switches: Record<string, boolean>, done: string) =>
    start({ tool: 'clients.features.set', input: { target: { subAccountId: client.id }, features: switches }, done: () => done, refresh: ['client-plans.seats.get'], manage: false });
  const locked = client.deletedAt !== null || !mayChange;

  const known = new Set(FEATURE_GROUPS.flatMap((g) => g.modules));
  const groups = [
    ...FEATURE_GROUPS.map((g) => ({ id: g.id, label: t(`nav.group.${g.id}`), features: features.filter((f) => g.modules.includes(f.module)) })),
    { id: 'ai-features', label: t('ai.settings.features'), features: features.filter((f) => !known.has(f.module) && f.module.startsWith('ai.')) },
    { id: 'other', label: t('agency.client.otherFeatures'), features: features.filter((f) => !known.has(f.module) && !f.module.startsWith('ai.')) },
  ].filter((g) => g.features.length > 0);
  const match = q.trim().toLowerCase();
  const shownOf = (list: Feature[]) => list.filter((f) => !match || nameOf(f.module).toLowerCase().includes(match) || f.module.includes(match));
  const anyShown = groups.some((g) => shownOf(g.features).length > 0);

  return (
    <SettingsCard
      title={t('agency.client.features')}
      description={t('agency.client.featuresNote')}
      aside={<SettingsSearch label={t('agency.client.searchFeatures')} value={q} onChange={setQ} data-testid="client-features-search" />}
      data-testid="client-features"
    >
      {features.length === 0 ? (
        <EmptyState icon={Blocks} title={t('agency.client.noFeatures')} />
      ) : (
        <>
          {anyShown ? null : <p className="px-6 py-8 text-center text-body text-text-muted">{t('agency.client.noFeatureMatch', { q: q.trim() })}</p>}
          {groups.map((g) => {
            const shown = shownOf(g.features);
            if (shown.length === 0) return null;
            const allOn = g.features.every((f) => f.on);
            const open = match !== '' || !closed.includes(g.id);
            return (
              <section key={g.id} className="border-b border-border last:border-b-0" data-testid={`features-${g.id}`}>
                <div className="flex items-center gap-3 px-6 py-3">
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    aria-expanded={open}
                    aria-label={open ? t('agency.client.hideGroup', { group: g.label }) : t('agency.client.showGroup', { group: g.label })}
                    onClick={() => setClosed((all) => (all.includes(g.id) ? all.filter((id) => id !== g.id) : [...all, g.id]))}
                  >
                    <Icon icon={ChevronDown} size="sm" className={cn('transition-transform', !open && '-rotate-90 rtl:rotate-90')} />
                  </Button>
                  <h4 className="text-body-medium text-text">{g.label}</h4>
                  <label className="ms-auto flex items-center gap-2 text-small text-text-muted">
                    {t('agency.client.allOn')}
                    <Switch
                      checked={allOn}
                      disabled={locked}
                      aria-label={t('agency.client.allOnIn', { group: g.label })}
                      onCheckedChange={(next) =>
                        set(Object.fromEntries(g.features.filter((f) => f.on !== next).map((f) => [f.module, next])), next ? t('agency.client.groupOn', { group: g.label }) : t('agency.client.groupOff', { group: g.label }))
                      }
                      data-testid={`features-${g.id}-all`}
                    />
                  </label>
                </div>
                {open ? (
                  <ul className="flex flex-col divide-y divide-border border-t border-border">
                    {shown.map((f) => (
                      <li key={f.module} className="flex items-center gap-3 py-2.5 ps-16 pe-6" data-feature={f.module}>
                        <span className="min-w-0 flex-1 truncate text-body text-text">{nameOf(f.module)}</span>
                        <Switch
                          checked={f.on}
                          disabled={locked}
                          aria-label={nameOf(f.module)}
                          onCheckedChange={(next) => set({ [f.module]: next }, next ? t('agency.client.featureOn', { module: nameOf(f.module) }) : t('agency.client.featureOff', { module: nameOf(f.module) }))}
                        />
                      </li>
                    ))}
                  </ul>
                ) : null}
              </section>
            );
          })}
        </>
      )}
      {dialog}
    </SettingsCard>
  );
}
