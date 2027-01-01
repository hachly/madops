// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Input, Tabs, TabsContent, TabsList, TabsTrigger, cn, fold, rankCommands } from '@mados/ui';
import { ChevronDown, Maximize2, Minimize2, Plus, Puzzle, Search, X, Zap, type LucideIcon } from 'lucide-react';
import { useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { useOfferedApps } from '../../account/offered-apps.tsx';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { keywords, type MessageKey } from '../../i18n/translator.ts';
import { groupWords, STEP_CHOICES, STEP_GROUPS, TRIGGER_CHOICES, TRIGGER_GROUPS, triggerGroupWords, type StepChoice, type TriggerChoice } from './steps.ts';
import type { TriggerKind } from './types.ts';

interface Entry {
  id: string;
  label: string;
  icon: LucideIcon;
  group: string;
  needs?: string;
  keywords?: readonly string[];
}

interface PickerTab {
  id: string;
  label: string;
  entries: readonly Entry[];
  groups: readonly { id: string; label: string }[];
  empty: string;
}

interface TestIds {
  panel: string;
  search: string;
  entry: string;
}

const RECENT_MAX = 5;
const APP_PREFIX = 'app:';

function readRecent(key: string): string[] {
  try {
    const raw = window.localStorage.getItem(key);
    const list: unknown = raw ? JSON.parse(raw) : [];
    return Array.isArray(list) ? list.filter((x): x is string => typeof x === 'string').slice(0, RECENT_MAX) : [];
  } catch {
    return [];
  }
}

function remember(key: string, id: string): void {
  try {
    window.localStorage.setItem(key, JSON.stringify([id, ...readRecent(key).filter((x) => x !== id)].slice(0, RECENT_MAX)));
  } catch {
  }
}

const ROW = '[data-picker-row]';

function PickerPanel({
  title,
  icon,
  tabs,
  searchLabel,
  recentKey,
  onPick,
  onClose,
  testIds,
}: {
  title: string;
  icon: LucideIcon;
  tabs: readonly PickerTab[];
  searchLabel: string;
  recentKey: string;
  onPick: (entryId: string) => void;
  onClose: () => void;
  testIds: TestIds;
}) {
  const { t } = useApp();
  const [tab, setTab] = useState(tabs[0]?.id ?? '');
  const [query, setQuery] = useState('');
  const [wide, setWide] = useState(false);
  const [closed, setClosed] = useState<ReadonlySet<string>>(() => new Set());
  const [recent] = useState(() => readRecent(recentKey));
  const box = useRef<HTMLElement>(null);
  const [opener] = useState<HTMLElement | null>(() => (document.activeElement instanceof HTMLElement && document.activeElement !== document.body ? document.activeElement : null));

  const close = () => {
    const back = opener;
    onClose();
    if (back) window.requestAnimationFrame(() => (back.isConnected ? back.focus({ preventScroll: true }) : undefined));
  };
  const pick = (id: string) => {
    if (!id.startsWith(APP_PREFIX)) remember(recentKey, id);
    onPick(id);
  };

  const q = fold(query.trim());
  const atWordStart = (e: Entry) =>
    [e.label, ...(e.keywords ?? [])].some((words) => {
      const label = fold(words);
      for (let at = label.indexOf(q); at >= 0; at = label.indexOf(q, at + 1)) if (at === 0 || !/[\p{L}\p{N}]/u.test(label[at - 1] ?? '')) return true;
      return false;
    });
  const searched = (entries: readonly Entry[]): Entry[] => {
    const ranked = rankCommands(entries, query);
    return q && ranked.some(atWordStart) ? ranked.filter(atWordStart) : ranked;
  };

  const onKeyDown = (e: KeyboardEvent<HTMLElement>) => {
    if (e.key === 'Escape') {
      e.stopPropagation();
      close();
      return;
    }
    if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(e.key)) return;
    const rows = [...(box.current?.querySelectorAll<HTMLElement>(`[role="tabpanel"][data-state="active"] ${ROW}`) ?? [])];
    if (rows.length === 0) return;
    const target = e.target as HTMLElement;
    const at = rows.indexOf(target);
    const fromSearch = target.matches('input');
    if (fromSearch && e.key !== 'ArrowDown') return;
    e.preventDefault();
    const next = e.key === 'Home' ? 0 : e.key === 'End' ? rows.length - 1 : fromSearch || at < 0 ? 0 : e.key === 'ArrowDown' ? Math.min(at + 1, rows.length - 1) : at - 1;
    if (next < 0) box.current?.querySelector<HTMLElement>('input[type="search"]')?.focus();
    else rows[next]?.focus();
  };

  return (
    <aside
      ref={box}
      className={cn('flex shrink-0 flex-col border-s border-border bg-surface max-md:absolute max-md:inset-0 max-md:z-10 max-md:w-auto max-md:border-s-0', wide ? 'w-160' : 'w-96')}
      aria-label={title}
      data-testid={testIds.panel}
      onKeyDown={onKeyDown}
    >
      <div className="flex h-pane-header items-center gap-2 border-b border-border px-4">
        <Icon icon={icon} size="sm" className="text-text-muted" />
        <h2 className="min-w-0 flex-1 truncate text-heading text-text">{title}</h2>
        <Button size="icon-sm" variant="ghost" className="max-md:hidden" aria-label={t(wide ? 'automation.picker.collapse' : 'automation.picker.expand')} aria-pressed={wide} onClick={() => setWide((w) => !w)}>
          <Icon icon={wide ? Minimize2 : Maximize2} size="sm" />
        </Button>
        <Button size="icon-sm" variant="ghost" aria-label={t('shell.close')} onClick={close} data-testid={`${testIds.panel}-close`}>
          <Icon icon={X} size="sm" />
        </Button>
      </div>
      <div className="relative px-4 pt-3">
        <Icon icon={Search} size="sm" className="pointer-events-none absolute start-6 top-1/2 mt-1.5 -translate-y-1/2 text-text-muted" />
        <Input type="search" autoFocus className="ps-8" aria-label={searchLabel} placeholder={searchLabel} value={query} onChange={(e) => setQuery(e.target.value)} data-testid={testIds.search} />
      </div>
      <Tabs value={tab} onValueChange={setTab} className="flex min-h-0 flex-1 flex-col">
        <TabsList className="px-4">
          {tabs.map((x) => (
            <TabsTrigger key={x.id} value={x.id} data-testid={`${testIds.panel}-tab-${x.id}`}>
              {x.label}
            </TabsTrigger>
          ))}
        </TabsList>
        {tabs.map((x, tabIndex) => {
          const found = searched(x.entries);
          const recentRows = tabIndex === 0 && !q ? recent.flatMap((id) => tabs.flatMap((tb) => tb.entries).filter((e) => e.id === id).slice(0, 1)) : [];
          const sections = [
            ...(recentRows.length ? [{ id: 'recent', label: t('automation.picker.group.recent'), rows: recentRows, recent: true }] : []),
            ...x.groups.map((g) => ({ id: g.id, label: g.label, rows: found.filter((e) => e.group === g.id), recent: false })).filter((s) => s.rows.length > 0),
          ];
          return (
            <TabsContent key={x.id} value={x.id} className="min-h-0 flex-1 overflow-y-auto px-2 pb-4">
              {x.entries.length === 0 ? <p className="px-2 py-3 text-small text-text-muted">{x.empty}</p> : null}
              {x.entries.length > 0 && sections.length === 0 ? <p className="px-2 py-3 text-small text-text-muted">{t('automation.picker.none')}</p> : null}
              {sections.map((s) => {
                const open = q !== '' || !closed.has(s.id);
                const listId = `picker-${testIds.panel}-${x.id}-${s.id}`;
                return (
                  <section key={s.id} className="pt-2">
                    <button
                      type="button"
                      data-picker-row=""
                      aria-expanded={open}
                      aria-controls={listId}
                      aria-label={t('automation.picker.toggleGroup', { group: s.label })}
                      onClick={() => setClosed((now) => (now.has(s.id) ? new Set([...now].filter((g) => g !== s.id)) : new Set([...now, s.id])))}
                      className="flex h-control w-full items-center gap-2 rounded-sm px-2 text-caption text-text-muted outline-none hover:bg-hover focus-visible:bg-hover"
                    >
                      <span className="flex-1 text-start">{s.label}</span>
                      <Icon icon={ChevronDown} size="xs" className={cn('transition-transform', open ? '' : '-rotate-90 rtl:rotate-90')} />
                    </button>
                    {open ? (
                      <div role="listbox" id={listId} aria-label={s.label} className="flex flex-col">
                        {s.rows.map((e) => (
                          <button
                            key={e.id}
                            type="button"
                            role="option"
                            aria-selected={false}
                            aria-disabled={e.needs ? true : undefined}
                            data-picker-row=""
                            onClick={() => (e.needs ? undefined : pick(e.id))}
                            className={cn('flex min-h-row w-full items-center gap-3 rounded-sm px-2 text-start text-body outline-none', e.needs ? 'cursor-not-allowed text-text-muted' : 'text-text hover:bg-hover focus-visible:bg-hover')}
                            data-testid={`${testIds.entry}${s.recent ? 'recent-' : ''}${e.id}`}
                          >
                            <span className="flex size-7 shrink-0 items-center justify-center rounded-md bg-chip text-text-secondary">
                              <Icon icon={e.icon} size="sm" />
                            </span>
                            <span className="flex min-w-0 flex-1 flex-col">
                              <span className="truncate">{e.label}</span>
                              {e.needs ? <span className="truncate text-caption text-text-muted">{e.needs}</span> : null}
                            </span>
                          </button>
                        ))}
                      </div>
                    ) : null}
                  </section>
                );
              })}
            </TabsContent>
          );
        })}
      </Tabs>
    </aside>
  );
}

