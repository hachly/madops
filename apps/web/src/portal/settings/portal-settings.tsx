// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Checkbox, FieldRow, Icon, Input, Label, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Switch, Textarea } from '@mados/ui';
import { ExternalLink } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ConfirmDialog } from '../../money/payments/list-parts.tsx';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsChange } from '../../settings/access.tsx';
import { PORTAL_PARTS, type Portal, type PortalPart } from '../types.ts';
import { AGENTS, ListedPicker } from '../../shared/listed-picker.tsx';

const READS = ['memberships.portal.get'] as const;

export function PortalSettingsSection() {
  const { t } = useApp();
  const portal = useToolQuery('memberships.portal.get', {});
  return (
    <div className="flex flex-col gap-4" data-testid="portal-settings">
      <SectionHeader title={t('settings.section.client-portal')} />
      <ReadOnlyNotice />
      {portal.error ? <ReadError error={portal.error} onRetry={() => void portal.refresh()} /> : null}
      {portal.data ? (
        <PortalForms key={portal.data.version} portal={portal.data} />
      ) : portal.error ? null : (
        <Skeleton className="h-40 w-full" />
      )}
    </div>
  );
}

function PortalForms({ portal }: { portal: Portal }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const update = (input: object, done: string, onError?: (e: ToolCallError) => boolean) =>
    change({ tool: 'memberships.portal.update', input, done: () => done, refresh: READS, ...(onError ? { onError } : {}) });
  return (
    <>
      <PublishCard portal={portal} />
      <Card title={t('portal.settings.parts')} data-testid="portal-parts">
        <ul className="flex flex-col p-1">
          {PORTAL_PARTS.map((part: PortalPart) => (
            <li key={part}>
              <label htmlFor={`part-${part}`} className="flex items-center justify-between gap-3 rounded-sm px-2 py-2 text-body text-text hover:bg-hover">
                {t(`portal.portalPart.${part}` as MessageKey)}
                <Switch
                  id={`part-${part}`}
                  checked={portal.parts[part]}
                  onCheckedChange={(on) => void update({ parts: { [part]: on } }, t(on ? 'portal.settings.partShown' : 'portal.settings.partHidden', { part: t(`portal.portalPart.${part}` as MessageKey) }))}
                  data-testid={`portal-part-${part}`}
                />
              </label>
            </li>
          ))}
        </ul>
      </Card>
      <GeneralCard portal={portal} update={update} />
      <EmailsCard portal={portal} update={update} />
      <AssistantCard portal={portal} />
    </>
  );
}

