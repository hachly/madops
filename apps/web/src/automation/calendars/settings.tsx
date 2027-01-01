// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Icon, Mono, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { Plus, Share2 } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { ModulePage } from '../../pages/module-page.tsx';
import { useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadError, ReadOnlyNotice } from '../../settings/access.tsx';
import { SettingsList, SettingsSection } from '../../settings/section.tsx';
import { CalendarMenu, GroupsList, ResourcesList, TrashList } from './extras.tsx';
import { bookingLink } from './custom-link.tsx';
import { MyAvailability } from './my-availability.tsx';
import { NewCalendarDialog } from './new-calendar.tsx';
import { useOfficeHours } from './office-hours.tsx';
import { pagePath, pageUrl } from './parts.tsx';
import { ServiceMenu } from './service-menu.tsx';
import { SHOWN, type CalendarSettingsSearch, type Shown } from './settings-search.ts';
import { ShareDialog, type ShareTab } from './share-dialog.tsx';
import { CalendarConnections } from './sync.tsx';

const NEW_LABEL: Record<Shown, MessageKey | null> = { calendars: 'calendars.settings.new', groups: 'calendars.extras.newGroup', resources: 'calendars.extras.newResource', menu: null, availability: null, connections: null, trash: null };

export function CalendarsSection() {
  const { t, format } = useApp();
  const navigate = useNavigate();
  const { subAccountId } = useParams({ strict: false });
  const search: CalendarSettingsSearch = useSearch({ strict: false });
  const shown: Shown = search.show ?? 'calendars';
  const query = useToolQuery('calendars.list', {});
  const office = useOfficeHours();
  const [creating, setCreating] = useState<Shown | null>(null);
  const [sharing, setSharing] = useState<{ id: string; tab: ShareTab } | null>(null);
  const list = query.data?.calendars ?? [];
  const shared = list.find((c) => c.id === sharing?.id) ?? null;
  const label = NEW_LABEL[shown];
  const edit = (id: string) => {
    if (subAccountId) void navigate({ to: '/s/$subAccountId/calendars/settings/$calendarId', params: { subAccountId, calendarId: id } });
  };
  const setShown = (next: Shown) => {
    if (subAccountId) void navigate({ to: '/s/$subAccountId/calendars/settings', params: { subAccountId }, search: next === 'calendars' ? {} : { show: next }, replace: true });
  };
  const header = (actions: ReactNode) => (
    <div className="flex flex-wrap items-center justify-between gap-2">
      <h2 className="sr-only">{t('calendars.home.title')}</h2>
      <Select value={shown} onValueChange={(v) => setShown(v as Shown)}>
        <SelectTrigger className="w-full sm:w-56" aria-label={t('calendars.extras.show')} data-testid="calendars-show">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {SHOWN.map((x) => (
            <SelectItem key={x} value={x} data-testid={`calendars-show-${x}`}>
              {t(`calendars.extras.show.${x}` as MessageKey)}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
      {actions ? <div className="flex flex-wrap items-center gap-2">{actions}</div> : null}
    </div>
  );
  const create = () => (shown === 'resources' ? office.take(() => setCreating(shown)) : setCreating(shown));
  const newButton = label ? (
    <Button variant="primary" onClick={create} data-testid={shown === 'calendars' ? 'create-calendar' : `create-${shown}`}>
      <Icon icon={Plus} size="sm" />
      {t(label)}
    </Button>
  ) : null;
  return (
    <SettingsSection data-testid="calendars-settings">
      {shown === 'menu' ? <ServiceMenu calendars={list} header={header} /> : null}
      {shown === 'availability' ? <MyAvailability header={header} /> : null}
      {shown === 'connections' ? <CalendarConnections header={header} /> : null}
      {shown !== 'menu' && shown !== 'availability' && shown !== 'connections' ? header(newButton) : null}
      <ReadOnlyNotice />
      {shown === 'groups' ? <GroupsList calendars={list} creating={creating === 'groups'} onClosed={() => setCreating(null)} /> : null}
      {shown === 'resources' ? <ResourcesList creating={creating === 'resources'} onNew={create} onClosed={() => setCreating(null)} /> : null}
      {shown === 'trash' ? <TrashList /> : null}
      {shown === 'calendars' && query.error ? <ReadError error={query.error} onRetry={() => void query.refresh()} /> : null}
      {shown === 'calendars' && !query.error && (query.loading || list.length > 0) ? (
        <SettingsList>
          {query.loading ? <Skeleton className="m-4 h-24" /> : null}
          {list.length > 0 ? (
            <Table aria-label={t('settings.section.calendars')}>
              <TableHeader>
                <tr>
                  <TableHead className="ps-4">{t('calendars.settings.name')}</TableHead>
                  <TableHead className="hidden sm:table-cell">{t('calendars.settings.duration')}</TableHead>
                  <TableHead className="hidden lg:table-cell">{t('calendars.settings.timeZone')}</TableHead>
                  <TableHead className="hidden md:table-cell">{t('calendars.settings.link')}</TableHead>
                  <TableHead className="w-24 pe-4">
                    <span className="sr-only">{t('calendars.extras.actions')}</span>
                  </TableHead>
                </tr>
              </TableHeader>
              <TableBody>
                {list.map((cal) => (
                  <TableRow key={cal.id} data-testid="calendar-row" data-name={cal.name} data-link={cal.link}>
                    <TableCell className="ps-4">
                      <button type="button" className="flex items-center gap-2 text-body-medium text-text hover:underline" onClick={() => edit(cal.id)}>
                        {cal.name}
                        {!cal.active ? <Badge>{t('calendars.settings.off')}</Badge> : null}
                        {cal.visibleTo ? <Badge>{t('settings.pipelines.limited', { count: format.number(cal.visibleTo.length) })}</Badge> : null}
                      </button>
                    </TableCell>
                    <TableCell className="hidden sm:table-cell">
                      <Mono>{format.length(cal.durationMinutes)}</Mono>
                    </TableCell>
                    <TableCell className="hidden text-text-secondary lg:table-cell">{cal.timeZone}</TableCell>
                    <TableCell className="hidden md:table-cell">
                      <a href={pageUrl(bookingLink(cal))} target="_blank" rel="noreferrer" className="font-mono text-mono-small text-text-accent hover:underline">
                        {pagePath(bookingLink(cal))}
                      </a>
                    </TableCell>
                    <TableCell className="pe-4 text-end">
                      <span className="inline-flex items-center gap-1">
                        <Button size="icon-sm" variant="ghost" aria-label={t('calendars.share.titleShort', { name: cal.name })} onClick={() => setSharing({ id: cal.id, tab: 'link' })} data-testid="calendar-share">
                          <Icon icon={Share2} size="sm" />
                        </Button>
                        <CalendarMenu cal={cal} onEdit={() => edit(cal.id)} onShare={(tab) => setSharing({ id: cal.id, tab })} />
                      </span>
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          ) : null}
        </SettingsList>
      ) : null}
      {office.question}
      <NewCalendarDialog open={creating === 'calendars'} onClose={() => setCreating(null)} onCreated={edit} onMenu={() => setShown('menu')} />
      <ShareDialog cal={shared} tab={sharing?.tab ?? 'link'} onTab={(tab) => setSharing((s) => (s ? { ...s, tab } : s))} onClose={() => setSharing(null)} />
    </SettingsSection>
  );
}

export function CalendarSettingsScreen() {
  const api = useOptionalApi();
  if (!api) return <ModulePage module="calendars" />;
  return (
    <div className="px-4 pt-3 pb-8 md:px-6" data-testid="calendar-settings-tab">
      <CalendarsSection />
    </div>
  );
}