type AppSteps = ToolOutput<'workflows.app-steps.list'>['apps'][number];

function useAppSteps(): readonly AppSteps[] {
  const apps = useToolQuery('workflows.app-steps.list', {});
  return useMemo(() => apps.data?.apps ?? [], [apps.data]);
}

const appEntryId = (app: number, item: number) => `${APP_PREFIX}${app}:${item}`;
function appEntry(id: string): { app: number; item: number } | null {
  const [app, item] = id.slice(APP_PREFIX.length).split(':').map(Number);
  return id.startsWith(APP_PREFIX) && app !== undefined && item !== undefined && Number.isInteger(app) && Number.isInteger(item) ? { app, item } : null;
}

const NEEDS_TRIGGER: Readonly<Record<string, { kinds: (kind: string) => boolean; words: MessageKey }>> = {
  'appointment-note': { kinds: (k) => k.startsWith('appointment.'), words: 'automation.picker.needs.appointment' },
  'linear-issue': { kinds: (k) => k.startsWith('ticket.') || k.startsWith('linear.'), words: 'automation.picker.needs.ticket' },
  'comment-reply': { kinds: (k) => k === 'social-comment.received', words: 'automation.picker.needs.comment' },
};

export function triggerNeed(choiceId: string, triggerKinds: readonly string[]): MessageKey | null {
  const need = NEEDS_TRIGGER[choiceId];
  return need && !triggerKinds.some(need.kinds) ? need.words : null;
}

