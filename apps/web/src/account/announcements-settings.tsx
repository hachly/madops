// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Checkbox, EmptyState, FieldRow, Icon, Input, Menu, MenuContent, MenuItem, MenuTrigger, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Tabs, TabsList, TabsTrigger, Textarea, fold } from '@mados/ui';
import { Megaphone, MoreHorizontal, Plus } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { useBoot } from '../api/boot.ts';
import type { ToolInput, ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { fromZonedInput, toZonedInput } from '../i18n/format.ts';
import type { MessageKey } from '../i18n/translator.ts';
import { Pager, useCursorPages } from '../money/payments/list-parts.tsx';
import { ReadOnlyNotice, SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { AnnouncementButton } from './announcement-banners.tsx';
import { FormDialog, Loaded } from './parts.tsx';

type Announcement = ToolOutput<'announcements.list'>['announcements'][number];
type Priority = Announcement['priority'];
type Frequency = Announcement['frequency'];
type RoleRef = NonNullable<Announcement['audience']['roles']>[number];

const PRIORITIES: readonly Priority[] = ['critical', 'warning', 'general'];
const FREQUENCIES: readonly Frequency[] = ['once', 'daily', 'always'];
const FILTERS = ['all', ...PRIORITIES] as const;
type Filter = (typeof FILTERS)[number];
const BODY_MAX = 150;
const READS = ['announcements.list', 'announcements.get', 'announcements.feed'] as const;
const TONES = { critical: 'danger', warning: 'warning', general: 'info' } as const;
const BADGE_TONES = { critical: 'danger', warning: 'warning', general: 'neutral' } as const;

const priorityText = (p: Priority) => `announcements.priority.${p}` as MessageKey;
const frequencyText = (f: Frequency) => `announcements.frequency.${f}` as MessageKey;
const stateText = (s: Announcement['state']) => `announcements.state.${s}` as MessageKey;
const roleKey = (ref: RoleRef) => ('builtIn' in ref ? `built-in:${ref.builtIn}` : ref.roleId);

interface Draft {
  body: string;
  priority: Priority;
  withButton: boolean;
  buttonText: string;
  buttonLink: string;
  accountStaff: boolean;
  subAccountUsers: boolean;
  everySubAccount: boolean;
  subAccountIds: ReadonlySet<string>;
  everyRole: boolean;
  roles: ReadonlyMap<string, RoleRef>;
  startNow: boolean;
  startAt: string;
  endNever: boolean;
  endAt: string;
  frequency: Frequency;
  publish: boolean;
}

const EMPTY: Draft = {
  body: '',
  priority: 'general',
  withButton: false,
  buttonText: '',
  buttonLink: '',
  accountStaff: true,
  subAccountUsers: true,
  everySubAccount: true,
  subAccountIds: new Set(),
  everyRole: true,
  roles: new Map(),
  startNow: true,
  startAt: '',
  endNever: true,
  endAt: '',
  frequency: 'once',
  publish: false,
};

function draftOf(a: Announcement, timeZone: string): Draft {
  return {
    body: a.body,
    priority: a.priority,
    withButton: a.button !== null,
    buttonText: a.button?.text ?? '',
    buttonLink: a.button?.link ?? '',
    accountStaff: a.audience.accountStaff,
    subAccountUsers: a.audience.subAccountUsers,
    everySubAccount: a.audience.subAccountIds === null,
    subAccountIds: new Set(a.audience.subAccountIds ?? []),
    everyRole: a.audience.roles === null,
    roles: new Map((a.audience.roles ?? []).map((r) => [roleKey(r), r])),
    startNow: a.startAt === null,
    startAt: a.startAt === null ? '' : toZonedInput(a.startAt, timeZone),
    endNever: a.endAt === null,
    endAt: a.endAt === null ? '' : toZonedInput(a.endAt, timeZone),
    frequency: a.frequency,
    publish: a.status === 'published',
  };
}

export function AnnouncementsSection() {
  const { t, prefs } = useApp();
  const [filter, setFilter] = useState<Filter>('all');
  const [search, setSearch] = useState('');
  const list = useToolQuery('announcements.list', { ...(filter === 'all' ? {} : { priority: filter }), ...(search.trim() ? { search: search.trim() } : {}) });
  const boot = useBoot();
  const { change } = useSettingsChange();
  const [editing, setEditing] = useState<Announcement | 'new' | null>(null);
  const [draft, setDraft] = useState<Draft>(EMPTY);
  const [original, setOriginal] = useState<Draft>(EMPTY);
  const [clientFilter, setClientFilter] = useState('');

  const roles = useToolQuery('roles.list', editing !== null && !draft.everyRole ? {} : null);
  const directory = boot.data?.may.includes('clients.list') ? boot.data.session.subAccounts : undefined;
  const pages = useCursorPages(JSON.stringify([editing === 'new' ? 'new' : editing?.id, clientFilter]));
  const offset = Number(pages.cursor ?? 0);
  const query = fold(clientFilter.trim());
  const matches = editing !== null && draft.subAccountUsers && !draft.everySubAccount ? (directory ?? []).filter((c) => !query || fold(c.name).includes(query)) : [];
  const pageSize = 50;
  const roleRefs = (roles.data?.roles ?? []).map((r) => ({ name: r.name, ref: (r.builtIn !== null ? { builtIn: r.builtIn } : { roleId: r.id }) satisfies RoleRef }));
  const set = (patch: Partial<Draft>) => setDraft((was) => ({ ...was, ...patch }));

  const open = (target: Announcement | 'new') => {
    const opened = target === 'new' ? EMPTY : draftOf(target, prefs.timeZone);
    setDraft(opened);
    setOriginal(opened);
    setClientFilter('');
    setEditing(target);
  };

  const audienceInput = (): ToolInput<'announcements.create'>['audience'] => {
    const liveIds = directory && new Set(directory.map((c) => c.id));
    return {
      accountStaff: draft.accountStaff,
      subAccountUsers: draft.subAccountUsers,
      subAccountIds: !draft.subAccountUsers || draft.everySubAccount ? null : [...draft.subAccountIds].filter((id) => !liveIds || liveIds.has(id)),
      roles: draft.everyRole ? null : [...draft.roles.values()],
    };
  };
  const changes = (): Omit<ToolInput<'announcements.update'>, 'id'> => {
    const all = content();
    const o = original;
    const out: Omit<ToolInput<'announcements.update'>, 'id'> = {};
    if (draft.body.trim() !== o.body.trim()) out.body = all.body;
    if (draft.priority !== o.priority) out.priority = all.priority;
    if (draft.withButton !== o.withButton || (draft.withButton && (draft.buttonText.trim() !== o.buttonText.trim() || draft.buttonLink.trim() !== o.buttonLink.trim()))) out.button = all.button;
    const sameSet = (a: ReadonlySet<string>, b: ReadonlySet<string>) => a.size === b.size && [...a].every((x) => b.has(x));
    const sameRoles = sameSet(new Set(draft.roles.keys()), new Set(o.roles.keys()));
    if (
      draft.accountStaff !== o.accountStaff ||
      draft.subAccountUsers !== o.subAccountUsers ||
      draft.everySubAccount !== o.everySubAccount ||
      !sameSet(draft.subAccountIds, o.subAccountIds) ||
      draft.everyRole !== o.everyRole ||
      !sameRoles
    )
      out.audience = all.audience;
    if (draft.startNow !== o.startNow || (!draft.startNow && draft.startAt !== o.startAt)) out.startAt = all.startAt;
    if (draft.endNever !== o.endNever || (!draft.endNever && draft.endAt !== o.endAt)) out.endAt = all.endAt;
    if (draft.frequency !== o.frequency) out.frequency = all.frequency;
    return out;
  };
  const content = () => ({
    body: draft.body.trim(),
    priority: draft.priority,
    button: draft.withButton ? { text: draft.buttonText.trim(), link: draft.buttonLink.trim() } : null,
    audience: audienceInput(),
    startAt: draft.startNow ? null : fromZonedInput(draft.startAt, prefs.timeZone),
    endAt: draft.endNever ? null : fromZonedInput(draft.endAt, prefs.timeZone),
    frequency: draft.frequency,
  });

  const toggle = (a: Announcement, on: boolean) =>
    void change({
      tool: on ? 'announcements.publish' : 'announcements.unpublish',
      input: { id: a.id },
      refresh: READS,
      done: () => t(on ? 'announcements.published' : 'announcements.unpublished'),
    });

  const row = (a: Announcement) => (
    <TableRow key={a.id} data-announcement-row={a.id}>
      <TableCell>
        <div className="flex min-w-0 flex-col gap-0.5">
          <span className="truncate text-body text-text">{a.body}</span>
          <span className="text-small text-text-muted">{t(stateText(a.state))}</span>
        </div>
      </TableCell>
      <TableCell>
        <Badge tone={BADGE_TONES[a.priority]}>{t(priorityText(a.priority))}</Badge>
      </TableCell>
      <TableCell>{t(frequencyText(a.frequency))}</TableCell>
      <TableCell>
        <Switch checked={a.status === 'published'} onCheckedChange={(on) => toggle(a, on)} aria-label={t('announcements.publishSwitch', { text: a.body })} data-testid={`announcement-status-${a.id}`} />
      </TableCell>
      <TableCell>
        <div className="flex items-center justify-end gap-1">
          <Button size="sm" onClick={() => open(a)} data-testid={`announcement-edit-${a.id}`}>
            {t('announcements.edit')}
          </Button>
          <Menu>
            <MenuTrigger asChild>
              <Button variant="ghost" size="icon-sm" aria-label={t('announcements.options')}>
                <Icon icon={MoreHorizontal} size="sm" />
              </Button>
            </MenuTrigger>
            <MenuContent>
              <MenuItem className="text-danger" onSelect={() => void change({ tool: 'announcements.delete', input: { id: a.id }, refresh: READS, done: () => t('announcements.deleted') })}>
                {t('announcements.delete')}
              </MenuItem>
            </MenuContent>
          </Menu>
        </div>
      </TableCell>
    </TableRow>
  );

  const choice = <V extends string>(id: string, value: V, values: readonly V[], label: (v: V) => string, onChange: (v: V) => void) => (
    <Select value={value} onValueChange={(next) => onChange(values.find((v) => v === next) ?? value)}>
      <SelectTrigger id={id}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {values.map((v) => (
          <SelectItem key={v} value={v}>
            {label(v)}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );

  const preview = draft.body.trim() ? (
    <Notice
      tone={TONES[draft.priority]}
      title={draft.body.trim()}
      data-testid="announcement-preview"
      {...(draft.withButton && draft.buttonText.trim() && draft.buttonLink.trim()
        ? { action: <AnnouncementButton button={{ text: draft.buttonText.trim(), link: draft.buttonLink.trim(), opens: draft.buttonLink.trim().startsWith('/') ? 'inside' : 'outside' }} subAccountId={null} /> }
        : {})}
    />
  ) : null;

  return (
    <div className="flex flex-col gap-4" data-testid="announcements-settings">
      <SectionHeader
        title={t('settings.section.announcements')}
        actions={
          <Button variant="primary" onClick={() => open('new')} data-testid="announcement-new">
            <Icon icon={Plus} size="sm" />
            {t('announcements.new')}
          </Button>
        }
      />
      <ReadOnlyNotice />
      <div className="flex flex-col gap-2 md:flex-row md:items-end md:justify-between">
        <Tabs value={filter} onValueChange={(v) => setFilter(FILTERS.find((f) => f === v) ?? 'all')}>
          <TabsList aria-label={t('announcements.filter')}>
            {FILTERS.map((f) => (
              <TabsTrigger key={f} value={f} data-testid={`announcement-filter-${f}`}>
                {f === 'all' ? t('announcements.filter.all') : t(priorityText(f))}
              </TabsTrigger>
            ))}
          </TabsList>
        </Tabs>
        <Input value={search} onChange={(e) => setSearch(e.target.value)} placeholder={t('announcements.search')} aria-label={t('announcements.search')} className="md:max-w-64" data-testid="announcement-search" />
      </div>
      <Loaded query={list}>
        {(data) =>
          data.announcements.length === 0 ? (
            <EmptyState icon={Megaphone} title={t('announcements.empty')} />
          ) : (
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>{t('announcements.column.text')}</TableHead>
                  <TableHead>{t('announcements.column.priority')}</TableHead>
                  <TableHead>{t('announcements.column.frequency')}</TableHead>
                  <TableHead>{t('announcements.column.published')}</TableHead>
                  <TableHead>
                    <span className="sr-only">{t('announcements.options')}</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>{data.announcements.map(row)}</TableBody>
            </Table>
          )
        }
      </Loaded>
      <FormDialog
        open={editing !== null}
        onClose={() => setEditing(null)}
        title={editing === 'new' ? t('announcements.new') : t('announcements.edit')}
        submit={t('announcements.save')}
        disabled={draft.body.trim() === '' || (!draft.startNow && draft.startAt === '') || (!draft.endNever && draft.endAt === '')}
        fields={['body', 'priority', 'button', 'audience', 'startAt', 'endAt', 'frequency']}
        testId="announcement-editor"
        wide
        onSubmit={async () => {
          if (editing === null) return null;
          const result =
            editing === 'new'
              ? await change({ tool: 'announcements.create', input: { ...content(), publish: draft.publish }, refresh: READS, done: () => t('announcements.created') })
              : await change({ tool: 'announcements.update', input: { id: editing.id, ...changes() }, refresh: READS, done: () => t('announcements.saved') });
          return result.ok ? null : result.error;
        }}
      >
        {(error) => (
          <div className="flex flex-col gap-4">
            <FieldRow label={t('announcements.field.body')} htmlFor="announcement-body" error={error?.fieldMessage('body')}>
              <Textarea id="announcement-body" value={draft.body} maxLength={BODY_MAX} onChange={(e) => set({ body: e.target.value })} data-testid="announcement-body" />
              <p className="text-small text-text-muted">{t('announcements.field.bodyCount', { used: draft.body.length, max: BODY_MAX })}</p>
            </FieldRow>
            <FieldRow label={t('announcements.field.priority')} htmlFor="announcement-priority" error={error?.fieldMessage('priority')}>
              {choice('announcement-priority', draft.priority, PRIORITIES, (p) => t(priorityText(p)), (priority) => set({ priority }))}
            </FieldRow>
            <FieldRow label={t('announcements.field.button')} htmlFor="announcement-with-button" error={error?.fieldMessage('button')}>
              <label className="flex items-center gap-2 text-body text-text">
                <Checkbox id="announcement-with-button" checked={draft.withButton} onCheckedChange={(on) => set({ withButton: on === true })} data-testid="announcement-with-button" />
                {t('announcements.field.withButton')}
              </label>
              {draft.withButton ? (
                <div className="flex flex-col gap-2">
                  <Input value={draft.buttonText} maxLength={30} onChange={(e) => set({ buttonText: e.target.value })} placeholder={t('announcements.field.buttonText')} aria-label={t('announcements.field.buttonText')} data-testid="announcement-button-text" />
                  <Input value={draft.buttonLink} onChange={(e) => set({ buttonLink: e.target.value })} placeholder={t('announcements.field.buttonLink')} aria-label={t('announcements.field.buttonLink')} data-testid="announcement-button-link" />
                  <p className="text-small text-text-muted">{t('announcements.field.buttonLinkHint')}</p>
                </div>
              ) : null}
            </FieldRow>
            <FieldRow label={t('announcements.field.audience')} htmlFor="announcement-account-staff" error={error?.fieldMessage('audience')}>
              <label className="flex items-center gap-2 text-body text-text">
                <Checkbox id="announcement-account-staff" checked={draft.accountStaff} onCheckedChange={(on) => set({ accountStaff: on === true })} data-testid="announcement-account-staff" />
                {t('announcements.audience.accountStaff')}
              </label>
              <label className="flex items-center gap-2 text-body text-text">
                <Checkbox checked={draft.subAccountUsers} onCheckedChange={(on) => set({ subAccountUsers: on === true })} data-testid="announcement-sub-account-users" />
                {t('announcements.audience.subAccountUsers')}
              </label>
              {draft.subAccountUsers ? (
                <div className="flex flex-col gap-2">
                  {choice('announcement-sub-accounts', draft.everySubAccount ? 'every' : 'chosen', ['every', 'chosen'] as const, (v) => t(v === 'every' ? 'announcements.audience.everySubAccount' : 'announcements.audience.chosenSubAccounts'), (v) => set({ everySubAccount: v === 'every' }))}
                  {draft.everySubAccount ? null : (
                    <>
                      <Input value={clientFilter} onChange={(e) => setClientFilter(e.target.value)} placeholder={t('announcements.audience.find')} aria-label={t('announcements.audience.find')} />
                      <div className="flex max-h-60 flex-col overflow-y-auto rounded-md border border-border">
                        {matches.slice(offset, offset + pageSize).map((c) => (
                            <label key={c.id} className="flex items-center gap-2 border-b border-border px-3 py-2 text-body text-text last:border-b-0">
                              <Checkbox
                                checked={draft.subAccountIds.has(c.id)}
                                onCheckedChange={(on) => {
                                  const next = new Set(draft.subAccountIds);
                                  if (on === true) next.add(c.id);
                                  else next.delete(c.id);
                                  set({ subAccountIds: next });
                                }}
                                data-testid={`announcement-client-${c.id}`}
                              />
                              <span className="min-w-0 flex-1 truncate">{c.name}</span>
                            </label>
                          ))}
                      </div>
                      <Pager page={pages.page} nextCursor={offset + pageSize < matches.length ? String(offset + pageSize) : null} onNext={pages.next} onPrevious={pages.previous} testId="announcement-clients-pages" />
                    </>
                  )}
                </div>
              ) : null}
              {choice('announcement-roles', draft.everyRole ? 'every' : 'chosen', ['every', 'chosen'] as const, (v) => t(v === 'every' ? 'announcements.audience.everyRole' : 'announcements.audience.chosenRoles'), (v) => set({ everyRole: v === 'every' }))}
              {draft.everyRole ? null : (
                <div className="flex flex-col rounded-md border border-border">
                  {roleRefs.map(({ name, ref }) => (
                    <label key={roleKey(ref)} className="flex items-center gap-2 border-b border-border px-3 py-2 text-body text-text last:border-b-0">
                      <Checkbox
                        checked={draft.roles.has(roleKey(ref))}
                        onCheckedChange={(on) => {
                          const next = new Map(draft.roles);
                          if (on === true) next.set(roleKey(ref), ref);
                          else next.delete(roleKey(ref));
                          set({ roles: next });
                        }}
                        data-testid={`announcement-role-${roleKey(ref)}`}
                      />
                      <span className="min-w-0 flex-1 truncate">{name}</span>
                    </label>
                  ))}
                </div>
              )}
            </FieldRow>
            <FieldRow label={t('announcements.field.start')} htmlFor="announcement-start" error={error?.fieldMessage('startAt')}>
              {choice('announcement-start', draft.startNow ? 'now' : 'at', ['now', 'at'] as const, (v) => t(v === 'now' ? 'announcements.start.now' : 'announcements.start.at'), (v) => set({ startNow: v === 'now' }))}
              {draft.startNow ? null : <Input type="datetime-local" value={draft.startAt} onChange={(e) => set({ startAt: e.target.value })} aria-label={t('announcements.field.start')} data-testid="announcement-start-at" />}
            </FieldRow>
            <FieldRow label={t('announcements.field.end')} htmlFor="announcement-end" error={error?.fieldMessage('endAt')}>
              {choice('announcement-end', draft.endNever ? 'never' : 'at', ['never', 'at'] as const, (v) => t(v === 'never' ? 'announcements.end.never' : 'announcements.end.at'), (v) => set({ endNever: v === 'never' }))}
              {draft.endNever ? null : <Input type="datetime-local" value={draft.endAt} onChange={(e) => set({ endAt: e.target.value })} aria-label={t('announcements.field.end')} data-testid="announcement-end-at" />}
            </FieldRow>
            <FieldRow label={t('announcements.field.frequency')} htmlFor="announcement-frequency" error={error?.fieldMessage('frequency')}>
              {choice('announcement-frequency', draft.frequency, FREQUENCIES, (f) => t(frequencyText(f)), (frequency) => set({ frequency }))}
              <p className="text-small text-text-muted">{t(`announcements.frequency.${draft.frequency}.hint` as MessageKey)}</p>
            </FieldRow>
            {editing === 'new' ? (
              <label className="flex items-center gap-2 text-body text-text">
                <Switch checked={draft.publish} onCheckedChange={(publish) => set({ publish })} data-testid="announcement-publish" />
                {t('announcements.field.publish')}
              </label>
            ) : null}
            {preview ? (
              <FieldRow label={t('announcements.preview')} htmlFor="announcement-preview">
                {preview}
              </FieldRow>
            ) : null}
          </div>
        )}
      </FormDialog>
    </div>
  );
}
