// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Badge,
  Button,
  Dialog,
  DialogContent,
  EmptyState,
  FieldRow,
  Icon,
  Input,
  Menu,
  MenuContent,
  MenuItem,
  MenuLabel,
  MenuTrigger,
  Mono,
  Notice,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Skeleton,
  Switch,
  Textarea,
  cn,
} from '@mados/ui';
import { ArrowLeft, ChevronRight, History, ListTree, Mic, Plus, Trash2, Upload } from 'lucide-react';
import { useRef, useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useOfficeHours } from '../../automation/calendars/office-hours.tsx';
import { useOpeningHours, windowsFor } from '../../automation/calendars/opening-hours.ts';
import { useLeaveGuard } from '../../shared/leave-guard.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { OpenTimes } from '../../shared/open-times.tsx';
import { ZonePicker } from '../../shared/zone-picker.tsx';
import { base64Of } from '../../conversations/composer.tsx';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from '../../settings/access.tsx';
import { SettingsCard, SettingsList, SettingsSection } from '../../settings/section.tsx';
import { numberLabel, ownName, type PhoneNumber } from '../phone/types.ts';
import { TargetPicker, TargetText, targetComplete, type Target } from '../phone/target-picker.tsx';
import { displayPhone } from '@mados/shared/phone';
import { useWholeList } from '../../shared/pages.tsx';

interface Upload {
  fileName: string;
  contentType: string;
  contentBase64: string;
}

const DAYS = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'] as const;
type Day = (typeof DAYS)[number];

interface OpenWindow {
  opens: string;
  closes: string;
}

export interface Hours {
  timeZone: string;
  weekly: { day: Day; windows: OpenWindow[] }[];
  exceptions: { date: string; windows: OpenWindow[] }[];
}

interface PhoneMenu {
  greeting: { text?: string; audio?: Upload };
  options: { key: string; target: Target }[];
  holdMusic: boolean;
  retries: number;
  noInput: Target;
  hours: Hours | null;
  outsideHours: Target | null;
}

interface Ivr {
  id: string;
  numberId: string;
  name: string;
  answers: boolean;
  draft: PhoneMenu;
  live: PhoneMenu | null;
  liveVersion: number | null;
  versions: { version: number; publishedAt: string }[];
}

const KEYS = ['1', '2', '3', '4', '5', '6', '7', '8', '9', '0', '*', '#'] as const;
const READS = ['ivr.list', 'phone-numbers.list'] as const;

function canonical(value: unknown): string {
  if (Array.isArray(value)) return `[${value.map(canonical).join(',')}]`;
  if (value !== null && typeof value === 'object') {
    const entries = Object.entries(value as Record<string, unknown>)
      .filter(([, v]) => v !== undefined)
      .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
    return `{${entries.map(([k, v]) => `${JSON.stringify(k)}:${canonical(v)}`).join(',')}}`;
  }
  return JSON.stringify(value);
}

const sameMenu = (a: PhoneMenu | null, b: PhoneMenu | null) => canonical(a) === canonical(b);

const openedFrom = (ivr: Ivr, menus: readonly Ivr[], numbers: readonly PhoneNumber[]) =>
  canonical([menus.filter((m) => m.id !== ivr.id).map((m) => [m.draft, m.live]), numbers.map((n) => [n.routing.ring, n.routing.unanswered, n.routing.outsideHours])]).includes(ivr.id);

function stateOf(ivr: Ivr, menus: readonly Ivr[], numbers: readonly PhoneNumber[]): 'draft' | 'live' | 'changed' | 'replaced' {
  if (ivr.live === null) return 'draft';
  if (!ivr.answers && !openedFrom(ivr, menus, numbers)) return 'replaced';
  return sameMenu(ivr.draft, ivr.live) ? 'live' : 'changed';
}

function MenuState({ ivr, menus, numbers }: { ivr: Ivr; menus: readonly Ivr[]; numbers: readonly PhoneNumber[] }) {
  const { t } = useApp();
  const state = stateOf(ivr, menus, numbers);
  return (
    <Badge tone={state === 'live' ? 'success' : state === 'changed' ? 'warning' : 'neutral'} data-testid="ivr-state" data-state={state}>
      {state === 'live' ? t('messaging.ivr.state.live', { version: ivr.liveVersion ?? 0 }) : t(`messaging.ivr.state.${state}`)}
    </Badge>
  );
}