export function ActionPicker({ onChoose, onClose, triggerKinds = [] }: { onChoose: (choice: StepChoice) => void; onClose: () => void; triggerKinds?: readonly string[] }) {
  const { t } = useApp();
  const apps = useAppSteps();
  const { accountScope } = useApi();
  const { offers, probe } = useOfferedApps(true);
  const choices = (STEP_CHOICES as readonly StepChoice[]).filter((c) => offers(c.app ?? '') && c.unlisted !== true && (accountScope || c.kind !== 'copy-contact'));
  const template = choices.find((c) => c.kind === 'app-action');
  const tabs: PickerTab[] = [
    {
      id: 'actions',
      label: t('automation.picker.actions'),
      entries: choices
        .filter((c) => c.group !== 'apps')
        .map((c) => {
          const needs = triggerNeed(c.id, triggerKinds);
          return { id: c.id, label: t(c.label), icon: c.icon, group: c.group, keywords: keywords(t(`automation.picker.words.action.${c.id}` as MessageKey)), ...(needs ? { needs: t(needs) } : {}) };
        }),
      groups: STEP_GROUPS.map((g) => ({ id: g, label: t(groupWords(g)) })),
      empty: t('automation.picker.none'),
    },
    {
      id: 'apps',
      label: t('automation.picker.apps'),
      entries: apps.flatMap((a, i) => a.actions.map((x, j) => ({ id: appEntryId(i, j), label: x.name, icon: Puzzle, group: `app-${i}` }))),
      groups: apps.map((a, i) => ({ id: `app-${i}`, label: a.name })),
      empty: t('automation.picker.noApps'),
    },
  ];
  const choose = (id: string) => {
    const at = appEntry(id);
    const app = at ? apps[at.app] : undefined;
    const action = at ? app?.actions[at.item] : undefined;
    if (app && action && template) {
      onChoose({ ...template, make: () => ({ kind: 'app-action', appId: app.appId, action: action.key, fields: Object.fromEntries(action.fields.map((f) => [f, ''])) }) });
      return;
    }
    const choice = choices.find((c) => c.id === id);
    if (choice) onChoose(choice);
  };
  return (
    <>
      {probe}
      <PickerPanel
        title={t('automation.picker.addAction')}
        icon={Plus}
        tabs={tabs}
        searchLabel={t('automation.picker.searchActions')}
        recentKey="madops.workflows.recent-actions"
        onPick={choose}
        onClose={onClose}
        testIds={{ panel: 'add-step-menu', search: 'add-step-search', entry: 'add-step-' }}
      />
    </>
  );
}

