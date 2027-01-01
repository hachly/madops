// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { FieldType, FormField } from '@mados/shared/form-fields';
import { Badge, Button, Checkbox, EditorGroup, EditorPage, FieldRow, Icon, Input, Label, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Switch, Textarea, cn, type EditorSection } from '@mados/ui';
import { Link, useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { Ban, Bell, CalendarSync, ClipboardList, Clock, CreditCard, MapPin, Plus, Settings2, SlidersHorizontal, Trash2, Users } from 'lucide-react';
import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { track } from '../../api/analytics.ts';
import { useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import { useBootSession } from '../../api/boot.ts';
import type { ToolInput, ToolName, ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useCustomerWords } from '../../i18n/customer-words.ts';
import { useLeaveGuard } from '../../shared/leave-guard.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { WalletSendNotice } from '../../conversations/not-sent.tsx';
import { ModulePage } from '../../pages/module-page.tsx';
import { ReadError, ReadOnlyNotice, useSettingsChange } from '../../settings/access.tsx';
import { MoneyInput } from '../../shared/money-input.tsx';
import { PeoplePicker, PersonPicker, usePeople } from '../../shared/people.tsx';
import { QuestionsEditor } from '../../shared/questions/questions-editor.tsx';
import { CustomLinkField, bookingLink, customSlugInput } from './custom-link.tsx';
import { AskToConfirm, ChannelAccountPicker, MessageText, NO_TEMPLATE, REMINDER_CHANNELS, ResourceNeedPicker, useChannelName, wordsInput, type ResourceNeed } from './extras.tsx';
import type { CalendarEditorSearch } from './settings-search.ts';
import { DateOverrides, WeeklyWindows, ZonePicker } from './hours-editor.tsx';
import { useOfficeHours } from './office-hours.tsx';
import { usualWeek } from './opening-hours.ts';
import { CALENDAR_SENDS, REFRESH, pageUrl } from './parts.tsx';
import { HoursNarrowed } from './hours-narrowed.tsx';
import { providerName } from './sync.tsx';
import { AddressRow } from './share-dialog.tsx';
import type { BusinessHours } from './types.ts';
import { paymentAccountNames } from '../../shared/payment-account-name.ts';
import { ListedPicker, PRODUCTS } from '../../shared/listed-picker.tsx';
import { LinkField } from '../../shared/link-field.tsx';
import { accentHex } from '../../shared/colour-input.tsx';

type Cal = ToolOutput<'calendars.get'>;

const SECTION_IDS = ['basics', 'team', 'location', 'availability', 'rules', 'form', 'payments', 'notifications', 'sync'] as const;
type SectionId = (typeof SECTION_IDS)[number];
const SAVE_ORDER: readonly SectionId[] = ['payments', ...SECTION_IDS.filter((id) => id !== 'payments')];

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

const intoView = (notice: HTMLElement | null) => notice?.scrollIntoView({ block: 'center' });

function Refused({ error, fields = [] }: { error: ToolCallError | null; fields?: readonly string[] }) {
  const { t } = useApp();
  const message = error ? (fields.length ? error.beyond(...fields) : error.message) : null;
  return message ? <Notice ref={intoView} tone="danger" title={t('settings.refusedTitle')} description={message} className="mt-4" /> : null;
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
  const { section: asked }: CalendarEditorSearch = useSearch({ strict: false });
  const [open, setOpen] = useState<SectionId>(SECTION_IDS.find((s) => s === asked) ?? 'basics');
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
  const guard = useLeaveGuard(changed);
  const back = () => {
    if (subAccountId) void navigate({ to: '/s/$subAccountId/calendars/settings', params: { subAccountId } });
  };
  const saveAll = async () => {
    setBusy(true);
    for (const section of SAVE_ORDER) {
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
      {guard.question}
      <EditorPage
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
  const { t, format } = useApp();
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
          <AddressRow id="cal-link" url={pageUrl(bookingLink(cal))} testId="cal-link" />
        </FieldRow>
        {cal.customSlug ? (
          <FieldRow label={t('calendars.editor.basics.permanentLink')} htmlFor="cal-permanent-link">
            <AddressRow id="cal-permanent-link" url={pageUrl(cal.link)} testId="cal-permanent-link" />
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
                <Mono>{format.length(m)}</Mono>
                <Button size="icon-sm" variant="ghost" aria-label={t('calendars.editor.basics.removeLength', { length: format.length(m) })} onClick={() => set({ ...value, extra: value.extra.filter((x) => x !== m) })}>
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

const NOBODY = 'nobody';
const MODES = ['one', 'round-robin', 'collective', NOBODY] as const;

function Team({ cal }: { cal: Cal }) {
  const { t } = useApp();
  const { error, run } = useSectionChange();
  const saved = { assignment: cal.assignment, tellUserIds: cal.tellUserIds, seats: cal.seats, resources: cal.resources as ResourceNeed };
  const [refused, setRefused] = useState(false);
  const { value, set } = useSection('team', saved, async ({ resources, ...d }) => {
    const pick = resources?.pick;
    setRefused(Boolean(resources && !pick));
    if (resources && !pick) return false;
    return run('calendars.update', { id: cal.id, ...d, resources: resources && pick ? { ...resources, pick } : null }, cal.name);
  });
  const a = value.assignment;
  const [picking, setPicking] = useState(false);
  const stored = JSON.stringify(saved);
  useEffect(() => setPicking(false), [stored]);
  const mode = a.mode === 'one' && a.userIds.length === 0 && !picking ? NOBODY : a.mode;
  const setMode = (next: (typeof MODES)[number]) => {
    setPicking(next === 'one');
    set({ ...value, assignment: { ...a, mode: next === NOBODY ? 'one' : next, userIds: next === NOBODY ? [] : next === 'one' ? a.userIds.slice(0, 1) : a.userIds } });
  };
  const gone = a.userIds.filter((id) => cal.goneUserIds?.includes(id));
  const { byId, namesLoading } = usePeople(gone.length > 0 ? 'all' : 'none');
  return (
    <div data-testid="calendar-team">
      <Refused error={error} fields={['assignment', 'seats', 'resources']} />
      <EditorGroup title={t('calendars.editor.team.who')}>
        {gone.length > 0 && !namesLoading ? (
          <Notice
            tone="warning"
            title={gone.length === a.userIds.length ? t('calendars.editor.team.nobody') : t('calendars.editor.team.gone', { names: gone.map((id) => byId(id)?.name ?? t('shared.person.someone')).join(', ') })}
            data-testid="cal-team-gone"
          />
        ) : null}
        <FieldRow label={t('calendars.editor.team.mode')} htmlFor="cal-mode">
          <Select value={mode} onValueChange={(m) => setMode(m as (typeof MODES)[number])}>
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
        {mode === NOBODY ? null : mode === 'one' ? (
          <PersonPicker label={t('calendars.settings.teamMember')} value={a.userIds[0] ?? null} onChange={(id) => set({ ...value, assignment: { ...a, userIds: id ? [id] : [] } })} />
        ) : (
          <FieldRow label={t('calendars.settings.teamMembers')} error={error?.fieldMessage('assignment') ?? null}>
            <PeoplePicker label={t('calendars.settings.teamMembers')} value={a.userIds} onChange={(userIds) => set({ ...value, assignment: { ...a, userIds } })} />
          </FieldRow>
        )}
        {mode === NOBODY || value.tellUserIds.length ? (
          <FieldRow label={t('calendars.editor.team.tell')} error={error?.fieldMessage('tellUserIds') ?? null}>
            <PeoplePicker label={t('calendars.editor.team.tell')} value={value.tellUserIds} onChange={(tellUserIds) => set({ ...value, tellUserIds })} />
            {value.tellUserIds.length === 0 && cal.notifyStaff ? <p className="text-small text-text-muted">{t('calendars.editor.team.tellNobody')}</p> : null}
          </FieldRow>
        ) : null}
        {mode === 'round-robin' ? (
          <div className="flex items-center justify-between gap-4">
            <Label htmlFor="cal-booker-picks">{t('calendars.editor.team.bookerPicks')}</Label>
            <Switch id="cal-booker-picks" checked={a.bookerPicks} onCheckedChange={(bookerPicks) => set({ ...value, assignment: { ...a, bookerPicks } })} />
          </div>
        ) : null}
      </EditorGroup>
      <EditorGroup title={t('calendars.editor.team.seats')}>
        <NumberField id="cal-seats" bare label={t('calendars.editor.team.seatsLabel')} value={value.seats} min={1} onChange={(seats) => set({ ...value, seats })} error={error?.fieldMessage('seats') ?? null} />
        <p className="text-small text-text-muted">{t('calendars.editor.team.seatsHint')}</p>
      </EditorGroup>
      <EditorGroup title={t('calendars.extras.resources')}>
        <ResourceNeedPicker value={value.resources} onChange={(resources) => (setRefused(false), set({ ...value, resources }))} error={refused && value.resources && !value.resources.pick ? t('shared.questions.pick') : null} />
      </EditorGroup>
    </div>
  );
}

type Place = Cal['locations'][number];
const ANY_PROVIDER = 'any';
const KINDS = ['address', 'customer', 'phone', 'video'] as const;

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
  const { subAccountId } = useParams({ strict: false });
  const business = useOfficeHours();
  const saved = { follows: cal.followsBusiness && cal.hours === null, timeZone: cal.timeZone, hours: cal.hours, onClosedDays: cal.opensOnClosedDays };
  const { value, set } = useSection('availability', saved, (d) => run('calendars.update', { id: cal.id, followsBusiness: d.follows, hours: d.hours, opensOnClosedDays: d.onClosedDays, ...(d.follows ? {} : { timeZone: d.timeZone }) }, cal.name));
  const custom = value.hours !== null;
  const hours: BusinessHours = value.hours ?? usualWeek(value.timeZone);
  const setHours = (next: BusinessHours) => set({ ...value, hours: next });
  const own = (opening: BusinessHours) => set({ ...value, follows: false, hours: { ...opening, timeZone: value.timeZone } });
  const follow = (follows: boolean) => (follows ? set({ ...value, follows, hours: null }) : business.take(own));
  const businessHours = <EditorGroup title={t('calendars.settings.businessHours')} {...(value.follows && business.text ? { description: business.text } : {})} aside={<Switch id="business-hours" checked={value.follows} onCheckedChange={follow} aria-label={t('calendars.settings.businessHours')} data-testid="cal-business-hours" />}>
    {value.follows && business.hours === null ? <Button className="self-start" onClick={() => business.take(() => undefined)} data-testid="when-open-ask">{t('profile.hours.add')}</Button> : null}
    {subAccountId ? <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: 'business-profile' }} className="self-start text-small text-text-accent hover:underline" data-testid="cal-closed-days">{t('profile.closed.title')}</Link> : null}
  </EditorGroup>;
  const closedDays = value.onClosedDays || business.hours?.exceptions.some((x) => x.windows.length === 0) ? (
    <EditorGroup title={t('calendars.settings.onClosedDays')} aside={<Switch checked={value.onClosedDays} onCheckedChange={(onClosedDays) => set({ ...value, onClosedDays })} aria-label={t('calendars.settings.onClosedDays')} data-testid="cal-on-closed-days" />} />
  ) : null;
  if (value.follows) {
    return (
      <div data-testid="availability">
        <Refused error={error} fields={['timeZone']} />
        {businessHours}
        {closedDays}
        {business.question}
      </div>
    );
  }
  return (
    <div data-testid="availability">
      <Refused error={error} fields={['timeZone']} />
      {businessHours}
      <EditorGroup title={t('calendars.hours.zone')}>
        <ZonePicker id="cal-zone" value={value.timeZone} onChange={(timeZone) => set({ ...value, timeZone, hours: value.hours ? { ...value.hours, timeZone } : null })} label={t('calendars.hours.zone')} testId="cal-zone" />
        {error?.fieldMessage('timeZone') ? (
          <p role="alert" className="text-small text-danger">
            {error.fieldMessage('timeZone')}
          </p>
        ) : null}
      </EditorGroup>
      <EditorGroup
        title={t('calendars.settings.customHours')}
        aside={<Switch id="custom-hours" checked={custom} onCheckedChange={(on) => (on ? business.take(own) : set({ ...value, hours: null }))} aria-label={t('calendars.settings.customHours')} />}
      >
        {custom ? <WeeklyWindows hours={hours} onChange={setHours} schedule={t('calendars.hours.calendar', { name: cal.name })} idPrefix="cal-day" /> : null}
        <HoursNarrowed cal={cal} />
      </EditorGroup>
      {custom ? (
        <EditorGroup title={t('calendars.availability.overrides')}>
          <DateOverrides hours={hours} onChange={setHours} schedule={t('calendars.hours.calendar', { name: cal.name })} idPrefix="cal-date" />
        </EditorGroup>
      ) : null}
      {closedDays}
      {business.question}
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
          <>
            <NumberField id="rule-selfServiceUntilHours" label={t('calendars.editor.rules.selfServiceUntilHours')} value={value.selfServiceUntilHours} onChange={(n) => set({ ...value, selfServiceUntilHours: n })} suffix={t('calendars.editor.unit.hoursBefore')} error={error?.fieldMessage('selfServiceUntilHours') ?? null} />
            <p className="text-small text-text-muted" data-testid="rule-self-service-hint">{t('calendars.editor.rules.selfServiceHint')}</p>
          </>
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
  const forCustomers = useCustomerWords();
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
        aside={<Switch checked={consent !== null} onCheckedChange={(on) => set({ ...value, form: { ...value.form, consent: on ? { wording: forCustomers('calendars.editor.form.consentDefault'), purpose: 'marketing' } : null } })} aria-label={t('calendars.editor.form.consent')} data-testid="form-consent" />}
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
            <LinkField id="form-redirect-url" label={t('calendars.editor.form.redirectUrl')} value={value.redirectUrl} onChange={(redirectUrl) => set({ ...value, redirectUrl })} placeholder={t('calendars.editor.form.redirectUrlHint')} testId="form-redirect-url" />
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
const oncePrice = (product: { prices: readonly { active: boolean; recurring: unknown; amount: { amountMicros: number; currency: string } }[] }) => product.prices.find((price) => price.active && price.recurring === null)?.amount;
const RENTAL = 'rental';
type Priced = Pick<Cal, 'payment' | 'rental'> & { productId: string | null };
const asks = (...prices: (Payment['price'] | undefined)[]) => prices.some((price) => (price?.amountMicros ?? 0) > 0);
const hasPrice = ({ payment, productId, rental }: Priced) => (rental ? asks(rental.perHour, rental.perDay, ...rental.addOns.map((a) => a.price)) : productId !== null || asks(payment?.price ?? payment?.deposit));

function Payments({ cal }: { cal: Cal }) {
  const { t } = useApp();
  const { subAccountId } = useParams({ strict: false });
  const { error, run } = useSectionChange();
  const accounts = useToolQuery('payments.accounts.list', {});
  const usable = (accounts.data?.accounts ?? []).filter((a) => a.status !== 'disconnected');
  const menu = useToolQuery('calendars.menus.get', {});
  const services = menu.data?.menu?.categories.flatMap((c) => c.services) ?? [];
  const onMenu = services.some((s) => s.calendarId === cal.id) && services.some((s) => asks(s.price, ...s.addOns.map((a) => a.price)));
  const unpriced = (d: Priced) => d.payment !== null && menu.data !== undefined && !onMenu && !hasPrice(d);
  const [refused, setRefused] = useState(false);
  const { value: draft, set: setDraft } = useSection('payments', { payment: cal.payment, productId: cal.product?.id ?? null, rental: cal.rental }, async (d) => {
    setRefused(unpriced(d));
    if (unpriced(d)) return false;
    return run('calendars.update', { id: cal.id, payment: d.payment, ...(d.productId !== (cal.product?.id ?? null) ? { productId: d.productId } : {}), ...(d.rental !== cal.rental ? { rental: d.rental } : {}) }, cal.name);
  });
  const noPrice = refused && unpriced(draft) ? t('calendars.editor.payments.noPrice') : null;
  const rental = draft.rental;
  const value = draft.payment;
  const set = (payment: Payment | null) => setDraft({ ...draft, payment });
  const { format } = useApp();
  const first = usable.find((a) => a.isDefault) ?? usable[0];
  const ready = usable.filter((a) => a.status === 'ready');
  const account = value?.paymentAccountId ?? (ready.find((a) => a.isDefault) ?? ready[0])?.id;
  const own = useBootSession().data?.currency ?? null;
  const listed = first?.currencies.map((c) => c.toUpperCase()) ?? [];
  const fresh = own === null ? null : listed.length === 0 || listed.includes(own) ? own : (listed[0] ?? own);
  const start = (): Payment | null => (first && fresh ? { price: null, deposit: null, paymentAccountId: first.id, holdSeconds: 900, refundFullHoursBefore: null, chargeRestHoursBefore: null } : null);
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
        {accounts.data && (value ? !account : usable.length === 0) ? (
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
            {account ? (
              <FieldRow label={t('calendars.editor.payments.account')} htmlFor="pay-account">
                <Select value={account} onValueChange={(paymentAccountId) => set({ ...value, paymentAccountId })}>
                  <SelectTrigger id="pay-account" className="w-full sm:w-72">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {!usable.some((a) => a.id === account) ? <SelectItem value={account}>{t('calendars.editor.payments.savedAccount')}</SelectItem> : null}
                    {usable.map((a) => (
                      <SelectItem key={a.id} value={a.id}>
                        {a.name === null ? t('calendars.editor.payments.accountName', { provider: a.provider, id: a.providerAccountId }) : paymentAccountNames(usable)(a)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FieldRow>
            ) : null}
            <FieldRow label={t('calendars.editor.payments.price')} htmlFor="pay-price" error={rental ? null : noPrice}>
              <MoneyInput id="pay-price" className="w-40" value={value.price?.amountMicros ?? null} currency={currency} onChange={(m) => set({ ...value, price: m === null ? null : { amountMicros: m, currency } })} />
            </FieldRow>
            <FieldRow label={t('calendars.editor.payments.deposit')} htmlFor="pay-deposit">
              <MoneyInput id="pay-deposit" className="w-40" value={value.deposit?.amountMicros ?? null} currency={currency} onChange={(m) => set({ ...value, deposit: m === null ? null : { amountMicros: m, currency } })} />
            </FieldRow>
          </>
        ) : null}
      </EditorGroup>
      <EditorGroup title={t('calendars.editor.payments.product')}>
        <ListedPicker
          of={PRODUCTS}
          value={draft.productId}
          onChange={(productId) => setDraft({ ...draft, productId })}
          label={t('calendars.editor.payments.product')}
          none={t('calendars.editor.payments.noProduct')}
          only={(product) => oncePrice(product) !== undefined}
          hint={(product) => {
            const price = oncePrice(product);
            return price && format.micros(price.amountMicros, price.currency);
          }}
          className="sm:w-96"
          testId="pay-product"
        />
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
            <FieldRow label={t('calendars.editor.payments.perHour')} htmlFor="pay-per-hour" error={error?.fieldMessage('rental.perHour') ?? noPrice}>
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

type ReminderRule = Cal['reminders'][number];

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

const messageInput = (m: Message) => ({ ...wordsInput(m), ...(m.from ? { from: m.from } : {}), ...(m.subject ? { subject: m.subject } : {}) });
const emailMessage = (body: string): Message => ({ channel: 'email', channelAccountId: null, from: null, subject: null, body, ...NO_TEMPLATE });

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
              <ChannelSelect value={c.channel} onChange={(channel) => setRow(i, { ...c, ...NO_TEMPLATE, channel, channelAccountId: null, ...(channel === 'email' ? {} : { subject: null, from: null }) })} label={t('calendars.editor.notify.channel', { n: i + 1 })} testId={`${idPrefix}-${i}-channel`} />
              <ChannelAccountPicker channel={c.channel} value={c.channelAccountId} onChange={(channelAccountId) => setRow(i, { ...c, ...NO_TEMPLATE, channelAccountId })} label={t('calendars.editor.notify.account', { n: i + 1 })} />
              <Button size="icon-sm" variant="ghost" className="ms-auto" aria-label={t('calendars.editor.notify.remove', { n: i + 1 })} onClick={() => onChange(messages.filter((_, j) => j !== i))}>
                <Icon icon={Trash2} size="sm" />
              </Button>
            </div>
            {c.channel === 'email' ? <Input aria-label={t('calendars.editor.notify.subject', { n: i + 1 })} placeholder={t('calendars.editor.notify.subjectPlaceholder')} value={c.subject ?? ''} onChange={(e) => setRow(i, { ...c, subject: e.target.value || null })} /> : null}
            <MessageText value={c} onChange={(next) => setRow(i, { ...c, ...next })} label={t('calendars.editor.notify.body', { n: i + 1 })} testId={`${idPrefix}-${i}`} />
          </div>
        ))}
      </div>
      <Button size="sm" variant="ghost" className="self-start" onClick={() => onChange([...messages, emailMessage(defaultBody)])} data-testid={`${idPrefix}-add`}>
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
  const forCustomers = useCustomerWords();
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
  const own = (key: 'cancellations' | 'reschedules', body: string) => (on: boolean) => set({ ...value, [key]: on ? [emailMessage(body)] : null });
  const follow = value.followUp;
  const unit = follow ? unitOf(follow.minutesAfter) : 'days';
  return (
    <>
      <EditorGroup title={t('calendars.editor.notify.booked')}>
        <Refused error={error} />
        <MessageList messages={value.confirmations} onChange={(confirmations) => set({ ...value, confirmations })} idPrefix="confirmation" defaultBody={forCustomers('calendars.editor.notify.defaultBody')} empty={t('calendars.editor.notify.noBooked')} />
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
            {...(list === null ? { description: t(value.confirmations.length ? 'calendars.editor.notify.standardText' : 'calendars.editor.notify.noneOwn') } : {})}
            aside={
              <>
                <Label htmlFor={`notify-own-${key}`}>{t('calendars.editor.notify.ownText')}</Label>
                <Switch id={`notify-own-${key}`} checked={list !== null} onCheckedChange={own(key, forCustomers(words.body))} aria-label={`${title}: ${t('calendars.editor.notify.ownText')}`} data-testid={`notify-own-${key}`} />
              </>
            }
          >
            {list !== null ? <MessageList messages={list} onChange={(next) => set({ ...value, [key]: next })} idPrefix={key === 'cancellations' ? 'cancellation' : 'reschedule'} defaultBody={forCustomers(words.body)} empty={t('calendars.editor.notify.noneOwn')} /> : null}
          </EditorGroup>
        );
      })}
      {children}
      <EditorGroup
        title={t('calendars.editor.notify.followUp')}
        aside={<Switch checked={follow !== null} onCheckedChange={(on) => set({ ...value, followUp: on ? { minutesAfter: 1440, messages: [emailMessage(forCustomers('calendars.editor.notify.followUpBody'))] } : null })} aria-label={t('calendars.editor.notify.followUp')} data-testid="notify-follow-up" />}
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
            <MessageList messages={follow.messages} onChange={(messages) => set({ ...value, followUp: { ...follow, messages } })} idPrefix="follow-up" defaultBody={forCustomers('calendars.editor.notify.followUpBody')} empty={t('calendars.editor.notify.noneOwn')} />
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
  const forCustomers = useCustomerWords();
  const { error, run } = useSectionChange();
  const saved = { reminders: cal.reminders, window: cal.reminderWindow };
  const { value, set: setDraft, dirty, begin, committed } = useDraft(saved);
  const write = async () => {
    const at = begin();
    const ok = await run('calendars.reminders.set', { calendarId: cal.id, reminders: value.reminders.map((r) => ({ minutesBefore: r.minutesBefore, confirm: r.confirm, ...wordsInput(r) })), window: value.window }, cal.name);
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
                <ChannelSelect value={r.channel} onChange={(channel) => setRow(i, { ...r, ...NO_TEMPLATE, channel, channelAccountId: null })} label={t('calendars.extras.channel', { n: i + 1 })} testId={`reminder-${i}-channel`} />
                <ChannelAccountPicker channel={r.channel} value={r.channelAccountId} onChange={(channelAccountId) => setRow(i, { ...r, ...NO_TEMPLATE, channelAccountId })} label={t('calendars.extras.account', { n: i + 1 })} testId={`reminder-${i}-account`} />
                <Button size="icon-sm" variant="ghost" className="ms-auto" aria-label={t('calendars.extras.removeReminder', { n: i + 1 })} onClick={() => setDraft({ ...value, reminders: value.reminders.filter((_, j) => j !== i) })}>
                  <Icon icon={Trash2} size="sm" />
                </Button>
              </div>
              <MessageText value={r} onChange={(next) => setRow(i, { ...r, ...next })} label={t('calendars.extras.message', { n: i + 1 })} testId={`reminder-${i}`} />
              <AskToConfirm value={r} confirm={r.confirm} onChange={(confirm) => setRow(i, { ...r, confirm })} testId={`reminder-${i}`} />
            </div>
          );
        })}
      </div>
      <Button size="sm" variant="ghost" className="self-start" onClick={() => setDraft({ ...value, reminders: [...value.reminders, { minutesBefore: 1440, channel: 'email', channelAccountId: null, body: forCustomers('calendars.extras.defaultBody'), confirm: false, ...NO_TEMPLATE }] })} data-testid="reminder-add">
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
