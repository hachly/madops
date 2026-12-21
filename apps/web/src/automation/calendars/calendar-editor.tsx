// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { FieldType, FormField } from '@mados/shared/form-fields';
import { Badge, Button, Checkbox, EditorGroup, EditorPage, FieldRow, Icon, Input, Label, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Switch, Textarea, cn, type EditorSection } from '@mados/ui';
import { Link, useBlocker, useNavigate, useParams } from '@tanstack/react-router';
import { Ban, Bell, CalendarSync, ClipboardList, Clock, Copy, CreditCard, ExternalLink, MapPin, Plus, Settings2, SlidersHorizontal, Trash2, Users } from 'lucide-react';
import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { track } from '../../api/analytics.ts';
import { useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import { useBootSession } from '../../api/boot.ts';
import type { ToolInput, ToolName, ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { WalletSendNotice } from '../../conversations/not-sent.tsx';
import { ModulePage } from '../../pages/module-page.tsx';
import { ReadError, ReadOnlyNotice, useSettingsChange } from '../../settings/access.tsx';
import { MoneyInput } from '../../shared/money-input.tsx';
import { PeoplePicker, PersonPicker } from '../../shared/people.tsx';
import { QuestionsEditor } from '../../shared/questions/questions-editor.tsx';
import { CustomLinkField, bookingLink, customSlugInput } from './custom-link.tsx';
import { ChannelAccountPicker, REMINDER_CHANNELS, ResourceNeedPicker, useChannelName } from './extras.tsx';
import { DateOverrides, WeeklyWindows, ZonePicker } from './hours-editor.tsx';
import { REFRESH, officeHours, pageUrl } from './parts.tsx';
import { HoursNarrowed } from './hours-narrowed.tsx';
import { providerName } from './sync.tsx';
import { useCopy } from './share-dialog.tsx';
import type { BusinessHours } from './types.ts';
import { paymentAccountNames } from '../../shared/payment-account-name.ts';

type Cal = ToolOutput<'calendars.get'>;

const SECTION_IDS = ['basics', 'team', 'location', 'availability', 'rules', 'form', 'payments', 'notifications', 'sync'] as const;
type SectionId = (typeof SECTION_IDS)[number];

interface Registry {
  report: (id: SectionId, dirty: boolean, save: () => Promise<boolean>) => void;
}
const EditorContext = createContext<Registry | null>(null);

function useDraft<T>(saved: T) {
  const [draft, setDraft] = useState<T | null>(null);
  const [kept, setKept] = useState<{ text: string; before: string } | null>(null);
  const savedText = JSON.stringify(saved);
  const draftText = draft === null ? null : JSON.stringify(draft);
  if (kept !== null && savedText !== kept.before) {
    setKept(null);
    if (draftText === kept.text) setDraft(null);
  }
  const dirty = draftText !== null && draftText !== savedText && draftText !== kept?.text;
  const latest = useRef({ draft, savedText });
  latest.current = { draft, savedText };
  const begin = useCallback(() => ({ value: latest.current.draft, before: latest.current.savedText }), []);
  const markSaved = useCallback((at: { value: T | null; before: string }) => {
    if (at.value !== null) setKept({ text: JSON.stringify(at.value), before: at.before });
  }, []);
  return { value: draft ?? saved, set: setDraft, dirty, begin, committed: markSaved };
}

function useSection<T>(id: SectionId, saved: T, write: (draft: T) => Promise<boolean>) {
  const registry = useContext(EditorContext);
  const { value, set, dirty, begin, committed } = useDraft(saved);
  const latest = useRef({ value, write });
  latest.current = { value, write };
  const save = useCallback(async () => {
    const at = begin();
    const ok = await latest.current.write(latest.current.value);
    if (ok) committed(at);
    return ok;
  }, [begin, committed]);
  useLayoutEffect(() => registry?.report(id, dirty, save), [registry, id, dirty, save]);
  return { value, set, dirty };
}

function useSectionChange() {
  const { change } = useSettingsChange();
  const { t } = useApp();
  const [error, setError] = useState<ToolCallError | null>(null);
  const run = async <N extends ToolName>(tool: N, input: ToolInput<N>, name: string): Promise<boolean> => {
    setError(null);
    const result = await change({
      tool,
      input,
      manage: true,
      done: () => t('calendars.settings.saved', { name }),
      refresh: [...REFRESH, 'calendars.pages.get'],
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    return result.ok;
  };
  return { error, run };
}

function Refused({ error, fields = [] }: { error: ToolCallError | null; fields?: readonly string[] }) {
  const { t } = useApp();
  const message = error ? (fields.length ? error.beyond(...fields) : error.message) : null;
  return message ? <Notice tone="danger" title={t('settings.refusedTitle')} description={message} className="mt-4" /> : null;
}

export function CalendarEditorScreen() {
  const api = useOptionalApi();
  const { calendarId } = useParams({ strict: false });
  if (!api || !calendarId) return <ModulePage module="calendars" />;
  return (
    <div className="px-4 pb-8 md:px-6" data-testid="calendar-editor">
      <CalendarEditor id={calendarId} />
    </div>
  );
}

function CalendarEditor({ id }: { id: string }) {
  const { t } = useApp();
  const navigate = useNavigate();
  const { subAccountId } = useParams({ strict: false });
  const query = useToolQuery('calendars.get', { id });
  const [open, setOpen] = useState<SectionId>('basics');
  const [dirty, setDirty] = useState<Partial<Record<SectionId, boolean>>>({});
  const [busy, setBusy] = useState(false);
  const saves = useRef(new Map<SectionId, () => Promise<boolean>>());
  const dirtyNow = useRef(new Map<SectionId, boolean>());
  const registry = useMemo<Registry>(
    () => ({
      report: (section, isDirty, save) => {
        saves.current.set(section, save);
        dirtyNow.current.set(section, isDirty);
        setDirty((d) => (Boolean(d[section]) === isDirty ? d : { ...d, [section]: isDirty }));
      },
    }),
    [],
  );
  const changed = () => [...dirtyNow.current.values()].some(Boolean);
  const blocker = useBlocker({ shouldBlockFn: ({ current, next }) => changed() && current.pathname !== next.pathname, enableBeforeUnload: changed, withResolver: true });
  const back = () => {
    if (subAccountId) void navigate({ to: '/s/$subAccountId/calendars/settings', params: { subAccountId } });
  };
  const saveAll = async () => {
    setBusy(true);
    for (const section of SECTION_IDS) {
      const save = saves.current.get(section);
      if (!dirty[section] || !save) continue;
      if (!(await save())) {
        setOpen(section);
        break;
      }
    }
    setBusy(false);
  };
  if (query.error) return <ReadError error={query.error} onRetry={() => void query.refresh()} />;
  if (!query.data) return <Skeleton className="mt-4 h-96 w-full" />;
  const cal = query.data;
  const any = SECTION_IDS.some((s) => dirty[s]);
  const section = (sid: SectionId, icon: EditorSection['icon'], content: ReactNode): EditorSection => ({ id: sid, label: t(`calendars.editor.section.${sid}` as MessageKey), ...(icon ? { icon } : {}), unsaved: Boolean(dirty[sid]), content });
  return (
    <EditorContext.Provider value={registry}>
      <ReadOnlyNotice />
      <EditorPage
        banner={
          blocker.status === 'blocked' ? (
        <Notice
          tone="warning"
          title={t('calendars.editor.leaveTitle')}
          action={
            <div className="flex gap-2">
              <Button size="sm" variant="ghost" onClick={() => blocker.reset?.()} data-testid="editor-keep">
                {t('calendars.editor.keep')}
              </Button>
              <Button size="sm" variant="danger" onClick={() => blocker.proceed?.()} data-testid="editor-discard">
                {t('calendars.editor.discard')}
              </Button>
            </div>
          }
          data-testid="editor-leave"
        />
          ) : null
        }
        title={cal.name}
        titleExtra={!cal.active ? <Badge>{t('calendars.settings.off')}</Badge> : null}
        backLabel={t('calendars.editor.back')}
        onBack={back}
        actions={
          <Button variant="primary" disabled={!any || busy} onClick={() => void saveAll()} data-testid="calendar-editor-save">
            {t('calendars.editor.save')}
          </Button>
        }
        navLabel={t('calendars.editor.sections')}
        unsavedLabel={t('calendars.editor.unsaved')}
        value={open}
        onValueChange={(v) => setOpen(v as SectionId)}
        sections={[
          section('basics', Settings2, <Basics cal={cal} />),
          section('team', Users, <Team cal={cal} />),
          section('location', MapPin, <Location cal={cal} />),
          section('availability', Clock, <Availability cal={cal} />),
          section('rules', SlidersHorizontal, <Rules cal={cal} />),
          section('form', ClipboardList, <FormAndPage cal={cal} />),
          section('payments', CreditCard, <Payments cal={cal} />),
          section('notifications', Bell, <Notifications cal={cal} />),
          section('sync', CalendarSync, <Sync cal={cal} />),
        ]}
      />
    </EditorContext.Provider>
  );
}

const int = (raw: string, fallback = 0) => (raw.trim() === '' || !Number.isFinite(Number(raw)) ? fallback : Math.round(Number(raw)));

function NumberField({ id, label, value, onChange, error, min = 0, step = 1, suffix, bare = false }: { id: string; label: string; value: number; onChange: (n: number) => void; error?: string | null; min?: number; step?: number; suffix?: string; bare?: boolean }) {
  const input = (
    <div className="flex items-center gap-2">
      <Input id={id} type="number" min={min} step={step} className="w-32" value={value} onChange={(e) => onChange(int(e.target.value, min))} {...(bare ? { 'aria-label': label } : {})} />
      {suffix ? <span className="text-body text-text-muted">{suffix}</span> : null}
    </div>
  );
  if (!bare)
    return (
      <FieldRow label={label} htmlFor={id} error={error ?? null}>
        {input}
      </FieldRow>
    );
  return (
    <div className="flex flex-col gap-1">
      {input}
      {error ? (
        <p role="alert" className="text-small text-danger">
          {error}
        </p>
      ) : null}
    </div>
  );
}

function Basics({ cal }: { cal: Cal }) {
  const { t } = useApp();
  const { error, run } = useSectionChange();
  const saved = { name: cal.name, description: cal.description ?? '', color: cal.color ?? '', durationMinutes: cal.durationMinutes, extra: cal.durations.filter((d) => d !== cal.durationMinutes), active: cal.active, customSlug: cal.customSlug ?? '' };
  const { value, set } = useSection('basics', saved, (d) =>
    run('calendars.update', { id: cal.id, name: d.name.trim(), description: d.description.trim() || null, color: d.color.trim() || null, durationMinutes: d.durationMinutes, durations: d.extra, active: d.active, customSlug: customSlugInput(d.customSlug) }, d.name.trim()),
  );
  const [adding, setAdding] = useState('');
  const swatch = useMemo(() => colourHex(value.color), [value.color]);
  const add = () => {
    const n = int(adding, 0);
    if (n > 0 && n !== value.durationMinutes && !value.extra.includes(n)) set({ ...value, extra: [...value.extra, n].sort((a, b) => a - b) });
    setAdding('');
  };
  return (
    <div data-testid="calendar-details">
      <Refused error={error} fields={['name', 'description', 'color', 'durationMinutes', 'durations', 'customSlug']} />
      <EditorGroup title={t('calendars.editor.basics.name')}>
        <FieldRow label={t('calendars.settings.name')} htmlFor="cal-name" error={error?.fieldMessage('name') ?? null}>
          <Input id="cal-name" value={value.name} onChange={(e) => set({ ...value, name: e.target.value })} />
        </FieldRow>
        <FieldRow label={t('calendars.editor.basics.link')} htmlFor="cal-link">
          <LinkRow id="cal-link" url={pageUrl(bookingLink(cal))} testId="cal-link" />
        </FieldRow>
        {cal.customSlug ? (
          <FieldRow label={t('calendars.editor.basics.permanentLink')} htmlFor="cal-permanent-link">
            <LinkRow id="cal-permanent-link" url={pageUrl(cal.link)} testId="cal-permanent-link" />
          </FieldRow>
        ) : null}
        <CustomLinkField id="cal-custom-link" value={value.customSlug} onChange={(customSlug) => set({ ...value, customSlug })} error={error?.fieldMessage('customSlug') ?? null} />
      </EditorGroup>
      <EditorGroup title={t('calendars.editor.basics.about')}>
        <FieldRow label={t('calendars.editor.basics.description')} htmlFor="cal-description" error={error?.fieldMessage('description') ?? null}>
          <Textarea id="cal-description" rows={3} placeholder={t('calendars.editor.basics.descriptionPlaceholder')} value={value.description} onChange={(e) => set({ ...value, description: e.target.value })} data-testid="cal-description" />
        </FieldRow>
        <FieldRow label={t('calendars.editor.basics.color')} htmlFor="cal-color" error={error?.fieldMessage('color') ?? null}>
          <div className="flex items-center gap-2">
            <span className="relative size-control shrink-0">
              <input
                type="color"
                aria-label={t('calendars.editor.basics.color')}
                value={swatch ?? accentHex()}
                onChange={(e) => set({ ...value, color: e.target.value })}
                className={cn('size-control cursor-pointer rounded-md border border-border bg-surface', swatch === null && 'opacity-0')}
                data-testid="cal-color-pick"
              />
              {swatch === null ? (
                <span aria-hidden className="pointer-events-none absolute inset-0 flex items-center justify-center rounded-md border border-dashed border-border-strong bg-surface text-text-muted" data-testid="cal-color-none">
                  <Icon icon={Ban} size="sm" />
                </span>
              ) : null}
            </span>
            <Input id="cal-color" className="w-40 font-mono" placeholder={t('calendars.editor.basics.colorNone')} value={value.color} onChange={(e) => set({ ...value, color: e.target.value })} data-testid="cal-color" />
            {value.color ? (
              <Button size="sm" variant="ghost" onClick={() => set({ ...value, color: '' })}>
                {t('calendars.editor.basics.colorClear')}
              </Button>
            ) : null}
          </div>
        </FieldRow>
      </EditorGroup>
      <EditorGroup title={t('calendars.editor.basics.lengths')}>
        <NumberField id="cal-duration" bare label={t('calendars.settings.duration')} suffix={t('calendars.editor.unit.minutes')} value={value.durationMinutes} min={5} step={5} onChange={(durationMinutes) => set({ ...value, durationMinutes, extra: value.extra.filter((x) => x !== durationMinutes) })} error={error?.fieldMessage('durationMinutes') ?? null} />
        <div className="flex flex-col gap-2">
          <span className="text-body-medium text-text">{t('calendars.editor.basics.more')}</span>
          <ul className="flex flex-wrap gap-2" aria-label={t('calendars.editor.basics.more')}>
            {value.extra.map((m) => (
              <li key={m} className="flex items-center gap-1 rounded-md border border-border ps-2">
                <Mono>{t('calendars.minutes', { count: m })}</Mono>
                <Button size="icon-sm" variant="ghost" aria-label={t('calendars.editor.basics.removeLength', { count: m })} onClick={() => set({ ...value, extra: value.extra.filter((x) => x !== m) })}>
                  <Icon icon={Trash2} size="sm" />
                </Button>
              </li>
            ))}
          </ul>
          <div className="flex items-center gap-2">
            <Input type="number" min={5} step={5} className="w-32" aria-label={t('calendars.editor.basics.addLength')} value={adding} onChange={(e) => setAdding(e.target.value)} data-testid="cal-add-length" />
            <Button size="sm" variant="secondary" disabled={!(int(adding) > 0)} onClick={add}>
              <Icon icon={Plus} size="sm" />
              {t('calendars.editor.basics.addLength')}
            </Button>
          </div>
        </div>
      </EditorGroup>
      <EditorGroup title={t('calendars.settings.active')} aside={<Switch id="cal-active" checked={value.active} onCheckedChange={(active) => set({ ...value, active })} aria-label={t('calendars.settings.active')} />} />
    </div>
  );
}

const HEX = /^#[0-9a-fA-F]{6}$/;

function colourHex(value: string): string | null {
  const given = value.trim();
  if (HEX.test(given)) return given;
  if (given === '' || typeof CSS === 'undefined' || !CSS.supports('color', given)) return null;
  const paint = document.createElement('canvas').getContext('2d');
  if (!paint) return null;
  paint.fillStyle = given;
  return HEX.test(paint.fillStyle) ? paint.fillStyle : null;
}

function accentHex(): string {
  const accent = getComputedStyle(document.documentElement).getPropertyValue('--accent').trim();
  return HEX.test(accent) ? accent : '';
}

function LinkRow({ id, url, testId }: { id: string; url: string; testId: string }) {
  const { t } = useApp();
  const copy = useCopy();
  return (
    <div className="flex gap-2">
      <Input id={id} readOnly value={url} className="font-mono text-mono-small" data-testid={testId} />
      <Button size="icon" variant="secondary" aria-label={t('calendars.settings.copyLink')} onClick={() => copy(url)}>
        <Icon icon={Copy} size="sm" />
      </Button>
      <Button asChild size="icon" variant="secondary" aria-label={t('calendars.settings.openPage')}>
        <a href={url} target="_blank" rel="noreferrer">
          <Icon icon={ExternalLink} size="sm" />
        </a>
      </Button>
    </div>
  );
}

const MODES = ['one', 'round-robin', 'collective'] as const;

function Team({ cal }: { cal: Cal }) {
  const { t } = useApp();
  const { error, run } = useSectionChange();
  const saved = { assignment: cal.assignment, seats: cal.seats, resources: cal.resources };
  const { value, set } = useSection('team', saved, (d) => run('calendars.update', { id: cal.id, assignment: d.assignment, seats: d.seats, resources: d.resources }, cal.name));
  const a = value.assignment;
  const setMode = (mode: (typeof MODES)[number]) => set({ ...value, assignment: { ...a, mode, userIds: mode === 'one' ? a.userIds.slice(0, 1) : a.userIds } });
  return (
    <div data-testid="calendar-team">
      <Refused error={error} fields={['assignment', 'seats', 'resources']} />
      <EditorGroup title={t('calendars.editor.team.who')}>
        <FieldRow label={t('calendars.editor.team.mode')} htmlFor="cal-mode">
          <Select value={a.mode} onValueChange={(m) => setMode(m as (typeof MODES)[number])}>
            <SelectTrigger id="cal-mode" className="w-full sm:w-72" data-testid="cal-mode">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {MODES.map((m) => (
                <SelectItem key={m} value={m}>
                  {t(`calendars.editor.team.mode.${m}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </FieldRow>
        {a.mode === 'one' ? (
          <PersonPicker label={t('calendars.settings.teamMember')} value={a.userIds[0] ?? null} onChange={(id) => set({ ...value, assignment: { ...a, userIds: id ? [id] : [] } })} />
        ) : (
          <FieldRow label={t('calendars.settings.teamMembers')} error={error?.fieldMessage('assignment') ?? null}>
            <PeoplePicker label={t('calendars.settings.teamMembers')} value={a.userIds} onChange={(userIds) => set({ ...value, assignment: { ...a, userIds } })} />
          </FieldRow>
        )}
        {a.mode === 'round-robin' ? (
          <div className="flex items-center justify-between gap-4">
            <Label htmlFor="cal-booker-picks">{t('calendars.editor.team.bookerPicks')}</Label>
            <Switch id="cal-booker-picks" checked={a.bookerPicks} onCheckedChange={(bookerPicks) => set({ ...value, assignment: { ...a, bookerPicks } })} />
          </div>
        ) : null}
      </EditorGroup>
      <EditorGroup title={t('calendars.editor.team.seats')}>
        <NumberField id="cal-seats" bare label={t('calendars.editor.team.seatsLabel')} value={value.seats} min={1} onChange={(seats) => set({ ...value, seats })} error={error?.fieldMessage('seats') ?? null} />
      </EditorGroup>
      <EditorGroup title={t('calendars.extras.resources')}>
        <ResourceNeedPicker value={value.resources} onChange={(resources) => set({ ...value, resources })} />
      </EditorGroup>
    </div>
  );
}

type Place = Cal['locations'][number];
const ANY_PROVIDER = 'any';
const KINDS = ['address', 'phone', 'video'] as const;

function Location({ cal }: { cal: Cal }) {
  const { t } = useApp();
  const { error, run } = useSectionChange();
  const { value, set } = useSection('location', cal.locations, (d) =>
    run('calendars.update', { id: cal.id, locations: d.map((l) => (l.kind === 'address' ? { kind: l.kind, address: (l.address ?? '').trim() } : l.kind === 'video' && l.provider ? { kind: l.kind, provider: l.provider } : { kind: l.kind })) }, cal.name),
  );
  const connections = useToolQuery('calendars.connections.list', {});
  const videoProviders = (connections.data?.providers ?? []).filter((p) => p.kind === 'video').map((p) => p.name);
  const has = (k: Place['kind']) => value.find((l) => l.kind === k);
  const toggle = (k: Place['kind'], on: boolean) => set(on ? [...value, k === 'address' ? { kind: k, address: '' } : { kind: k }] : value.filter((l) => l.kind !== k));
  return (
    <div data-testid="calendar-location">
      <Refused error={error} />
      <EditorGroup title={t('calendars.editor.location.where')}>
        {KINDS.map((k) => {
          const place = has(k);
          return (
            <div key={k} className="flex flex-col gap-2">
              <div className="flex items-center gap-2">
                <Checkbox id={`loc-${k}`} checked={place !== undefined} onCheckedChange={(on) => toggle(k, on === true)} />
                <Label htmlFor={`loc-${k}`}>{t(`calendars.editor.location.kind.${k}` as MessageKey)}</Label>
              </div>
              {k === 'address' && place ? (
                <Input aria-label={t('calendars.editor.location.address')} placeholder={t('calendars.editor.location.addressPlaceholder')} value={place.address ?? ''} onChange={(e) => set(value.map((l) => (l === place ? { ...l, address: e.target.value } : l)))} data-testid="loc-address" />
              ) : null}
              {k === 'video' && place ? (
                <div className="flex flex-col gap-1.5 ps-6">
                  <Label htmlFor="loc-video-provider">{t('calendars.editor.location.provider')}</Label>
                  <Select value={place.provider ?? ANY_PROVIDER} onValueChange={(v) => set(value.map((l) => (l === place ? (v === ANY_PROVIDER ? { kind: l.kind } : { kind: l.kind, provider: v }) : l)))}>
                    <SelectTrigger id="loc-video-provider" className="w-full sm:w-72" data-testid="loc-video-provider">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value={ANY_PROVIDER}>{t('calendars.editor.location.anyProvider')}</SelectItem>
                      {[...videoProviders, ...(place.provider && !videoProviders.includes(place.provider) ? [place.provider] : [])].map((name) => (
                        <SelectItem key={name} value={name}>
                          {providerName(t, name)}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </div>
              ) : null}
            </div>
          );
        })}
      </EditorGroup>
    </div>
  );
}

function Availability({ cal }: { cal: Cal }) {
  const { t } = useApp();
  const { error, run } = useSectionChange();
  const saved = { timeZone: cal.timeZone, hours: cal.hours };
  const { value, set } = useSection('availability', saved, (d) => run('calendars.update', { id: cal.id, timeZone: d.timeZone, hours: d.hours }, cal.name));
  const custom = value.hours !== null;
  const hours: BusinessHours = value.hours ?? officeHours(value.timeZone);
  const setHours = (next: BusinessHours) => set({ ...value, hours: next });
  return (
    <div data-testid="availability">
      <Refused error={error} fields={['timeZone']} />
      <EditorGroup title={t('calendars.hours.zone')}>
        <ZonePicker id="cal-zone" value={value.timeZone} onChange={(timeZone) => set({ timeZone, hours: value.hours ? { ...value.hours, timeZone } : null })} label={t('calendars.hours.zone')} testId="cal-zone" />
        {error?.fieldMessage('timeZone') ? (
          <p role="alert" className="text-small text-danger">
            {error.fieldMessage('timeZone')}
          </p>
        ) : null}
      </EditorGroup>
      <EditorGroup
        title={t('calendars.settings.customHours')}
        aside={<Switch id="custom-hours" checked={custom} onCheckedChange={(on) => set({ ...value, hours: on ? officeHours(value.timeZone) : null })} aria-label={t('calendars.settings.customHours')} />}
      >
        {custom ? <WeeklyWindows hours={hours} onChange={setHours} schedule={t('calendars.hours.calendar', { name: cal.name })} idPrefix="cal-day" /> : null}
        <HoursNarrowed cal={cal} />
      </EditorGroup>
      {custom ? (
        <EditorGroup title={t('calendars.availability.overrides')}>
          <DateOverrides hours={hours} onChange={setHours} schedule={t('calendars.hours.calendar', { name: cal.name })} idPrefix="cal-date" />
        </EditorGroup>
      ) : null}
    </div>
  );
}

const RULE_WORDS = {
  slotIntervalMinutes: 'calendars.editor.rules.slotIntervalMinutes',
  noticeMinutes: 'calendars.editor.rules.noticeMinutes',
  windowDays: 'calendars.editor.rules.windowDays',
  bufferBeforeMinutes: 'calendars.editor.rules.bufferBeforeMinutes',
  bufferAfterMinutes: 'calendars.editor.rules.bufferAfterMinutes',
} as const satisfies Record<string, MessageKey>;

function Rules({ cal }: { cal: Cal }) {
  const { t } = useApp();
  const { error, run } = useSectionChange();
  const saved = { slotIntervalMinutes: cal.slotIntervalMinutes, noticeMinutes: cal.noticeMinutes, windowDays: cal.windowDays, bufferBeforeMinutes: cal.bufferBeforeMinutes, bufferAfterMinutes: cal.bufferAfterMinutes, selfServiceUntilHours: cal.selfServiceUntilHours, maxPerDay: cal.maxPerDay };
  const { value, set } = useSection('rules', saved, (d) => run('calendars.update', { id: cal.id, ...d }, cal.name));
  const field = (key: Exclude<keyof typeof saved, 'selfServiceUntilHours' | 'maxPerDay'>, suffix: MessageKey) => (
    <NumberField id={`rule-${key}`} label={t(RULE_WORDS[key])} value={value[key]} onChange={(n) => set({ ...value, [key]: n })} suffix={t(suffix)} error={error?.fieldMessage(key) ?? null} />
  );
  return (
    <div data-testid="calendar-rules">
      <Refused error={error} fields={Object.keys(saved)} />
      <EditorGroup title={t('calendars.editor.rules.slots')}>
        {field('slotIntervalMinutes', 'calendars.editor.unit.minutes')}
      </EditorGroup>
      <EditorGroup title={t('calendars.editor.rules.when')}>
        {field('noticeMinutes', 'calendars.editor.unit.minutes')}
        {field('windowDays', 'calendars.editor.unit.days')}
      </EditorGroup>
      <EditorGroup title={t('calendars.editor.rules.buffers')}>
        {field('bufferBeforeMinutes', 'calendars.editor.unit.minutes')}
        {field('bufferAfterMinutes', 'calendars.editor.unit.minutes')}
      </EditorGroup>
      <EditorGroup
        title={t('calendars.editor.rules.maxPerDay')}
        aside={<Switch checked={value.maxPerDay !== null} onCheckedChange={(on) => set({ ...value, maxPerDay: on ? 8 : null })} aria-label={t('calendars.editor.rules.maxPerDay')} data-testid="rule-max-per-day" />}
      >
        {value.maxPerDay !== null ? (
          <NumberField id="rule-maxPerDay" bare label={t('calendars.editor.rules.maxPerDay')} value={value.maxPerDay} min={1} onChange={(n) => set({ ...value, maxPerDay: n })} suffix={t('calendars.editor.rules.maxPerDayUnit')} error={error?.fieldMessage('maxPerDay') ?? null} />
        ) : null}
      </EditorGroup>
      <EditorGroup
        title={t('calendars.editor.rules.selfService')}
        aside={<Switch checked={value.selfServiceUntilHours !== null} onCheckedChange={(on) => set({ ...value, selfServiceUntilHours: on ? 24 : null })} aria-label={t('calendars.editor.rules.selfService')} data-testid="rule-self-service" />}
      >
        {value.selfServiceUntilHours !== null ? (
          <NumberField id="rule-selfServiceUntilHours" label={t('calendars.editor.rules.selfServiceUntilHours')} value={value.selfServiceUntilHours} onChange={(n) => set({ ...value, selfServiceUntilHours: n })} suffix={t('calendars.editor.unit.hoursBefore')} error={error?.fieldMessage('selfServiceUntilHours') ?? null} />
        ) : null}
      </EditorGroup>
    </div>
  );
}

const BOOKING_TYPES = ['text', 'email', 'phone', 'date', 'number', 'choice', 'checkbox', 'address', 'consent', 'content', 'hidden'] as const satisfies readonly FieldType[];

type BookingField = Cal['form']['fields'][number];

function isBookingField(field: FormField): field is FormField & BookingField {
  return (BOOKING_TYPES as readonly string[]).includes(field.type);
}

function FormAndPage({ cal }: { cal: Cal }) {
  const { t } = useApp();
  const { error, run } = useSectionChange();
  const published = cal.published;
  const saved = { form: cal.form, fixedTimeZone: cal.fixedTimeZone, published, redirectUrl: cal.redirectUrl, allowGuests: cal.allowGuests };
  const { value, set } = useSection('form', saved, async (d) => {
    const ok = await run(
      'calendars.pages.update',
      { calendarId: cal.id, form: { fields: d.form.fields, consent: d.form.consent }, fixedTimeZone: d.fixedTimeZone, redirectUrl: d.redirectUrl === null ? null : d.redirectUrl.trim(), allowGuests: d.allowGuests, ...(d.published === published ? {} : { published: d.published }) },
      cal.name,
    );
    if (ok && d.published && !published) track('booking-page.published');
    return ok;
  });
  const consent = value.form.consent;
  const problems = (error?.body.fields ?? []).filter((f) => f.path.startsWith('form.fields')).map((f) => ({ path: f.path.slice('form.'.length), message: f.message }));
  return (
    <div data-testid="booking-page-settings">
      <Refused error={problems.length > 0 ? null : error} fields={['redirectUrl']} />
      <EditorGroup
        title={t('calendars.settings.published')}
        aside={<Switch id="page-published" checked={value.published} onCheckedChange={(on) => set({ ...value, published: on })} aria-label={t('calendars.settings.published')} data-testid="page-published" />}
      />
      <EditorGroup title={t('calendars.editor.form.questions')}>
        <ul className="flex flex-col divide-y divide-border border-y border-border" aria-label={t('calendars.editor.form.builtIn')} data-testid="form-built-in">
          {(['name', 'email', 'phone'] as const).map((k) => (
            <li key={k} className="flex min-h-row items-center py-2 text-body text-text">
              {t(`calendars.editor.form.builtIn.${k}` as MessageKey)}
            </li>
          ))}
        </ul>
        <QuestionsEditor
          value={value.form.fields}
          onChange={(fields) => set({ ...value, form: { ...value.form, fields: fields.filter(isBookingField) } })}
          types={BOOKING_TYPES}
          features={['key', 'required', 'conditions']}
          problems={problems}
          words={{ add: t('calendars.editor.form.add') }}
          testIds={{ list: 'form-questions', add: 'form-add-question', addType: (type) => `form-add-${type}`, row: (i) => `form-question-${i}` }}
          idPrefix="booking-question"
        />
      </EditorGroup>
      <EditorGroup
        title={t('calendars.editor.form.consent')}
        aside={<Switch checked={consent !== null} onCheckedChange={(on) => set({ ...value, form: { ...value.form, consent: on ? { wording: t('calendars.editor.form.consentDefault'), purpose: 'marketing' } : null } })} aria-label={t('calendars.editor.form.consent')} data-testid="form-consent" />}
      >
        {consent ? (
          <FieldRow label={t('calendars.editor.form.consentWording')} htmlFor="form-consent-wording">
            <Textarea id="form-consent-wording" value={consent.wording} onChange={(e) => set({ ...value, form: { ...value.form, consent: { ...consent, wording: e.target.value } } })} />
          </FieldRow>
        ) : null}
      </EditorGroup>
      <EditorGroup
        title={t('calendars.editor.form.guests')}
        description={t('calendars.editor.form.guestsHint')}
        aside={<Switch checked={value.allowGuests} onCheckedChange={(allowGuests) => set({ ...value, allowGuests })} aria-label={t('calendars.editor.form.guests')} data-testid="form-guests" />}
      />
      <EditorGroup
        title={t('calendars.editor.form.redirect')}
        aside={<Switch checked={value.redirectUrl !== null} onCheckedChange={(on) => set({ ...value, redirectUrl: on ? (cal.redirectUrl ?? '') : null })} aria-label={t('calendars.editor.form.redirect')} data-testid="form-redirect" />}
      >
        {value.redirectUrl !== null ? (
          <FieldRow label={t('calendars.editor.form.redirectUrl')} htmlFor="form-redirect-url" error={error?.fieldMessage('redirectUrl') ?? null}>
            <Input id="form-redirect-url" type="url" inputMode="url" value={value.redirectUrl} onChange={(e) => set({ ...value, redirectUrl: e.target.value })} placeholder={t('calendars.editor.form.redirectUrlHint')} data-testid="form-redirect-url" />
          </FieldRow>
        ) : null}
      </EditorGroup>
      <EditorGroup
        title={t('calendars.editor.form.fixedZone')}
        aside={<Switch checked={value.fixedTimeZone} onCheckedChange={(fixedTimeZone) => set({ ...value, fixedTimeZone })} aria-label={t('calendars.editor.form.fixedZone')} data-testid="form-fixed-zone" />}
      />
    </div>
  );
}

type Payment = NonNullable<Cal['payment']>;
const NO_PRODUCT = 'none';
const RENTAL = 'rental';

function Payments({ cal }: { cal: Cal }) {
  const { t } = useApp();
  const { subAccountId } = useParams({ strict: false });
  const { error, run } = useSectionChange();
  const accounts = useToolQuery('payments.accounts.list', {});
  const usable = (accounts.data?.accounts ?? []).filter((a) => a.status !== 'disconnected');
  const { value: draft, set: setDraft } = useSection('payments', { payment: cal.payment, productId: cal.product?.id ?? null, rental: cal.rental }, (d) =>
    run('calendars.update', { id: cal.id, payment: d.payment, ...(d.productId !== (cal.product?.id ?? null) ? { productId: d.productId } : {}), ...(d.rental !== cal.rental ? { rental: d.rental } : {}) }, cal.name),
  );
  const rental = draft.rental;
  const value = draft.payment;
  const set = (payment: Payment | null) => setDraft({ ...draft, payment });
  const products = useToolQuery('payments.products.list', { limit: 200 });
  const sellable = (products.data?.products ?? []).flatMap((p) => {
    const price = p.prices.find((x) => x.active && x.recurring === null);
    return price ? [{ id: p.id, name: p.name, price: price.amount }] : [];
  });
  const { format } = useApp();
  const first = usable.find((a) => a.isDefault) ?? usable[0];
  const own = useBootSession().data?.currency ?? null;
  const listed = first?.currencies.map((c) => c.toUpperCase()) ?? [];
  const fresh = own === null ? null : listed.length === 0 || listed.includes(own) ? own : (listed[0] ?? own);
  const start = (): Payment | null => (first && fresh ? { price: { amountMicros: 0, currency: fresh }, deposit: null, paymentAccountId: first.id, holdSeconds: 900, refundFullHoursBefore: null, chargeRestHoursBefore: null } : null);
  const kept = value?.price?.currency ?? value?.deposit?.currency ?? null;
  const currency = kept ?? fresh ?? 'USD';
  return (
    <div data-testid="calendar-payments">
      <Refused error={error} fields={rental ? [RENTAL] : []} />
      <EditorGroup
        title={t('calendars.editor.payments.take')}
        aside={<Switch checked={value !== null} disabled={value === null && (!first || !fresh)} onCheckedChange={(on) => set(on ? start() : null)} aria-label={t('calendars.editor.payments.take')} data-testid="pay-on" />}
      >
        {accounts.error ? <ReadError error={accounts.error} onRetry={() => void accounts.refresh()} /> : null}
        {accounts.data && usable.length === 0 && value === null ? (
          <Notice
            tone="info"
            title={t('calendars.editor.payments.noAccount')}
            action={
              subAccountId ? (
                <Button asChild size="sm" variant="secondary">
                  <Link to="/s/$subAccountId/$module/settings/$section" params={{ subAccountId, module: 'payments', section: 'payment-accounts' }} data-testid="pay-accounts-link">
                    {t('calendars.editor.payments.openAccounts')}
                  </Link>
                </Button>
              ) : undefined
            }
          />
        ) : null}
        {value ? (
          <>
            <FieldRow label={t('calendars.editor.payments.account')} htmlFor="pay-account">
              <Select value={value.paymentAccountId} onValueChange={(paymentAccountId) => set({ ...value, paymentAccountId })}>
                <SelectTrigger id="pay-account" className="w-full sm:w-72">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {!usable.some((a) => a.id === value.paymentAccountId) ? <SelectItem value={value.paymentAccountId}>{t('calendars.editor.payments.savedAccount')}</SelectItem> : null}
                  {usable.map((a) => (
                    <SelectItem key={a.id} value={a.id}>
                      {a.name === null ? t('calendars.editor.payments.accountName', { provider: a.provider, id: a.providerAccountId }) : paymentAccountNames(usable)(a)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </FieldRow>
            <FieldRow label={t('calendars.editor.payments.price')} htmlFor="pay-price">
              <MoneyInput id="pay-price" className="w-40" value={value.price?.amountMicros ?? null} currency={currency} onChange={(m) => set({ ...value, price: m === null ? null : { amountMicros: m, currency } })} />
            </FieldRow>
            <FieldRow label={t('calendars.editor.payments.deposit')} htmlFor="pay-deposit">
              <MoneyInput id="pay-deposit" className="w-40" value={value.deposit?.amountMicros ?? null} currency={currency} onChange={(m) => set({ ...value, deposit: m === null ? null : { amountMicros: m, currency } })} />
            </FieldRow>
          </>
        ) : null}
      </EditorGroup>
      <EditorGroup title={t('calendars.editor.payments.product')}>
        {products.error ? <ReadError error={products.error} onRetry={() => void products.refresh()} /> : null}
        <Select value={draft.productId ?? NO_PRODUCT} onValueChange={(v) => setDraft({ ...draft, productId: v === NO_PRODUCT ? null : v })}>
          <SelectTrigger className="w-full sm:w-96" aria-label={t('calendars.editor.payments.product')} data-testid="pay-product">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={NO_PRODUCT}>{t('calendars.editor.payments.noProduct')}</SelectItem>
            {cal.product && !sellable.some((p) => p.id === cal.product?.id) ? (
              <SelectItem value={cal.product.id}>{t('calendars.editor.payments.productAt', { name: cal.product.name, price: format.micros(cal.product.price.amountMicros, cal.product.price.currency) })}</SelectItem>
            ) : null}
            {sellable.map((p) => (
              <SelectItem key={p.id} value={p.id}>
                {t('calendars.editor.payments.productAt', { name: p.name, price: format.micros(p.price.amountMicros, p.price.currency) })}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </EditorGroup>
      <EditorGroup
        title={t('calendars.editor.payments.rental')}
        aside={
          <Switch
            checked={rental !== null}
            disabled={rental === null && cal.rental === null && kept === null && fresh === null}
            onCheckedChange={(on) => setDraft({ ...draft, rental: on ? (cal.rental ?? { perHour: { amountMicros: 0, currency }, perDay: null, addOns: [] }) : null })}
            aria-label={t('calendars.editor.payments.rental')}
            data-testid="pay-rental"
          />
        }
      >
        {rental ? (
          <>
            <FieldRow label={t('calendars.editor.payments.perHour')} htmlFor="pay-per-hour" error={error?.fieldMessage('rental.perHour') ?? null}>
              <MoneyInput id="pay-per-hour" className="w-40" value={rental.perHour.amountMicros} currency={rental.perHour.currency} onChange={(m) => setDraft({ ...draft, rental: { ...rental, perHour: { amountMicros: m ?? 0, currency: rental.perHour.currency } } })} />
            </FieldRow>
            <FieldRow label={t('calendars.editor.payments.perDay')} htmlFor="pay-per-day" error={error?.fieldMessage('rental.perDay') ?? null}>
              <MoneyInput id="pay-per-day" className="w-40" value={rental.perDay?.amountMicros ?? null} currency={rental.perHour.currency} onChange={(m) => setDraft({ ...draft, rental: { ...rental, perDay: m === null ? null : { amountMicros: m, currency: rental.perHour.currency } } })} />
            </FieldRow>
          </>
        ) : null}
      </EditorGroup>
      {value ? (
        <EditorGroup title={t('calendars.editor.payments.rules')} data-testid="pay-rules">
          <NumberField id="pay-hold" label={t('calendars.editor.payments.hold')} value={Math.round(value.holdSeconds / 60)} min={1} onChange={(n) => set({ ...value, holdSeconds: n * 60 })} suffix={t('calendars.editor.unit.minutes')} />
          <OptionalHours id="pay-refund" label={t('calendars.editor.payments.refund')} value={value.refundFullHoursBefore} onChange={(refundFullHoursBefore) => set({ ...value, refundFullHoursBefore })} />
          {value.deposit ? <OptionalHours id="pay-rest" label={t('calendars.editor.payments.rest')} value={value.chargeRestHoursBefore} onChange={(chargeRestHoursBefore) => set({ ...value, chargeRestHoursBefore })} /> : null}
        </EditorGroup>
      ) : null}
    </div>
  );
}

function OptionalHours({ id, label, value, onChange }: { id: string; label: string; value: number | null; onChange: (n: number | null) => void }) {
  const { t } = useApp();
  return (
    <div className="flex flex-wrap items-center gap-3">
      <Checkbox id={`${id}-on`} checked={value !== null} onCheckedChange={(on) => onChange(on === true ? 24 : null)} />
      <Label htmlFor={`${id}-on`} className="min-w-48">
        {label}
      </Label>
      {value !== null ? (
        <>
          <Input id={id} type="number" min={0} className="w-24" aria-label={label} value={value} onChange={(e) => onChange(int(e.target.value, 0))} />
          <span className="text-body text-text-muted">{t('calendars.editor.unit.hoursBefore')}</span>
        </>
      ) : null}
    </div>
  );
}

type ReminderRule = { minutesBefore: number; channel: string; channelAccountId: string | null; body: string };

function reminderAccount(r: Cal['reminders'][number]): string | null {
  return 'channelAccountId' in r && typeof r.channelAccountId === 'string' ? r.channelAccountId : null;
}

const CALENDAR_SENDS = [{ channel: 'email' }, { channel: 'sms' }] as const;

const NOTIFY_WORDS = {
  cancellations: { title: 'calendars.editor.notify.cancelled', body: 'calendars.editor.notify.cancelledBody' },
  reschedules: { title: 'calendars.editor.notify.rescheduled', body: 'calendars.editor.notify.rescheduledBody' },
} as const satisfies Record<string, Record<'title' | 'body', MessageKey>>;

function Notifications({ cal }: { cal: Cal }) {
  return (
    <div data-testid="calendar-notifications">
      <WalletSendNotice sends={CALENDAR_SENDS} className="mb-4" />
      <Messages cal={cal}>
        <RemindersGroup cal={cal} />
      </Messages>
    </div>
  );
}

function ChannelSelect({ value, onChange, label, testId }: { value: string; onChange: (channel: string) => void; label: string; testId: string }) {
  const channelName = useChannelName();
  const options = (REMINDER_CHANNELS as readonly string[]).includes(value) ? REMINDER_CHANNELS : [...REMINDER_CHANNELS, value];
  return (
    <Select value={value} onValueChange={onChange}>
      <SelectTrigger className="w-32" aria-label={label} data-testid={testId}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {options.map((c) => (
          <SelectItem key={c} value={c}>
            {channelName(c)}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

type Message = Cal['confirmations'][number];

const messageInput = (m: Message) => ({ channel: m.channel, body: m.body.trim(), ...(m.channelAccountId ? { channelAccountId: m.channelAccountId } : {}), ...(m.from ? { from: m.from } : {}), ...(m.subject ? { subject: m.subject } : {}) });

function MessageList({ messages, onChange, idPrefix, defaultBody, empty }: { messages: readonly Message[]; onChange: (next: Message[]) => void; idPrefix: string; defaultBody: string; empty?: string }) {
  const { t } = useApp();
  const setRow = (i: number, next: Message) => onChange(messages.map((m, j) => (j === i ? next : m)));
  return (
    <>
      {messages.length === 0 && empty ? <p className="text-body text-text-muted">{empty}</p> : null}
      <div className="flex flex-col divide-y divide-border">
        {messages.map((c, i) => (
          <div key={i} className="flex flex-col gap-2 py-3" data-testid={`${idPrefix}-${i}`}>
            <div className="flex flex-wrap items-center gap-2">
              <ChannelSelect value={c.channel} onChange={(channel) => setRow(i, { ...c, channel, channelAccountId: null, ...(channel === 'email' ? {} : { subject: null, from: null }) })} label={t('calendars.editor.notify.channel', { n: i + 1 })} testId={`${idPrefix}-${i}-channel`} />
              <ChannelAccountPicker channel={c.channel} value={c.channelAccountId} onChange={(channelAccountId) => setRow(i, { ...c, channelAccountId })} label={t('calendars.editor.notify.account', { n: i + 1 })} />
              <Button size="icon-sm" variant="ghost" className="ms-auto" aria-label={t('calendars.editor.notify.remove', { n: i + 1 })} onClick={() => onChange(messages.filter((_, j) => j !== i))}>
                <Icon icon={Trash2} size="sm" />
              </Button>
            </div>
            {c.channel === 'email' ? <Input aria-label={t('calendars.editor.notify.subject', { n: i + 1 })} placeholder={t('calendars.editor.notify.subjectPlaceholder')} value={c.subject ?? ''} onChange={(e) => setRow(i, { ...c, subject: e.target.value || null })} /> : null}
            <Textarea aria-label={t('calendars.editor.notify.body', { n: i + 1 })} value={c.body} onChange={(e) => setRow(i, { ...c, body: e.target.value })} data-testid={`${idPrefix}-${i}-body`} />
          </div>
        ))}
      </div>
      <Button size="sm" variant="ghost" className="self-start" onClick={() => onChange([...messages, { channel: 'email', channelAccountId: null, from: null, subject: null, body: defaultBody }])} data-testid={`${idPrefix}-add`}>
        <Icon icon={Plus} size="sm" />
        {t('calendars.editor.notify.add')}
      </Button>
    </>
  );
}

function EmailsInput({ id, value, onChange }: { id: string; value: readonly string[]; onChange: (next: string[]) => void }) {
  const { t } = useApp();
  const [text, setText] = useState(value.join('\n'));
  return (
    <Textarea
      id={id}
      rows={3}
      value={text}
      placeholder={t('calendars.editor.notify.emailsPlaceholder')}
      onChange={(e) => {
        setText(e.target.value);
        onChange(e.target.value.split(/[\s,;]+/).map((x) => x.trim()).filter(Boolean));
      }}
      data-testid="notify-emails"
    />
  );
}

function Messages({ cal, children }: { cal: Cal; children: ReactNode }) {
  const { t } = useApp();
  const { error, run } = useSectionChange();
  const saved = { confirmations: cal.confirmations, notifyStaff: cal.notifyStaff, notifyEmails: cal.notifyEmails, cancellations: cal.cancellationMessages, reschedules: cal.rescheduleMessages, followUp: cal.followUp };
  const { value, set, dirty, begin, committed } = useDraft(saved);
  const write = async () => {
    const at = begin();
    const ok = await run(
      'calendars.notifications.update',
      {
        calendarId: cal.id,
        notifyStaff: value.notifyStaff,
        confirmations: value.confirmations.map(messageInput),
        notifyEmails: value.notifyEmails,
        cancellations: value.cancellations === null ? null : value.cancellations.map(messageInput),
        reschedules: value.reschedules === null ? null : value.reschedules.map(messageInput),
        followUp: value.followUp === null ? null : { minutesAfter: value.followUp.minutesAfter, messages: value.followUp.messages.map(messageInput) },
      },
      cal.name,
    );
    if (ok) committed(at);
    return ok;
  };
  useSubSection('notifications', 'messages', dirty, write);
  const own = (key: 'cancellations' | 'reschedules', body: string) => (on: boolean) => set({ ...value, [key]: on ? [{ channel: 'email', channelAccountId: null, from: null, subject: null, body }] : null });
  const follow = value.followUp;
  const unit = follow ? unitOf(follow.minutesAfter) : 'days';
  return (
    <>
      <EditorGroup title={t('calendars.editor.notify.booked')}>
        <Refused error={error} />
        <MessageList messages={value.confirmations} onChange={(confirmations) => set({ ...value, confirmations })} idPrefix="confirmation" defaultBody={t('calendars.editor.notify.defaultBody')} empty={t('calendars.editor.notify.noBooked')} />
        <div className="flex items-center justify-between gap-4 border-t border-border pt-4">
          <Label htmlFor="notify-staff">{t('calendars.editor.notify.staff')}</Label>
          <Switch id="notify-staff" checked={value.notifyStaff} onCheckedChange={(notifyStaff) => set({ ...value, notifyStaff })} />
        </div>
        <FieldRow label={t('calendars.editor.notify.emails')} htmlFor="notify-emails" error={error?.fieldMessage('notifyEmails') ?? null}>
          <EmailsInput id="notify-emails" value={value.notifyEmails} onChange={(notifyEmails) => set({ ...value, notifyEmails })} />
        </FieldRow>
        <p className="text-small text-text-muted">{t('calendars.editor.notify.emailsHint')}</p>
      </EditorGroup>
      {(['cancellations', 'reschedules'] as const).map((key) => {
        const list = value[key];
        const words = NOTIFY_WORDS[key];
        const title = t(words.title);
        return (
          <EditorGroup
            key={key}
            title={title}
            {...(list === null ? { description: t('calendars.editor.notify.cancelledHint') } : {})}
            aside={<Switch checked={list !== null} onCheckedChange={own(key, t(words.body))} aria-label={title} data-testid={`notify-own-${key}`} />}
          >
            {list !== null ? <MessageList messages={list} onChange={(next) => set({ ...value, [key]: next })} idPrefix={key === 'cancellations' ? 'cancellation' : 'reschedule'} defaultBody={t(words.body)} empty={t('calendars.editor.notify.noneOwn')} /> : null}
          </EditorGroup>
        );
      })}
      {children}
      <EditorGroup
        title={t('calendars.editor.notify.followUp')}
        aside={<Switch checked={follow !== null} onCheckedChange={(on) => set({ ...value, followUp: on ? { minutesAfter: 1440, messages: [{ channel: 'email', channelAccountId: null, from: null, subject: null, body: t('calendars.editor.notify.followUpBody') }] } : null })} aria-label={t('calendars.editor.notify.followUp')} data-testid="notify-follow-up" />}
      >
        {follow ? (
          <>
            <div className="flex flex-wrap items-center gap-2">
              <Input type="number" min={1} className="w-20" aria-label={t('calendars.editor.notify.followUpAfter')} value={follow.minutesAfter / UNIT_MINUTES[unit]} onChange={(e) => set({ ...value, followUp: { ...follow, minutesAfter: Math.max(1, int(e.target.value, 1)) * UNIT_MINUTES[unit] } })} data-testid="follow-up-amount" />
              <Select value={unit} onValueChange={(u) => set({ ...value, followUp: { ...follow, minutesAfter: (follow.minutesAfter / UNIT_MINUTES[unit]) * UNIT_MINUTES[u as Unit] } })}>
                <SelectTrigger className="w-28" aria-label={t('calendars.editor.notify.followUpUnit')}>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {(['minutes', 'hours', 'days'] as const).map((u) => (
                    <SelectItem key={u} value={u}>
                      {t(`calendars.extras.unit.${u}` as MessageKey)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              <span className="text-body text-text-muted">{t('calendars.editor.notify.followUpAfterEnd')}</span>
            </div>
            <MessageList messages={follow.messages} onChange={(messages) => set({ ...value, followUp: { ...follow, messages } })} idPrefix="follow-up" defaultBody={t('calendars.editor.notify.followUpBody')} empty={t('calendars.editor.notify.noneOwn')} />
          </>
        ) : null}
      </EditorGroup>
    </>
  );
}

const subParts = new Map<string, Map<string, { dirty: boolean; save: () => Promise<boolean> }>>();
function useSubSection(section: SectionId, part: string, dirty: boolean, save: () => Promise<boolean>) {
  const registry = useContext(EditorContext);
  const latest = useRef(save);
  latest.current = save;
  useLayoutEffect(() => {
    const parts = subParts.get(section) ?? new Map<string, { dirty: boolean; save: () => Promise<boolean> }>();
    subParts.set(section, parts);
    parts.set(part, { dirty, save: () => latest.current() });
    const all = [...parts.values()];
    registry?.report(section, all.some((p) => p.dirty), async () => {
      for (const p of [...parts.values()]) if (p.dirty && !(await p.save())) return false;
      return true;
    });
  }, [registry, section, part, dirty]);
  useEffect(() => () => void subParts.get(section)?.delete(part), [section, part]);
}

const UNIT_MINUTES = { minutes: 1, hours: 60, days: 1440 } as const;
type Unit = keyof typeof UNIT_MINUTES;
const unitOf = (minutes: number): Unit => (minutes % 1440 === 0 ? 'days' : minutes % 60 === 0 ? 'hours' : 'minutes');

function RemindersGroup({ cal }: { cal: Cal }) {
  const { t } = useApp();
  const { error, run } = useSectionChange();
  const saved = { reminders: cal.reminders.map((r): ReminderRule => ({ minutesBefore: r.minutesBefore, channel: r.channel, channelAccountId: reminderAccount(r), body: r.body })), window: cal.reminderWindow };
  const { value, set: setDraft, dirty, begin, committed } = useDraft(saved);
  const write = async () => {
    const at = begin();
    const ok = await run('calendars.reminders.set', { calendarId: cal.id, reminders: value.reminders.map((r) => ({ minutesBefore: r.minutesBefore, channel: r.channel, ...(r.channelAccountId ? { channelAccountId: r.channelAccountId } : {}), body: r.body.trim() })), window: value.window }, cal.name);
    if (ok) committed(at);
    return ok;
  };
  useSubSection('notifications', 'reminders', dirty, write);
  const setRow = (i: number, next: ReminderRule) => setDraft({ ...value, reminders: value.reminders.map((r, j) => (j === i ? next : r)) });
  return (
    <EditorGroup title={t('calendars.extras.reminders')} description={t('calendars.extras.mergeHint')}>
      <Refused error={error} />
      <div className="flex flex-col divide-y divide-border">
        {value.reminders.map((r, i) => {
          const unit = unitOf(r.minutesBefore);
          return (
            <div key={i} className="flex flex-col gap-2 py-3" data-testid={`reminder-${i}`}>
              <div className="flex flex-wrap items-center gap-2">
                <Input aria-label={t('calendars.extras.howLong', { n: i + 1 })} type="number" min={1} className="w-20" value={r.minutesBefore / UNIT_MINUTES[unit]} onChange={(e) => setRow(i, { ...r, minutesBefore: Math.max(1, int(e.target.value, 1)) * UNIT_MINUTES[unit] })} data-testid={`reminder-${i}-amount`} />
                <Select value={unit} onValueChange={(u) => setRow(i, { ...r, minutesBefore: (r.minutesBefore / UNIT_MINUTES[unit]) * UNIT_MINUTES[u as Unit] })}>
                  <SelectTrigger className="w-28" aria-label={t('calendars.extras.unit', { n: i + 1 })}>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {(['minutes', 'hours', 'days'] as const).map((u) => (
                      <SelectItem key={u} value={u}>
                        {t(`calendars.extras.unit.${u}` as MessageKey)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                <span className="text-body text-text-muted">{t('calendars.extras.beforeBy')}</span>
                <ChannelSelect value={r.channel} onChange={(channel) => setRow(i, { ...r, channel, channelAccountId: null })} label={t('calendars.extras.channel', { n: i + 1 })} testId={`reminder-${i}-channel`} />
                <ChannelAccountPicker channel={r.channel} value={r.channelAccountId} onChange={(channelAccountId) => setRow(i, { ...r, channelAccountId })} label={t('calendars.extras.account', { n: i + 1 })} testId={`reminder-${i}-account`} />
                <Button size="icon-sm" variant="ghost" className="ms-auto" aria-label={t('calendars.extras.removeReminder', { n: i + 1 })} onClick={() => setDraft({ ...value, reminders: value.reminders.filter((_, j) => j !== i) })}>
                  <Icon icon={Trash2} size="sm" />
                </Button>
              </div>
              <Textarea aria-label={t('calendars.extras.message', { n: i + 1 })} value={r.body} onChange={(e) => setRow(i, { ...r, body: e.target.value })} data-testid={`reminder-${i}-body`} />
            </div>
          );
        })}
      </div>
      <Button size="sm" variant="ghost" className="self-start" onClick={() => setDraft({ ...value, reminders: [...value.reminders, { minutesBefore: 1440, channel: 'email', channelAccountId: null, body: t('calendars.extras.defaultBody') }] })} data-testid="reminder-add">
        <Icon icon={Plus} size="sm" />
        {t('calendars.extras.addReminder')}
      </Button>
      <div className="flex flex-wrap items-center gap-2 border-t border-border pt-4">
        <Switch id="reminder-window" checked={value.window !== null} onCheckedChange={(on) => setDraft({ ...value, window: on ? { opens: '08:00', closes: '20:00' } : null })} />
        <Label htmlFor="reminder-window">{t('calendars.extras.window')}</Label>
        {value.window ? (
          <>
            <Input type="time" className="w-32" aria-label={t('calendars.extras.windowOpens')} value={value.window.opens} onChange={(e) => value.window && setDraft({ ...value, window: { ...value.window, opens: e.target.value } })} />
            <span className="text-text-muted">{'–'}</span>
            <Input type="time" className="w-32" aria-label={t('calendars.extras.windowCloses')} value={value.window.closes} onChange={(e) => value.window && setDraft({ ...value, window: { ...value.window, closes: e.target.value } })} />
          </>
        ) : null}
      </div>
    </EditorGroup>
  );
}

function Sync({ cal }: { cal: Cal }) {
  const { t } = useApp();
  const navigate = useNavigate();
  const { subAccountId } = useParams({ strict: false });
  const { error, run } = useSectionChange();
  const { value, set } = useSection('sync', { outsideTitle: cal.outsideTitle }, (d) => run('calendars.update', { id: cal.id, outsideTitle: d.outsideTitle }, cal.name));
  return (
    <div data-testid="calendar-sync-section">
    <Refused error={error} />
    <EditorGroup
      title={t('calendars.editor.sync.busy')}
      aside={<Switch checked={value.outsideTitle === 'busy'} onCheckedChange={(on) => set({ outsideTitle: on ? 'busy' : 'calendar' })} aria-label={t('calendars.editor.sync.busy')} data-testid="sync-busy" />}
    />
    <EditorGroup title={t('calendars.editor.sync.title')}>
      <Button
        variant="secondary"
        className="self-start"
        onClick={() => (subAccountId ? void navigate({ to: '/s/$subAccountId/calendars/settings', params: { subAccountId }, search: { show: 'connections' } }) : undefined)}
        data-testid="editor-open-connections"
      >
        <Icon icon={CalendarSync} size="sm" />
        {t('calendars.editor.sync.open')}
      </Button>
    </EditorGroup>
    </div>
  );
}