export interface TriggerPick {
  kind: string;
  options: Record<string, unknown>;
}

export function TriggerPicker({ kinds, onChoose, onClose }: { kinds: readonly TriggerKind[]; onChoose: (pick: TriggerPick) => void; onClose: () => void }) {
  const { t } = useApp();
  const apps = useAppSteps();
  const listed = new Set(kinds.map((k) => k.kind));
  const { offers, probe } = useOfferedApps(true);
  const offered = (c: TriggerChoice) => (kinds.length === 0 || listed.has(c.kind)) && offers(c.kind.split('.')[0] ?? '');
  const named = new Set(TRIGGER_CHOICES.map((c) => c.kind));
  const others = kinds.filter((k) => !named.has(k.kind));
  const tabs: PickerTab[] = [
    {
      id: 'triggers',
      label: t('automation.picker.triggers'),
      entries: [
        ...TRIGGER_CHOICES.filter((c) => c.group !== 'apps' && offered(c)).map((c) => ({ id: c.id, label: t(c.label), icon: c.icon, group: c.group, keywords: keywords(t(`automation.picker.words.trigger.${c.id}` as MessageKey)) })),
        ...others.map((k) => ({ id: `kind:${k.kind}`, label: k.description, icon: Zap, group: 'other' })),
      ],
      groups: TRIGGER_GROUPS.map((g) => ({ id: g, label: t(triggerGroupWords(g)) })),
      empty: t('automation.picker.none'),
    },
    {
      id: 'apps',
      label: t('automation.picker.apps'),
      entries: kinds.length === 0 || listed.has('app.event') ? apps.flatMap((a, i) => a.triggers.map((x, j) => ({ id: appEntryId(i, j), label: x.name, icon: Puzzle, group: `app-${i}` }))) : [],
      groups: apps.map((a, i) => ({ id: `app-${i}`, label: a.name })),
      empty: t('automation.picker.noAppTriggers'),
    },
  ];
  const choose = (id: string) => {
    const choice = TRIGGER_CHOICES.find((c) => c.id === id);
    const at = appEntry(id);
    const app = at ? apps[at.app] : undefined;
    const event = at ? app?.triggers[at.item] : undefined;
    if (app && event) onChoose({ kind: 'app.event', options: { appId: app.appId, key: event.key } });
    else if (id.startsWith('kind:')) onChoose({ kind: id.slice('kind:'.length), options: {} });
    else if (choice) onChoose({ kind: choice.kind, options: { ...choice.options, ...choice.starts } });
  };
  return (
    <>
      {probe}
      <PickerPanel
        title={t('automation.picker.addTrigger')}
        icon={Zap}
        tabs={tabs}
        searchLabel={t('automation.picker.searchTriggers')}
        recentKey="madops.workflows.recent-triggers"
        onPick={choose}
        onClose={onClose}
        testIds={{ panel: 'trigger-picker', search: 'trigger-picker-search', entry: 'trigger-choice-' }}
      />
    </>
  );
}
