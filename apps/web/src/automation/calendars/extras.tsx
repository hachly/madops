// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { displayPhone } from '@mados/shared/phone';
import { Button, Checkbox, Dialog, DialogContent, EmptyState, FieldRow, Icon, Input, Label, Menu, MenuContent, MenuItem, MenuTrigger, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { Armchair, Copy, MoreHorizontal, Trash2, Users } from 'lucide-react';
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadError, useSettingsAccess, useSettingsChange } from '../../settings/access.tsx';
import { VisibilityDialog } from '../../settings/visibility-dialog.tsx';
import { useConfirm } from '../workflows/confirm.tsx';
import { WeeklyWindows } from './hours-editor.tsx';
import { usualWeek, useOpeningHours } from './opening-hours.ts';
import { REFRESH, pagePath, pageUrl } from './parts.tsx';
import { useCopy, type ShareTab } from './share-dialog.tsx';
import type { BusinessHours, CalendarGroup, CalendarRow, Resource } from './types.ts';
import { CreateFooter } from '../../shared/create-dialog.tsx';

function FormDialog({ open, title, onClose, onSubmit, error, ready, submit, testId, children }: {
  open: boolean;
  title: string;
  onClose: () => void;
  onSubmit: () => void;
  error: ToolCallError | null;
  ready: boolean;
  submit: string;
  testId: string;
  children: ReactNode;
}) {
  const { t } = useApp();
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={title} closeLabel={t('shell.close')} data-testid={testId}>
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            onSubmit();
          }}
        >
          {error ? <Notice tone="danger" title={t('settings.refusedTitle')} description={error.message} /> : null}
          {children}
          <CreateFooter onCancel={onClose} action={submit} disabled={!ready} testId={`${testId}-submit`} />
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function CalendarMenu({ cal, onEdit, onShare }: { cal: CalendarRow; onEdit: () => void; onShare: (tab: ShareTab) => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const { ask, dialog } = useConfirm();
  const remove = async () => {
    if (!(await ask({ title: t('calendars.extras.deleteTitle', { name: cal.name }), description: t('calendars.extras.deleteDescription'), confirm: t('calendars.extras.delete') }))) return;
    void change({ tool: 'calendars.delete', input: { id: cal.id }, manage: true, done: () => t('calendars.extras.deleted', { name: cal.name }), refresh: REFRESH });
  };
  const [limiting, setLimiting] = useState(false);
  const duplicate = () => void change({ tool: 'calendars.duplicate', input: { id: cal.id }, manage: true, done: (made) => t('calendars.extras.duplicated', { name: made.name }), refresh: REFRESH });
  return (
    <>
      {dialog}
      <VisibilityDialog
        of={limiting ? cal : null}
        description={t('calendars.extras.visibilityDescription')}
        save={({ id, name }, userIds) => change({ tool: 'calendars.visibility.set', input: { id, userIds }, manage: true, done: (saved) => (saved.missedBy?.length ? t('calendars.extras.visibilityMissed', { name, workflows: saved.missedBy.join(', ') }) : t('settings.pipelines.visibilitySaved', { name })), refresh: REFRESH })}
        onClose={() => setLimiting(false)}
      />
      <Menu>
        <MenuTrigger asChild>
          <Button size="icon-sm" variant="ghost" aria-label={t('calendars.extras.menu', { name: cal.name })} data-testid="calendar-menu">
            <MoreHorizontal className="size-icon-sm" />
          </Button>
        </MenuTrigger>
        <MenuContent>
          <MenuItem onSelect={onEdit}>{t('calendars.extras.edit')}</MenuItem>
          <MenuItem onSelect={() => onShare('link')} data-testid="calendar-share-open">
            {t('calendars.share.open')}
          </MenuItem>
          <MenuItem onSelect={() => onShare('one-time')} data-testid="calendar-one-time-link">
            {t('calendars.extras.oneTimeLink')}
          </MenuItem>
          <MenuItem onSelect={duplicate} data-testid="calendar-duplicate">
            {t('calendars.extras.duplicate')}
          </MenuItem>
          <MenuItem onSelect={() => setLimiting(true)} data-testid="calendar-visibility">
            {t('calendars.extras.visibility')}
          </MenuItem>
          <MenuItem onSelect={() => void remove()} data-testid="calendar-delete">
            <Icon icon={Trash2} size="sm" />
            {t('calendars.extras.delete')}
          </MenuItem>
        </MenuContent>
      </Menu>
    </>
  );
}

export function TrashList() {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const query = useToolQuery('calendars.list', { trash: true });
  const restore = (cal: CalendarRow) => void change({ tool: 'calendars.restore', input: { id: cal.id }, manage: true, done: () => t('calendars.extras.restored', { name: cal.name }), refresh: REFRESH });
  if (query.error) return <ReadError error={query.error} onRetry={() => void query.refresh()} />;
  if (!query.data) return <Skeleton className="h-24 w-full" />;
  if (query.data.calendars.length === 0) return <EmptyState icon={Trash2} title={t('calendars.extras.trashEmpty')} data-testid="calendar-trash-empty" />;
  return (
    <div className="overflow-x-auto">
      <Table aria-label={t('calendars.extras.trash')}>
        <TableHeader>
          <tr>
            <TableHead>{t('calendars.settings.name')}</TableHead>
            <TableHead>{t('calendars.extras.deletedOn')}</TableHead>
            <TableHead className="w-28">
              <span className="sr-only">{t('calendars.extras.actions')}</span>
            </TableHead>
          </tr>
        </TableHeader>
        <TableBody>
          {query.data.calendars.map((cal) => (
            <TableRow key={cal.id} data-testid="calendar-trash-row" data-name={cal.name}>
              <TableCell className="text-body-medium">{cal.name}</TableCell>
              <TableCell>{cal.deletedAt ? format.dateTime(new Date(cal.deletedAt)) : null}</TableCell>
              <TableCell className="text-end">
                <Button size="sm" onClick={() => restore(cal)} data-testid="calendar-restore">
                  {t('calendars.extras.restore')}
                </Button>
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </div>
  );
}

export function GroupsList({ calendars, creating, onClosed }: { calendars: readonly CalendarRow[]; creating: boolean; onClosed: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const { refused } = useSettingsAccess();
  const copy = useCopy();
  const query = useToolQuery('calendars.groups.list', {});
  const [editing, setEditing] = useState<CalendarGroup | null>(null);
  const nameOf = (id: string) => calendars.find((c) => c.id === id)?.name ?? null;
  const turn = (g: CalendarGroup, active: boolean) =>
    void change({ tool: 'calendars.groups.update', input: { id: g.id, active }, manage: true, done: () => t(active ? 'calendars.extras.groupOn' : 'calendars.extras.groupOff', { name: g.name }), refresh: REFRESH });
  return (
    <>
      {query.error ? <ReadError error={query.error} onRetry={() => void query.refresh()} /> : null}
      {!query.data && !query.error ? <Skeleton className="h-24 w-full" /> : null}
      {query.data?.groups.length === 0 ? <EmptyState icon={Users} title={t('calendars.extras.noGroups')} /> : null}
      {query.data && query.data.groups.length > 0 ? (
        <div className="overflow-x-auto">
          <Table aria-label={t('calendars.extras.groups')}>
            <TableHeader>
              <tr>
                <TableHead>{t('calendars.extras.name')}</TableHead>
                <TableHead>{t('calendars.extras.calendars')}</TableHead>
                <TableHead>{t('calendars.settings.link')}</TableHead>
                <TableHead className="w-20">{t('calendars.extras.on')}</TableHead>
              </tr>
            </TableHeader>
            <TableBody>
              {query.data.groups.map((g) => (
                <TableRow key={g.id} data-testid="calendar-group-row" data-name={g.name}>
                  <TableCell>
                    <button type="button" className="text-body-medium text-text hover:underline" onClick={() => setEditing(g)}>
                      {g.name}
                    </button>
                  </TableCell>
                  <TableCell className="text-text-secondary">
                    {g.calendarIds
                      .map(nameOf)
                      .filter((n): n is string => n !== null)
                      .join(', ')}
                  </TableCell>
                  <TableCell>
                    <span className="flex items-center gap-1">
                      <a href={pageUrl(g.link)} target="_blank" rel="noreferrer" className="font-mono text-mono-small text-text-accent hover:underline">
                        {pagePath(g.link)}
                      </a>
                      <Button size="icon-sm" variant="ghost" aria-label={t('calendars.extras.copy')} onClick={() => copy(pageUrl(g.link))}>
                        <Icon icon={Copy} size="sm" />
                      </Button>
                    </span>
                  </TableCell>
                  <TableCell>
                    <Switch checked={g.active} disabled={refused !== null} onCheckedChange={(v) => turn(g, v)} aria-label={t('calendars.extras.groupActive', { name: g.name })} data-testid="calendar-group-active" />
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      ) : null}
      <GroupDialog open={creating} group={null} calendars={calendars} onClose={onClosed} />
      <GroupDialog open={editing !== null} group={editing} calendars={calendars} onClose={() => setEditing(null)} />
    </>
  );
}

function GroupDialog({ open, group, calendars, onClose }: { open: boolean; group: CalendarGroup | null; calendars: readonly CalendarRow[]; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [seen, setSeen] = useState<string | null>(null);
  const [name, setName] = useState('');
  const [ids, setIds] = useState<string[]>([]);
  const [error, setError] = useState<ToolCallError | null>(null);
  const stamp = open ? (group?.id ?? 'new') : null;
  if (stamp !== seen) {
    setSeen(stamp);
    setName(group?.name ?? '');
    setIds(group?.calendarIds ?? []);
    setError(null);
  }
  const save = async () => {
    setError(null);
    const result = await change({
      tool: group ? 'calendars.groups.update' : 'calendars.groups.create',
      input: group ? { id: group.id, name: name.trim(), calendarIds: ids } : { name: name.trim(), calendarIds: ids },
      manage: true,
      done: (g) => t(group ? 'calendars.extras.groupSaved' : 'calendars.extras.groupMade', { name: g.name }),
      refresh: REFRESH,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    if (result.ok) onClose();
  };
  return (
    <FormDialog
      open={open}
      title={group ? t('calendars.extras.editGroup', { name: group.name }) : t('calendars.extras.newGroup')}
      onClose={onClose}
      onSubmit={() => void save()}
      error={error}
      ready={name.trim() !== '' && ids.length > 0}
      submit={group ? t('calendars.extras.save') : t('calendars.extras.createGroup')}
      testId="calendar-group-dialog"
    >
      <FieldRow label={t('calendars.extras.name')} htmlFor="group-name">
        <Input id="group-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} data-testid="group-name" />
      </FieldRow>
      <fieldset className="flex flex-col gap-1">
        <legend className="pb-1 text-small text-text-muted">{t('calendars.extras.calendars')}</legend>
        {calendars.map((c) => (
          <div key={c.id} className="flex items-center gap-2">
            <Checkbox id={`group-cal-${c.id}`} checked={ids.includes(c.id)} onCheckedChange={(v) => setIds(v === true ? [...ids, c.id] : ids.filter((x) => x !== c.id))} />
            <Label htmlFor={`group-cal-${c.id}`}>{c.name}</Label>
          </div>
        ))}
      </fieldset>
    </FormDialog>
  );
}

export function ResourcesList({ creating, onNew, onClosed }: { creating: boolean; onNew: () => void; onClosed: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const { refused } = useSettingsAccess();
  const query = useToolQuery('calendars.resources.list', {});
  const [editing, setEditing] = useState<Resource | null>(null);
  const remove = (r: Resource) => void change({ tool: 'calendars.resources.delete', input: { id: r.id }, manage: true, done: () => t('calendars.extras.resourceDeleted', { name: r.name }), refresh: REFRESH });
  const days = (r: Resource) => r.hours.weekly.map((w) => t(`calendars.dayShort.${w.day}` as MessageKey)).join(' ');
  return (
    <>
      {query.error ? <ReadError error={query.error} onRetry={() => void query.refresh()} /> : null}
      {!query.data && !query.error ? <Skeleton className="h-24 w-full" /> : null}
      {query.data?.resources.length === 0 ? <EmptyState icon={Armchair} title={t('calendars.extras.noResources')} description={t('calendars.extras.resourcesAre')} action={refused === null ? <Button onClick={onNew} data-testid="resources-empty-create">{t('calendars.extras.newResource')}</Button> : null} /> : null}
      {query.data && query.data.resources.length > 0 ? (
        <div className="overflow-x-auto">
          <Table aria-label={t('calendars.extras.resources')}>
            <TableHeader>
              <tr>
                <TableHead>{t('calendars.extras.name')}</TableHead>
                <TableHead>{t('calendars.extras.open')}</TableHead>
                <TableHead>{t('calendars.settings.timeZone')}</TableHead>
                <TableHead className="w-12">
                  <span className="sr-only">{t('calendars.extras.actions')}</span>
                </TableHead>
              </tr>
            </TableHeader>
            <TableBody>
              {query.data.resources.map((r) => (
                <TableRow key={r.id} data-testid="calendar-resource-row" data-name={r.name}>
                  <TableCell>
                    <button type="button" className="text-body-medium text-text hover:underline" onClick={() => setEditing(r)}>
                      {r.name}
                    </button>
                  </TableCell>
                  <TableCell className="text-text-secondary">{days(r)}</TableCell>
                  <TableCell className="text-text-secondary">{r.timeZone}</TableCell>
                  <TableCell className="text-end">
                    <Button size="icon-sm" variant="ghost" disabled={refused !== null} aria-label={t('calendars.extras.deleteResource', { name: r.name })} onClick={() => remove(r)} data-testid="calendar-resource-delete">
                      <Icon icon={Trash2} size="sm" />
                    </Button>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      ) : null}
      <ResourceDialog open={creating} resource={null} onClose={onClosed} />
      <ResourceDialog open={editing !== null} resource={editing} onClose={() => setEditing(null)} />
    </>
  );
}

function ResourceDialog({ open, resource, onClose }: { open: boolean; resource: Resource | null; onClose: () => void }) {
  const { t, prefs } = useApp();
  const { change } = useSettingsChange();
  const [seen, setSeen] = useState<string | null>(null);
  const [name, setName] = useState('');
  const business = useOpeningHours();
  const opening = business.hours ? { ...business.hours, exceptions: [] } : usualWeek(prefs.timeZone);
  const [hours, setHours] = useState<BusinessHours>(opening);
  const [error, setError] = useState<ToolCallError | null>(null);
  const stamp = open ? (resource?.id ?? 'new') : null;
  if (stamp !== seen) {
    setSeen(stamp);
    setName(resource?.name ?? '');
    setHours(resource?.hours ?? opening);
    setError(null);
  }
  const save = async () => {
    setError(null);
    const result = await change({
      tool: resource ? 'calendars.resources.update' : 'calendars.resources.create',
      input: resource ? { id: resource.id, name: name.trim(), hours } : { name: name.trim(), timeZone: hours.timeZone, hours },
      manage: true,
      done: (r) => t(resource ? 'calendars.extras.resourceSaved' : 'calendars.extras.resourceMade', { name: r.name }),
      refresh: REFRESH,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    if (result.ok) onClose();
  };
  return (
    <FormDialog
      open={open}
      title={resource ? t('calendars.extras.editResource', { name: resource.name }) : t('calendars.extras.newResource')}
      onClose={onClose}
      onSubmit={() => void save()}
      error={error}
      ready={name.trim() !== ''}
      submit={resource ? t('calendars.extras.save') : t('calendars.extras.createResource')}
      testId="calendar-resource-dialog"
    >
      <FieldRow label={t('calendars.extras.name')} htmlFor="resource-name">
        <Input id="resource-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} data-testid="resource-name" />
      </FieldRow>
      <span className="text-small text-text-muted">{t('calendars.extras.hoursIn', { zone: hours.timeZone })}</span>
      <WeeklyWindows hours={hours} onChange={setHours} schedule={name.trim() || t('calendars.extras.newResource')} idPrefix="resource-day" />
    </FormDialog>
  );
}

export type ResourceNeed = { pick?: 'all' | 'one-of'; resourceIds: string[] } | null;

export function ResourceNeedPicker({ value, onChange, error }: { value: ResourceNeed; onChange: (next: ResourceNeed) => void; error: string | null }) {
  const { t } = useApp();
  const query = useToolQuery('calendars.resources.list', {});
  const picker = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (error) picker.current?.focus();
  }, [error]);
  const toggle = (id: string, on: boolean) => {
    const resourceIds = on ? [...(value?.resourceIds ?? []), id] : (value?.resourceIds ?? []).filter((x) => x !== id);
    const pick = resourceIds.length > 1 ? (value && value.resourceIds.length > 1 ? value.pick : undefined) : 'all';
    onChange(resourceIds.length ? { ...(pick ? { pick } : {}), resourceIds } : null);
  };
  const resources = query.data?.resources ?? [];
  if (query.error) return <ReadError error={query.error} onRetry={() => void query.refresh()} />;
  if (query.data && resources.length === 0) return <p className="text-body text-text-muted">{t('calendars.extras.resourcesEmpty')}</p>;
  return (
    <fieldset className="flex flex-col gap-2" data-testid="calendar-resource-need">
      <legend className="sr-only">{t('calendars.extras.books')}</legend>
      {resources.map((r) => (
        <div key={r.id} className="flex items-center gap-2">
          <Checkbox id={`need-${r.id}`} checked={value?.resourceIds.includes(r.id) ?? false} onCheckedChange={(v) => toggle(r.id, v === true)} />
          <Label htmlFor={`need-${r.id}`}>{r.name}</Label>
        </div>
      ))}
      {value && value.resourceIds.length > 1 ? (
        <FieldRow label={t('calendars.extras.pick')} error={error}>
          <Select value={value.pick ?? ''} onValueChange={(v) => onChange({ ...value, pick: v as 'all' | 'one-of' })}>
            <SelectTrigger ref={picker} className="w-full sm:w-64" aria-label={t('calendars.extras.pick')} data-testid="calendar-resource-pick">
              <SelectValue placeholder={t('shared.questions.pick')} />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="one-of">{t('calendars.extras.pickOne')}</SelectItem>
              <SelectItem value="all">{t('calendars.extras.pickAll')}</SelectItem>
            </SelectContent>
          </Select>
        </FieldRow>
      ) : null}
    </fieldset>
  );
}

export const REMINDER_CHANNELS = ['email', 'sms', 'whatsapp'] as const;

export function useChannelName(): (channel: string) => string {
  const { t } = useApp();
  return (channel) => ((REMINDER_CHANNELS as readonly string[]).includes(channel) ? t(`calendars.extras.channel.${channel}` as MessageKey) : channel);
}

const ANY_ACCOUNT = 'any';

export interface MessageWords {
  channel: string;
  channelAccountId: string | null;
  body: string;
  templateId: string | null;
  variables: Record<string, string>;
}

export const wordsInput = (m: MessageWords) => ({
  channel: m.channel,
  body: m.templateId ? '' : m.body.trim(),
  ...(m.channelAccountId ? { channelAccountId: m.channelAccountId } : {}),
  ...(m.templateId ? { templateId: m.templateId, variables: m.variables } : {}),
});

export const NO_TEMPLATE = { templateId: null, variables: {} };

const FILLS = ['contact.first_name', 'booking.start', 'booking.calendar', 'booking.with', 'booking.resource', 'booking.location', 'booking.manageLink', 'booking.link', 'business.name', 'business.phone', 'business.address'] as const;
const OWN_WORDS = 'own';
const NAME = 'contact.first_name';
const NONE = 'none';

function BlankFill({ name, value, fills, linkLabel, nameFallback, onChange }: { name: string; value: string; fills: readonly string[]; linkLabel: MessageKey; nameFallback: string | null; onChange: (words: string) => void }) {
  const { t } = useApp();
  const [, filled, instead = ''] = /^\{\{([\w.]+)(?:\|([^{}|]*))?\}\}$/.exec(value) ?? [];
  const field = fills.find((f) => f === filled && (f === NAME || !instead));
  const named = (word: string) => onChange(word ? `{{${NAME}|${word}}}` : `{{${NAME}}}`);
  const [own, setOwn] = useState(value !== '' && !field);
  const label = t('calendars.extras.blank', { name: `{{${name}}}` });
  return (
    <div className="flex flex-wrap items-center gap-2">
      <span className="w-12 text-body text-text-muted">{`{{${name}}}`}</span>
      <Select
        value={own ? OWN_WORDS : (field ?? '')}
        onValueChange={(v) => {
          setOwn(v === OWN_WORDS);
          if (v === NAME) named(nameFallback ?? '');
          else onChange(v === OWN_WORDS ? '' : `{{${v}}}`);
        }}
      >
        <SelectTrigger className="w-full sm:w-56" aria-label={label} data-testid={`blank-${name}`}>
          <SelectValue placeholder={t('calendars.extras.blankChoose')} />
        </SelectTrigger>
        <SelectContent>
          {fills.map((f) => (
            <SelectItem key={f} value={f}>
              {t(f === 'link' ? linkLabel : (`calendars.extras.fill.${f}` as MessageKey))}
            </SelectItem>
          ))}
          <SelectItem value={OWN_WORDS}>{t('calendars.extras.fill.own')}</SelectItem>
        </SelectContent>
      </Select>
      {own ? <Input className="w-full sm:w-56" aria-label={t('calendars.extras.blankOwn', { name: `{{${name}}}` })} value={value} onChange={(e) => onChange(e.target.value)} data-testid={`blank-${name}-own`} /> : null}
      {field === NAME && !own ? (
        <label className="flex flex-wrap items-center gap-2 text-body text-text-muted">
          {t('calendars.extras.noName')}
          <Input className="w-full sm:w-40" value={instead} placeholder={nameFallback ?? undefined} onChange={(e) => named(e.target.value.replace(/[{}|]/g, ''))} data-testid={`blank-${name}-no-name`} />
        </label>
      ) : null}
      {field === NAME && !own && !nameFallback && !instead.trim() ? <p className="w-full text-small text-warning">{t('calendars.extras.noNameNeeded')}</p> : null}
    </div>
  );
}

export function MessageText({ value, onChange, label, testId }: { value: MessageWords; onChange: (next: Partial<MessageWords>) => void; label: string; testId: string }) {
  return (
    <>
      <TemplateChoice value={value} onChange={onChange} testId={testId} />
      {value.templateId === null ? <Textarea aria-label={label} value={value.body} onChange={(e) => onChange({ body: e.target.value })} data-testid={`${testId}-body`} /> : null}
    </>
  );
}

type Template = Omit<MessageWords, 'body'>;

export function TemplateChoice({ value, onChange, testId, fills = FILLS, linkLabel = 'calendars.extras.fill.link', id }: { value: Template; onChange: (next: Partial<Template>) => void; testId: string; fills?: readonly string[]; linkLabel?: MessageKey; id?: string }) {
  const { t } = useApp();
  const { subAccountId = '' } = useParams({ strict: false });
  const whatsapp = value.channel === 'whatsapp';
  const read = useToolQuery('whatsapp-templates.list', whatsapp ? { ...(value.channelAccountId ? { channelAccountId: value.channelAccountId } : {}), status: ['approved'] } : null);
  const templates = read.data?.templates ?? [];
  const chosen = templates.find((x) => x.id === value.templateId);
  const gone = read.data !== undefined && value.templateId !== null && !chosen;
  const pick = (id: string) => {
    const template = templates.find((x) => x.id === id);
    onChange(template ? { templateId: id, channelAccountId: template.channelAccountId, variables: Object.fromEntries(template.variables.map((v) => [v.name, ''])) } : NO_TEMPLATE);
  };
  return (
    <>
      {whatsapp && read.error ? <ReadError error={read.error} onRetry={() => void read.refresh()} /> : null}
      {whatsapp && read.data ? (
        <Select value={value.templateId ?? NONE} onValueChange={pick}>
          <SelectTrigger {...(id ? { id } : { 'aria-label': t('calendars.extras.template') })} className="w-full sm:w-96" data-testid={`${testId}-template`}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={NONE}>{t('calendars.extras.noTemplate')}</SelectItem>
            {gone && value.templateId ? <SelectItem value={value.templateId}>{t('calendars.extras.savedTemplate')}</SelectItem> : null}
            {templates.map((x) => (
              <SelectItem key={x.id} value={x.id}>
                {t('calendars.extras.templateIn', { name: x.name, language: x.language })}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      ) : null}
      {whatsapp && read.data && !chosen ? (
        <Notice
          tone="warning"
          title={t(gone ? 'calendars.extras.templateGone' : 'calendars.extras.templateNeeded')}
          data-testid={`${testId}-template-needed`}
          action={
            templates.length === 0 && subAccountId ? (
              <Button asChild size="sm" variant="secondary">
                <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: 'channels' }}>
                  {t('calendars.extras.makeTemplate')}
                </Link>
              </Button>
            ) : null
          }
        />
      ) : null}
      {chosen ? (
        <>
          <p className="whitespace-pre-wrap rounded-md bg-surface-subtle p-2 text-body text-text-secondary">{chosen.body}</p>
          {chosen.variables.map((v) => (
            <BlankFill key={`${chosen.id}-${v.name}`} name={v.name} value={value.variables[v.name] ?? ''} fills={fills} linkLabel={linkLabel} nameFallback={chosen.nameFallback} onChange={(words) => onChange({ variables: { ...value.variables, [v.name]: words } })} />
          ))}
        </>
      ) : null}
    </>
  );
}

export function AskToConfirm({ value, confirm, onChange, testId }: { value: MessageWords; confirm: boolean; onChange: (confirm: boolean) => void; testId: string }) {
  const { t } = useApp();
  const templates = useToolQuery('whatsapp-templates.list', value.templateId ? { ...(value.channelAccountId ? { channelAccountId: value.channelAccountId } : {}), status: ['approved'] } : null).data?.templates;
  const button = templates?.find((x) => x.id === value.templateId)?.buttons.find((b) => b.kind === 'reply')?.text;
  const how =
    value.channel === 'email' ? t('calendars.extras.confirm.email') : !value.templateId ? t('calendars.extras.confirm.text') : button ? t('calendars.extras.confirm.button', { button }) : templates ? t('calendars.extras.confirm.template') : null;
  return (
    <div className="flex flex-wrap items-center gap-2">
      <Switch id={`${testId}-confirm`} checked={confirm} onCheckedChange={onChange} data-testid={`${testId}-confirm`} />
      <Label htmlFor={`${testId}-confirm`}>{t('calendars.extras.confirm')}</Label>
      {confirm && how ? <span className="text-small text-text-muted">{how}</span> : null}
    </div>
  );
}

export function ChannelAccountPicker({ channel, value, onChange, label, testId }: { channel: string; value: string | null; onChange: (id: string | null) => void; label: string; testId?: string }) {
  const { t } = useApp();
  const accounts = useToolQuery('channel-accounts.list', channel === 'email' ? null : { channel });
  if (channel === 'email') return null;
  if (accounts.error) return <ReadError error={accounts.error} onRetry={() => void accounts.refresh()} />;
  if (!accounts.data) return null;
  const list = accounts.data.channelAccounts.filter((a) => channel !== 'sms' || (a.status === 'healthy' && a.abilities.includes('sms')));
  if (list.length === 0 && value === null && channel !== 'sms') return null;
  const unavailable = value !== null && !list.some((a) => a.id === value);
  return (
    <>
      <Select disabled={list.length === 0 && value === null} value={value ?? ANY_ACCOUNT} onValueChange={(v) => onChange(v === ANY_ACCOUNT ? null : v)}>
        <SelectTrigger className="w-full sm:w-56" aria-label={label} {...(testId ? { 'data-testid': testId } : {})}>
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value={ANY_ACCOUNT}>{t('calendars.extras.anyAccount')}</SelectItem>
          {unavailable ? <SelectItem value={value}>{t('calendars.extras.savedAccount')}</SelectItem> : null}
          {list.map((a) => (
            <SelectItem key={a.id} value={a.id}>
              {a.address ? t('calendars.extras.accountAt', { name: a.displayName ?? a.name, address: displayPhone(a.address) }) : (a.displayName ?? a.name)}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
      {channel === 'sms' && (list.length === 0 || unavailable) ? (
        <div className="w-full" role="alert">
          <Notice tone="warning" title={t(list.length === 0 ? 'calendars.extras.noSmsAccount' : 'calendars.extras.unavailableSmsAccount')} />
        </div>
      ) : null}
    </>
  );
}