function PublishCard({ portal }: { portal: Portal }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [paying, setPaying] = useState<string | null>(null);
  const publish = (published: boolean, evenIfPaying = false) =>
    void change({
      tool: 'memberships.portal.publish',
      input: { published, ...(evenIfPaying ? { evenIfPaying } : {}) },
      done: () => t(published ? 'portal.settings.published' : 'portal.settings.unpublished'),
      refresh: READS,
      onError: (refused) => {
        const warned = refused.fieldMessage('evenIfPaying');
        setPaying(warned);
        return warned !== null;
      },
    });
  return (
    <Card title={t('portal.settings.publishing')} data-testid="portal-publish">
      <div className="flex flex-wrap items-center gap-3 p-3">
        <Badge tone={portal.published ? 'success' : 'neutral'}>{t(portal.published ? 'portal.status.live' : 'portal.status.notLive')}</Badge>
        {portal.url ? (
          <a href={portal.url} target="_blank" rel="noreferrer" className="inline-flex min-w-0 items-center gap-1 text-body text-text-accent hover:underline" data-testid="portal-settings-address">
            <span className="truncate">{portal.url.replace(/^https?:\/\//, '')}</span>
            <Icon icon={ExternalLink} size="sm" className="shrink-0" />
          </a>
        ) : null}
        <span className="ms-auto">
          {portal.published ? (
            <Button onClick={() => publish(false)} data-testid="portal-unpublish">
              {t('portal.unpublish')}
            </Button>
          ) : (
            <Button variant="primary" onClick={() => publish(true)} data-testid="portal-publish-button">
              {t('portal.publish')}
            </Button>
          )}
        </span>
      </div>
      <ConfirmDialog
        open={paying !== null}
        title={t('portal.settings.unpublishTitle')}
        {...(paying ? { description: paying } : {})}
        confirm={t('portal.unpublish')}
        keep={t('portal.settings.unpublishKeep')}
        onClose={() => setPaying(null)}
        onConfirm={() => {
          setPaying(null);
          publish(false, true);
        }}
        testId="portal-unpublish-dialog"
      />
    </Card>
  );
}

type Update = (input: object, done: string, onError?: (e: ToolCallError) => boolean) => Promise<unknown>;

const NONE = 'none';

function GeneralCard({ portal, update }: { portal: Portal; update: Update }) {
  const { t } = useApp();
  const domains = useToolQuery('sites.domains.list', {});
  const calendars = useToolQuery('calendars.list', {});
  const pages = useToolQuery('memberships.pages.list', {});
  const [name, setName] = useState(portal.name ?? '');
  const [domain, setDomain] = useState(portal.domain ?? NONE);
  const [mayCancel, setMayCancel] = useState(portal.membersMayCancel);
  const [limitMb, setLimitMb] = useState(String(portal.uploads.limitMb));
  const [calendarIds, setCalendarIds] = useState<string[]>(portal.calendarIds);
  const [homePageId, setHomePageId] = useState(portal.homePageId ?? NONE);
  const [error, setError] = useState<ToolCallError | null>(null);
  const limit = Number.parseInt(limitMb, 10);
  const verified = (domains.data?.domains ?? []).filter((d) => d.status === 'verified');
  const input = {
    ...((name.trim() || null) !== portal.name ? { name: name.trim() || null } : {}),
    ...((domain === NONE ? null : domain) !== portal.domain ? { domain: domain === NONE ? null : domain } : {}),
    ...(mayCancel !== portal.membersMayCancel ? { membersMayCancel: mayCancel } : {}),
    ...(Number.isInteger(limit) && limit !== portal.uploads.limitMb ? { uploads: { limitMb: limit } } : {}),
    ...(JSON.stringify([...calendarIds].sort()) !== JSON.stringify([...portal.calendarIds].sort()) ? { calendarIds } : {}),
    ...((homePageId === NONE ? null : homePageId) !== portal.homePageId ? { homePageId: homePageId === NONE ? null : homePageId } : {}),
  };
  const dirty = Object.keys(input).length > 0;
  return (
    <Card title={t('portal.settings.general')} data-testid="portal-general">
      <form
        className="flex flex-col gap-3 p-3"
        onSubmit={(e) => {
          e.preventDefault();
          setError(null);
          void update(input, t('portal.settings.saved'), (err) => {
            setError(err);
            return true;
          });
        }}
      >
        {error && !Object.keys(error.fieldMessages()).length ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
        <FieldRow label={t('portal.settings.name')} htmlFor="portal-settings-name" error={error?.fieldMessage('name') ?? null}>
          <Input id="portal-settings-name" value={name} onChange={(e) => setName(e.target.value)} placeholder={t('portal.settings.namePlaceholder')} data-testid="portal-settings-name" />
        </FieldRow>
        <FieldRow label={t('portal.settings.domain')} error={error?.fieldMessage('domain') ?? null}>
          <div className="flex flex-col gap-1">
            <Select value={domain} onValueChange={setDomain}>
              <SelectTrigger className="w-full" aria-label={t('portal.settings.domain')} data-testid="portal-settings-domain">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={NONE}>{t('portal.settings.brandDomain')}</SelectItem>
                {portal.domain && !verified.some((d) => d.host === portal.domain) ? <SelectItem value={portal.domain}>{portal.domain}</SelectItem> : null}
                {verified.map((d) => (
                  <SelectItem key={d.host} value={d.host}>
                    {d.host}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <p className="text-small text-text-muted">{t('portal.settings.domainHint')}</p>
          </div>
        </FieldRow>
        <FieldRow label={t('portal.settings.homePage')}>
          <Select value={homePageId} onValueChange={setHomePageId}>
            <SelectTrigger className="w-full" aria-label={t('portal.settings.homePage')}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={NONE}>{t('portal.settings.defaultHome')}</SelectItem>
              {(pages.data?.pages ?? []).map((p) => (
                <SelectItem key={p.id} value={p.id}>
                  {p.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </FieldRow>
        <FieldRow label={t('portal.settings.calendars')}>
          <div className="flex flex-col gap-1" data-testid="portal-settings-calendars">
            {(calendars.data?.calendars ?? []).length === 0 ? <p className="text-small text-text-muted">{t('portal.settings.noCalendars')}</p> : null}
            {(calendars.data?.calendars ?? []).map((c) => (
              <div key={c.id} className="flex items-center gap-2">
                <Checkbox
                  id={`portal-cal-${c.id}`}
                  checked={calendarIds.includes(c.id)}
                  onCheckedChange={(on) => setCalendarIds(on === true ? [...calendarIds, c.id] : calendarIds.filter((x) => x !== c.id))}
                />
                <Label htmlFor={`portal-cal-${c.id}`}>{c.name}</Label>
              </div>
            ))}
          </div>
        </FieldRow>
        <FieldRow label={t('portal.settings.uploadLimit')} htmlFor="portal-settings-limit" error={error?.fieldMessage('uploads.limitMb') ?? null}>
          <div className="flex items-center gap-2">
            <Input id="portal-settings-limit" type="number" min={1} className="w-24" value={limitMb} onChange={(e) => setLimitMb(e.target.value)} />
            <span className="text-body text-text-muted">{t('portal.settings.mb')}</span>
          </div>
        </FieldRow>
        <label htmlFor="portal-settings-cancel" className="flex items-center justify-between gap-3 text-body text-text">
          {t('portal.settings.mayCancel')}
          <Switch id="portal-settings-cancel" checked={mayCancel} onCheckedChange={setMayCancel} />
        </label>
        <Button type="submit" variant="primary" className="self-end" disabled={!dirty} data-testid="portal-settings-save">
          {t('portal.save')}
        </Button>
      </form>
    </Card>
  );
}

function EmailsCard({ portal, update }: { portal: Portal; update: Update }) {
  const { t } = useApp();
  const [emails, setEmails] = useState(portal.emails);
  const [error, setError] = useState<ToolCallError | null>(null);
  const dirty = JSON.stringify(emails) !== JSON.stringify(portal.emails);
  const set = (which: 'invite' | 'signIn', field: 'subject' | 'body', value: string) => setEmails({ ...emails, [which]: { ...emails[which], [field]: value } });
  return (
    <Card title={t('portal.settings.emails')} data-testid="portal-emails">
      <form
        className="flex flex-col gap-4 p-3"
        onSubmit={(e) => {
          e.preventDefault();
          setError(null);
          void update({ emails }, t('portal.settings.emailsSaved'), (err) => {
            setError(err);
            return true;
          });
        }}
      >
        {error ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
        {(['invite', 'signIn'] as const).map((which) => (
          <fieldset key={which} className="flex flex-col gap-2">
            <legend className="pb-1 text-body-medium text-text">{t(`portal.settings.email.${which}` as MessageKey)}</legend>
            <Input aria-label={t('portal.settings.subject')} placeholder={t('portal.settings.subject')} value={emails[which].subject} onChange={(e) => set(which, 'subject', e.target.value)} data-testid={`portal-email-${which}-subject`} />
            <Textarea aria-label={t('portal.settings.body')} className="min-h-28" value={emails[which].body} onChange={(e) => set(which, 'body', e.target.value)} data-testid={`portal-email-${which}-body`} />
          </fieldset>
        ))}
        <Button type="submit" variant="primary" className="self-end" disabled={!dirty} data-testid="portal-emails-save">
          {t('portal.save')}
        </Button>
      </form>
    </Card>
  );
}

function AssistantCard({ portal }: { portal: Portal }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const pick = (agentId: string | null) =>
    void change({ tool: 'memberships.portal.assistant.update', input: { agentId }, done: () => t(agentId === null ? 'portal.settings.assistantOff' : 'portal.settings.assistantOn'), refresh: READS });
  return (
    <Card title={t('portal.settings.assistant')} data-testid="portal-assistant">
      <div className="flex flex-col gap-2 p-3">
        <p className="text-body text-text-muted">{t('portal.settings.assistantHint')}</p>
        <ListedPicker of={AGENTS} value={portal.assistantAgentId} onChange={pick} label={t('portal.settings.assistant')} none={t('portal.settings.noAssistant')} only={(a) => a.status === 'live'} className="sm:w-72" testId="portal-assistant-agent" />
      </div>
    </Card>
  );
}