function NewMenuDialog({ open, onClose, numbers, onMade }: { open: boolean; onClose: () => void; numbers: readonly PhoneNumber[]; onMade: (id: string) => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [name, setName] = useState('');
  const [picked, setNumberId] = useState<string | null>(null);
  const numberId = picked ?? numbers[0]?.id ?? null;
  const [problem, setProblem] = useState<string | null>(null);
  const create = async () => {
    if (!numberId) return;
    setProblem(null);
    const made = await change({
      tool: 'ivr.create',
      input: { numberId, name: name.trim() },
      done: (m) => t('messaging.ivr.created', { name: m.name }),
      refresh: READS,
      onError: (error) => {
        setProblem(error.message);
        return true;
      },
    });
    if (made.ok) {
      setName('');
      onMade(made.value.id);
    }
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? undefined : onClose())}>
      <DialogContent title={t('messaging.ivr.new')} closeLabel={t('shell.close')} className="max-w-lg">
        <div className="flex flex-col gap-3">
          <FieldRow label={t('messaging.ivr.name')} htmlFor="ivr-name">
            <Input id="ivr-name" value={name} onChange={(e) => setName(e.target.value)} placeholder={t('messaging.ivr.namePlaceholder')} data-testid="ivr-name" />
          </FieldRow>
          <FieldRow label={t('messaging.ivr.number')}>
            <Select value={numberId ?? undefined} onValueChange={setNumberId}>
              <SelectTrigger aria-label={t('messaging.ivr.number')} data-testid="ivr-number">
                <SelectValue placeholder={t('messaging.ivr.pickNumber')} />
              </SelectTrigger>
              <SelectContent>
                {numbers.map((n) => (
                  <SelectItem key={n.id} value={n.id}>
                    {numberLabel(n.name, displayPhone(n.number), (name) => t('messaging.ivr.numberOption', { name, number: displayPhone(n.number) }))}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
          {numbers.length === 0 ? <p className="text-small text-text-muted">{t('messaging.ivr.noVoiceNumbers')}</p> : null}
          {problem ? <Notice tone="danger" title={t('messaging.ivr.refused')} description={problem} /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={!name.trim() || !numberId} onClick={() => void create()} data-testid="ivr-create">
              {t('messaging.ivr.create')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function HoursEditor({ hours, onChange, disabled }: { hours: Hours; onChange: (next: Hours) => void; disabled: boolean }) {
  const { t } = useApp();
  const business = useOpeningHours();
  const windowsOf = (day: Day) => hours.weekly.find((w) => w.day === day)?.windows ?? null;
  const setDay = (day: Day, windows: OpenWindow[] | null) => {
    const others = hours.weekly.filter((w) => w.day !== day);
    const weekly = windows && windows.length ? [...others, { day, windows }] : others;
    onChange({ ...hours, weekly: weekly.sort((a, b) => DAYS.indexOf(a.day) - DAYS.indexOf(b.day)) });
  };
  return (
    <div className="flex flex-col gap-3">
      <FieldRow label={t('messaging.ivr.timeZone')}>
        <ZonePicker id="ivr-zone" className="w-full sm:w-72" value={hours.timeZone} disabled={disabled} onChange={(timeZone) => onChange({ ...hours, timeZone })} label={t('messaging.ivr.timeZone')} />
      </FieldRow>
      <ul className="flex flex-col divide-y divide-border rounded-md border border-border">
        {DAYS.map((day) => {
          const windows = windowsOf(day);
          return (
            <li key={day} className="flex flex-col gap-2 px-3 py-2 sm:flex-row sm:items-center" data-testid="ivr-day">
              <label className="flex w-28 shrink-0 items-center gap-2 text-small text-text">
                <Switch checked={windows !== null} disabled={disabled} onCheckedChange={(on) => setDay(day, on ? windowsFor(day, hours, business.hours) : null)} aria-label={t(`messaging.ivr.day.${day}` as MessageKey)} />
                {t(`messaging.ivr.day.${day}` as MessageKey)}
              </label>
              {windows === null ? (
                <span className="text-small text-text-muted">{t('messaging.ivr.closed')}</span>
              ) : (
                <div className="flex flex-wrap items-center gap-2">
                  {windows.map((w, i) => (
                    <span key={i} className="flex items-center gap-1">
                      <OpenTimes className="w-28 font-mono" disabled={disabled} value={w} onChange={(next) => setDay(day, windows.map((x, n) => (n === i ? next : x)))} opens={t('messaging.ivr.opens')} closes={t('messaging.ivr.closes')} />
                      {windows.length > 1 ? (
                        <Button size="icon-sm" variant="ghost" disabled={disabled} aria-label={t('messaging.ivr.removeWindow')} onClick={() => setDay(day, windows.filter((_, n) => n !== i))}>
                          <Icon icon={Trash2} size="sm" />
                        </Button>
                      ) : null}
                    </span>
                  ))}
                  <Button size="icon-sm" variant="ghost" disabled={disabled} aria-label={t('messaging.ivr.addWindow')} onClick={() => setDay(day, [...windows, { opens: '13:00', closes: '17:00' }])}>
                    <Icon icon={Plus} size="sm" />
                  </Button>
                </div>
              )}
            </li>
          );
        })}
      </ul>
    </div>
  );
}

function Builder({ ivr, menus, numbers, readOnly, onBack }: { ivr: Ivr; menus: readonly Ivr[]; numbers: readonly PhoneNumber[]; readOnly: boolean; onBack: () => void }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const office = useOfficeHours();
  const [draft, setDraft] = useState<PhoneMenu>(ivr.draft);
  const [problem, setProblem] = useState<string | null>(null);
  const audioInput = useRef<HTMLInputElement>(null);
  const others = menus.filter((m) => m.id !== ivr.id).map((m) => ({ id: m.id, name: m.name }));
  const number = numbers.find((n) => n.id === ivr.numberId);
  const dirty = !sameMenu(draft, ivr.draft);
  const guard = useLeaveGuard(() => dirty);
  const incomplete = draft.options.find((o) => !targetComplete(o.target)) ?? null;
  const ready = !incomplete && targetComplete(draft.noInput) && (draft.outsideHours === null || targetComplete(draft.outsideHours));
  const state = stateOf(ivr, menus, numbers);
  const onError = (error: ToolCallError) => {
    setProblem(error.message);
    return true;
  };
  const set = (patch: Partial<PhoneMenu>) => setDraft({ ...draft, ...patch });
  const save = async () => {
    setProblem(null);
    const saved = await change({ tool: 'ivr.update', input: { id: ivr.id, menu: draft }, done: () => t('messaging.ivr.saved'), refresh: READS, onError });
    if (saved.ok) setDraft(saved.value.draft);
  };
  const publish = async () => {
    setProblem(null);
    await change({ tool: 'ivr.publish', input: { id: ivr.id }, done: (m) => t('messaging.ivr.published', { version: m.liveVersion ?? 0 }), refresh: READS, onError });
  };
  const restore = async (version: number) => {
    setProblem(null);
    const restored = await change({ tool: 'ivr.versions.restore', input: { id: ivr.id, version }, done: () => t('messaging.ivr.restored', { version }), refresh: READS, onError });
    if (restored.ok) setDraft(restored.value.draft);
  };
  const unpublish = async () => {
    setProblem(null);
    await change({ tool: 'ivr.unpublish', input: { id: ivr.id }, done: () => t('messaging.ivr.unpublished', { name: ivr.name }), refresh: READS, onError });
  };
  const remove = async () => {
    setProblem(null);
    const gone = await change({ tool: 'ivr.delete', input: { id: ivr.id }, done: () => t('messaging.ivr.deleted', { name: ivr.name }), refresh: READS, onError });
    if (gone.ok) onBack();
  };
  const nextKey = KEYS.find((k) => !draft.options.some((o) => o.key === k));
  const setOption = (i: number, patch: Partial<PhoneMenu['options'][number]>) => set({ options: draft.options.map((o, n) => (n === i ? { ...o, ...patch } : o)) });
  const pickAudio = async (file: File | undefined) => {
    if (!file) return;
    set({ greeting: { ...draft.greeting, audio: { fileName: file.name, contentType: file.type || 'audio/mpeg', contentBase64: await base64Of(file) } } });
  };
  const greetingText = draft.greeting.text ?? '';

  return (
    <SettingsSection width="form" data-testid="ivr-builder">
      {guard.question}
      <div className="flex flex-col gap-3 md:flex-row md:items-start md:justify-between">
        <div className="flex min-w-0 items-start gap-2">
          <Button size="icon-sm" variant="ghost" aria-label={t('messaging.ivr.back')} onClick={() => guard.ask(onBack)} data-testid="ivr-back">
            <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
          </Button>
          <div className="flex min-w-0 flex-col gap-0.5">
            <span className="flex flex-wrap items-center gap-2">
              <h2 className="truncate text-title-sm text-text">{ivr.name}</h2>
              <MenuState ivr={ivr} menus={menus} numbers={numbers} />
            </span>
            {number ? (
              <span className="flex items-center gap-2 text-small text-text-muted">
                <Mono className="text-mono-meta">{displayPhone(number.number)}</Mono>
                {ownName(number.name, number.number)}
              </span>
            ) : null}
          </div>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Button size="icon" variant="ghost" disabled={readOnly} aria-label={t('messaging.ivr.delete', { name: ivr.name })} onClick={() => void remove()} data-testid="ivr-delete">
            <Icon icon={Trash2} size="sm" />
          </Button>
          {ivr.live ? (
            <Button variant="ghost" disabled={readOnly} onClick={() => void unpublish()} data-testid="ivr-unpublish">
              {t('messaging.ivr.unpublish')}
            </Button>
          ) : null}
          {ivr.versions.length ? (
            <Menu>
              <MenuTrigger asChild>
                <Button variant="ghost" disabled={readOnly} data-testid="ivr-versions">
                  <Icon icon={History} size="sm" />
                  {t('messaging.ivr.versions')}
                </Button>
              </MenuTrigger>
              <MenuContent align="end">
                <MenuLabel>{t('messaging.ivr.restoreHint')}</MenuLabel>
                {[...ivr.versions].reverse().map((v) => (
                  <MenuItem key={v.version} onSelect={() => void restore(v.version)} data-testid="ivr-version">
                    <span className="flex w-full items-center justify-between gap-3">
                      <span>{t('messaging.ivr.version', { version: v.version })}</span>
                      <span className="text-caption text-text-muted">{v.version === ivr.liveVersion ? t('messaging.ivr.liveNow') : format.dateTime(new Date(v.publishedAt))}</span>
                    </span>
                  </MenuItem>
                ))}
              </MenuContent>
            </Menu>
          ) : null}
          {dirty ? (
            <>
              <Button variant="ghost" onClick={() => setDraft(ivr.draft)} data-testid="ivr-discard">
                {t('messaging.ivr.discard')}
              </Button>
              <Button variant="primary" disabled={readOnly || !ready} onClick={() => void save()} data-testid="ivr-save">
                {t('messaging.ivr.saveDraft')}
              </Button>
            </>
          ) : (
            <Button variant="primary" disabled={readOnly || state === 'live'} onClick={() => void publish()} data-testid="ivr-publish">
              {t('messaging.ivr.publish')}
            </Button>
          )}
        </div>
      </div>
      {dirty && !ready ? <p className="text-small text-text-muted">{t('messaging.ivr.finishTargets')}</p> : null}
      {problem ? <Notice tone="danger" title={t('messaging.ivr.refused')} description={problem} /> : null}

      <SettingsCard title={t('messaging.ivr.greeting')}>
        <div className="flex flex-col gap-4 px-6 py-5">
          <FieldRow label={t('messaging.ivr.greetingText')} htmlFor="ivr-greeting">
            <Textarea
              id="ivr-greeting"
              className="min-h-20"
              disabled={readOnly}
              value={greetingText}
              placeholder={t('messaging.ivr.greetingPlaceholder')}
              onChange={(e) => set({ greeting: { ...(draft.greeting.audio ? { audio: draft.greeting.audio } : {}), ...(e.target.value ? { text: e.target.value } : {}) } })}
              data-testid="ivr-greeting"
            />
          </FieldRow>
          <div className="flex flex-wrap items-center gap-2">
            {draft.greeting.audio ? (
              <span className="flex min-w-0 items-center gap-2 rounded-md border border-border px-2 py-1 text-small text-text">
                <Icon icon={Mic} size="sm" className="text-text-muted" />
                <span className="truncate">{draft.greeting.audio.fileName}</span>
                <Button
                  size="icon-sm"
                  variant="ghost"
                  disabled={readOnly}
                  aria-label={t('messaging.ivr.removeRecording')}
                  onClick={() => set({ greeting: draft.greeting.text === undefined ? {} : { text: draft.greeting.text } })}
                >
                  <Icon icon={Trash2} size="sm" />
                </Button>
              </span>
            ) : null}
            <Button size="sm" disabled={readOnly} onClick={() => audioInput.current?.click()} data-testid="ivr-recording">
              <Icon icon={Upload} size="sm" />
              {draft.greeting.audio ? t('messaging.ivr.replaceRecording') : t('messaging.ivr.uploadRecording')}
            </Button>
            <input ref={audioInput} type="file" accept=".mp3,.wav" className="sr-only" tabIndex={-1} aria-hidden onChange={(e) => void pickAudio(e.target.files?.[0]).then(() => (e.target.value = ''))} />
          </div>
        </div>
      </SettingsCard>

      <SettingsCard title={t('messaging.ivr.options')}>
        <div className="flex flex-col gap-2 px-6 py-4">
          {draft.options.length === 0 ? <p className="text-small text-text-muted">{t('messaging.ivr.noOptions')}</p> : null}
          <ul className="flex flex-col divide-y divide-border">
            {draft.options.map((o, i) => (
              <li key={i} className="flex flex-col gap-2 py-2 sm:flex-row sm:items-start" data-testid="ivr-option">
                <div className="flex items-center gap-2">
                  <span className="text-small text-text-muted">{t('messaging.ivr.press')}</span>
                  <Select value={o.key} disabled={readOnly} onValueChange={(key) => setOption(i, { key })}>
                    <SelectTrigger aria-label={t('messaging.ivr.key')} className="w-16 font-mono" data-testid="ivr-option-key">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {KEYS.filter((k) => k === o.key || !draft.options.some((x) => x.key === k)).map((k) => (
                        <SelectItem key={k} value={k}>
                          {k}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                  <Button size="icon-sm" variant="ghost" className="ms-auto sm:hidden" disabled={readOnly} aria-label={t('messaging.ivr.removeOption', { key: o.key })} onClick={() => set({ options: draft.options.filter((_, n) => n !== i) })}>
                    <Icon icon={Trash2} size="sm" />
                  </Button>
                </div>
                <div className="min-w-0 flex-1">
                  <TargetPicker id={`ivr-option-${i}`} label={t('messaging.ivr.optionGoesTo', { key: o.key })} value={o.target} menus={others} disabled={readOnly} onChange={(target) => setOption(i, { target })} />
                </div>
                <Button size="icon-sm" variant="ghost" className="hidden sm:inline-flex" disabled={readOnly} aria-label={t('messaging.ivr.removeOption', { key: o.key })} onClick={() => set({ options: draft.options.filter((_, n) => n !== i) })} data-testid="ivr-option-remove">
                  <Icon icon={Trash2} size="sm" />
                </Button>
              </li>
            ))}
          </ul>
          <Button size="sm" className="w-fit" disabled={readOnly || !nextKey} onClick={() => nextKey && set({ options: [...draft.options, { key: nextKey, target: { kind: 'voicemail' } }] })} data-testid="ivr-option-add">
            <Icon icon={Plus} size="sm" />
            {t('messaging.ivr.addOption')}
          </Button>
        </div>
      </SettingsCard>

      <SettingsCard title={t('messaging.ivr.noInputTitle')}>
        <div className="flex flex-col gap-4 px-6 py-5">
          <FieldRow label={t('messaging.ivr.retries')} htmlFor="ivr-retries">
            <Input
              id="ivr-retries"
              type="number"
              min={0}
              max={9}
              className="w-24 font-mono"
              disabled={readOnly}
              value={draft.retries}
              onChange={(e) => set({ retries: Math.max(0, Math.min(9, Number.parseInt(e.target.value || '0', 10) || 0)) })}
              data-testid="ivr-retries"
            />
          </FieldRow>
          <FieldRow label={t('messaging.ivr.noInput')}>
            <TargetPicker id="ivr-no-input" label={t('messaging.ivr.noInput')} value={draft.noInput} menus={others} disabled={readOnly} onChange={(noInput) => set({ noInput })} />
          </FieldRow>
          <label className="flex items-center gap-2 text-small text-text-secondary">
            <Switch checked={draft.holdMusic} disabled={readOnly} onCheckedChange={(holdMusic) => set({ holdMusic })} data-testid="ivr-hold-music" />
            {t('messaging.ivr.holdMusic')}
          </label>
        </div>
      </SettingsCard>

      <SettingsCard title={t('messaging.ivr.hours')}>
        <div className="flex flex-col gap-4 px-6 py-5">
          <label className="flex items-center gap-2 text-small text-text-secondary">
            <Switch
              checked={draft.hours !== null}
              disabled={readOnly}
              onCheckedChange={(on) => (on ? office.take((hours) => set({ hours, outsideHours: draft.outsideHours ?? { kind: 'voicemail' } })) : set({ hours: null, outsideHours: null }))}
              data-testid="ivr-hours"
            />
            {t('messaging.ivr.useHours')}
          </label>
          {office.question}
          {draft.hours ? (
            <>
              <HoursEditor hours={draft.hours} disabled={readOnly} onChange={(hours) => set({ hours })} />
              <FieldRow label={t('messaging.ivr.outsideHours')}>
                <TargetPicker id="ivr-outside" label={t('messaging.ivr.outsideHours')} value={draft.outsideHours ?? { kind: 'voicemail' }} menus={others} disabled={readOnly} onChange={(outsideHours) => set({ outsideHours })} />
              </FieldRow>
            </>
          ) : null}
        </div>
      </SettingsCard>
    </SettingsSection>
  );
}

export function PhoneMenusSection() {
  const { t } = useApp();
  const { refused } = useSettingsAccess();
  const readOnly = refused !== null;
  const list = useWholeList('ivr.list', 'menus', {});
  const numbersRead = useToolQuery('phone-numbers.list', {});
  const [openId, setOpenId] = useState<string | null>(null);
  const [adding, setAdding] = useState(false);
  const menus = list.data?.menus ?? [];
  const numbers = (numbersRead.data?.numbers ?? []).filter((n) => n.status === 'active' && n.abilities.includes('voice'));
  const open = menus.find((m) => m.id === openId) ?? null;

  return (
    <SettingsSection data-testid="settings-phone-menus">
      {open ? (
        <Builder key={`${open.id}:${canonical(open.draft)}`} ivr={open} menus={menus} numbers={numbersRead.data?.numbers ?? []} readOnly={readOnly} onBack={() => setOpenId(null)} />
      ) : (
        <>
          <SectionHeader
            title={t('settings.section.phone-menus')}
            actions={
              <Button variant="primary" disabled={readOnly} onClick={() => setAdding(true)} data-testid="ivr-new">
                <Icon icon={Plus} size="sm" />
                {t('messaging.ivr.new')}
              </Button>
            }
          />
          <ReadOnlyNotice />
          {list.error ? <ReadError error={list.error} onRetry={() => void list.refresh()} /> : null}
          <SettingsList>
          {list.loading && !list.data ? (
            <Skeleton className="m-4 h-16" />
          ) : menus.length === 0 ? (
            <EmptyState icon={ListTree} title={t('messaging.ivr.empty')} />
          ) : (
            <ul className="flex flex-col divide-y divide-border" aria-label={t('settings.section.phone-menus')}>
              {menus.map((m) => {
                const number = numbersRead.data?.numbers.find((n) => n.id === m.numberId);
                return (
                  <li key={m.id}>
                    <button type="button" className={cn('flex w-full items-center gap-3 px-4 py-3 text-start hover:bg-hover')} onClick={() => setOpenId(m.id)} data-testid="ivr-row">
                      <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                        <span className="flex flex-wrap items-center gap-2">
                          <span className="truncate text-body-medium text-text">{m.name}</span>
                          <MenuState ivr={m} menus={menus} numbers={numbersRead.data?.numbers ?? []} />
                        </span>
                        <span className="flex flex-wrap items-center gap-x-2 text-small text-text-muted">
                          {number ? <Mono className="text-mono-meta">{displayPhone(number.number)}</Mono> : null}
                          <span>{m.answers ? t('messaging.ivr.answers') : m.live && openedFrom(m, menus, numbersRead.data?.numbers ?? []) ? t('messaging.ivr.subMenu') : t('messaging.ivr.notAnswering')}</span>
                          <span>{t('messaging.ivr.optionCount', { count: m.draft.options.length })}</span>
                        </span>
                        {m.draft.options.length ? (
                          <span className="hidden truncate text-caption text-text-muted md:block">
                            {m.draft.options.slice(0, 3).map((o, i) => (
                              <span key={o.key}>
                                {i > 0 ? t('messaging.ivr.separator') : null}
                                {t('messaging.ivr.optionShort', { key: o.key })} <TargetText target={o.target} menus={menus} />
                              </span>
                            ))}
                          </span>
                        ) : null}
                      </span>
                      <Icon icon={ChevronRight} size="sm" className="shrink-0 text-text-muted rtl:-scale-x-100" />
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
          </SettingsList>
        </>
      )}
      <NewMenuDialog
        open={adding}
        onClose={() => setAdding(false)}
        numbers={numbers}
        onMade={(id) => {
          setAdding(false);
          setOpenId(id);
        }}
      />
    </SettingsSection>
  );
}
