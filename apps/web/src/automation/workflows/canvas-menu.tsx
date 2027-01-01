// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, FieldRow, Icon, Input, Kbd, Menu, MenuContent, MenuItem, MenuLabel, MenuSeparator, MenuTrigger, Popover, PopoverContent, PopoverTrigger, Textarea, cn, fold, isApple, shortcutLabel } from '@mados/ui';
import {
  ArrowDown,
  ArrowUp,
  Check,
  ChevronLeft,
  ClipboardPaste,
  Copy,
  CopyPlus,
  GitBranch,
  Keyboard,
  Maximize,
  Pencil,
  Plus,
  Power,
  Scissors,
  Search,
  SquareDashedMousePointer,
  StickyNote as StickyIcon,
  Trash2,
  Type,
  type LucideIcon,
} from 'lucide-react';
import { useEffect, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import { flushSync } from 'react-dom';
import { useOfferedApps } from '../../account/offered-apps.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { usePeople } from '../../shared/people.tsx';
import { useToast } from '../../shell/toasts.tsx';
import {
  addPath,
  afterStep,
  endPlace,
  fragmentOf,
  goneFrom,
  insertBefore,
  insertStep,
  insertSteps,
  isDefaultPath,
  moveStep,
  movePath,
  pasteSteps,
  PATH_KINDS,
  removeBranch,
  removeSteps,
  replaceStep,
  runOrder,
  setDisabled,
  type Place,
} from './graph.ts';
import { STICKY_FILL, stickyInput, type NotesChange } from './notes.tsx';
import { useBootSession } from '../../api/boot.ts';
import { useApi } from '../../api/api-context.tsx';
import { branchWords } from './summaries.ts';
import { groupWords, kindWords, STEP_CHOICES, STEP_GROUPS, stepsOf, type StepChoice } from './steps.ts';
import { STICKY_COLOURS, type Definition, type Step, type StickyColour, type WorkflowNotes } from './types.ts';
import type { Draft } from './use-draft.ts';
import { deletePathsQuestion, deleteQuestion, stepsGoneWith, type Ask } from './confirm.tsx';

const CLIPBOARD = 'madops.workflows.clipboard';

interface Clipboard {
  subAccountId: string;
  workflowId: string;
  steps: Step[];
}

function readClipboard(): Clipboard | null {
  try {
    const raw = window.localStorage.getItem(CLIPBOARD);
    const value: unknown = raw ? JSON.parse(raw) : null;
    if (typeof value !== 'object' || value === null) return null;
    const clip = value as Partial<Clipboard>;
    return typeof clip.subAccountId === 'string' && Array.isArray(clip.steps) && clip.steps.length > 0 ? (clip as Clipboard) : null;
  } catch {
    return null;
  }
}

function writeClipboard(clip: Clipboard): void {
  try {
    window.localStorage.setItem(CLIPBOARD, JSON.stringify(clip));
  } catch {
  }
}

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const LINKS = new Set(['id', 'next', 'target', 'body']);

export function withoutForeignIds(steps: readonly Step[], keep: (id: string) => boolean): { steps: Step[]; cleared: number } {
  let cleared = 0;
  const foreign = (v: unknown) => typeof v === 'string' && UUID.test(v) && !keep(v) && ++cleared > 0;
  const clean = (value: unknown, own: ReadonlySet<string>): unknown => {
    if (Array.isArray(value)) return value.filter((v) => !foreign(v)).map((v) => clean(v, NONE));
    if (typeof value !== 'object' || value === null) return value;
    const out: Record<string, unknown> = {};
    for (const [key, v] of Object.entries(value)) {
      if (own.has(key)) out[key] = v;
      else if (key === 'branches' && Array.isArray(v)) out[key] = v.map((b) => clean(b, BRANCH_LINKS));
      else if (!foreign(v)) out[key] = clean(v, NONE);
    }
    return out;
  };
  return { steps: steps.map((s) => clean(s, LINKS) as Step), cleared };
}
const NONE: ReadonlySet<string> = new Set();
const BRANCH_LINKS: ReadonlySet<string> = new Set(['id', 'next']);

export interface CanvasCommands {
  readOnly: boolean;
  canPaste: () => boolean;
  copy: (ids: readonly string[]) => void;
  cut: (ids: readonly string[]) => void;
  paste: (place?: Place) => void;
  duplicate: (ids: readonly string[]) => void;
  remove: (ids: readonly string[]) => void;
  switchOff: (ids: readonly string[], off: boolean) => void;
  move: (id: string, direction: 'up' | 'down') => void;
  canMove: (id: string, direction: 'up' | 'down') => boolean;
  insert: (where: 'before' | 'after', id: string, choice: StepChoice) => void;
  addAt: (place: Place, choice: StepChoice) => void;
  copyBranch: (id: string) => void;
  edit: (id: string) => void;
  rename: (id: string, name: string) => void;
  addPath: (id: string) => void;
  renamePath: (id: string, branchId: string, name: string) => void;
  movePath: (id: string, branchId: string, direction: 'up' | 'down') => void;
  removePath: (id: string, branchId: string) => void;
  stepNote: (id: string, text: string | null) => void;
  addSticky: () => void;
  stickyText: (id: string, text: string) => void;
  stickyColour: (id: string, colour: StickyColour) => void;
  removeSticky: (id: string) => void;
  selectAll: () => void;
  undo: () => void;
  redo: () => void;
}

export interface CommandsInput {
  draft: Draft;
  notes: WorkflowNotes;
  saveNotes: (change: NotesChange) => void;
  selection: ReadonlySet<string>;
  select: (ids: ReadonlySet<string>) => void;
  open: (id: string | null) => void;
  openId: string | null;
  readOnly: boolean;
  ask: Ask;
}

export function useCanvasCommands({ draft, notes, saveNotes, selection, select, open, openId, readOnly, ask }: CommandsInput): CanvasCommands {
  const api = useApi();
  const { data: session } = useBootSession();
  const scopeKey = api.accountScope ? session?.account.id : api.subAccountId;
  const clipboard = () => {
    const clip = readClipboard();
    if (!api.accountScope && clip?.steps.some((step) => step.kind === 'copy-contact')) return null;
    return clip;
  };
  const { t, format } = useApp();
  const toast = useToast();
  const { byId } = usePeople();
  const def = draft.definition;
  const stepOf = (id: string) => def.steps.find((s) => s.id === id);
  const lastOf = (ids: readonly string[]) => {
    const set = new Set(ids);
    const last = runOrder(def).filter((id) => set.has(id)).at(-1);
    return last === undefined ? undefined : stepOf(last);
  };
  const copy = (ids: readonly string[], said: 'copied' | 'cut' = 'copied') => {
    const steps = fragmentOf(def, new Set(ids));
    if (steps.length === 0) return;
    if (!scopeKey) return;
    writeClipboard({ subAccountId: scopeKey, workflowId: draft.workflow.id, steps });
    toast({ message: t(said === 'cut' ? 'automation.menu.cutCount' : 'automation.menu.copiedCount', { count: steps.length }) });
  };
  const gone = (ids: readonly string[]) => {
    select(new Set([...selection].filter((id) => !ids.includes(id))));
    if (openId !== null && ids.includes(openId)) open(null);
  };
  const goneWith = (ids: readonly string[], kept?: string) => goneFrom(def, removeSteps(def, ids, kept));
  const paste = (steps: readonly Step[], place: Place) => {
    let made: string[] = [];
    draft.edit((d) => {
      const out = pasteSteps(d, place, steps);
      made = out.ids;
      return out.definition;
    });
    select(new Set(made));
    return made;
  };
  const make = (choice: StepChoice): Step[] => stepsOf(choice, api.session.userId);
  const sticky = (change: (n: WorkflowNotes['sticky'][number]) => WorkflowNotes['sticky'][number] | null) =>
    saveNotes({ sticky: stickyInput(notes.sticky.flatMap((n) => change(n) ?? [])) });
  const step = (id: string, change: (s: Step) => Step) => {
    const s = stepOf(id);
    if (s) draft.edit((d) => replaceStep(d, change(s)));
  };

  return {
    readOnly,
    canPaste: () => !readOnly && Boolean(scopeKey) && clipboard() !== null,
    copy: (ids) => copy(ids),
    cut: (ids) => {
      if (readOnly) return;
      const all = goneWith(ids);
      copy(all, 'cut');
      draft.edit((d) => removeSteps(d, ids));
      gone(all);
    },
    paste: (place) => {
      const clip = clipboard();
      if (!clip || readOnly || !scopeKey) return;
      const foreign = clip.subAccountId !== scopeKey;
      const { steps, cleared } = foreign ? withoutForeignIds(clip.steps, (id) => byId(id) !== undefined) : { steps: clip.steps, cleared: 0 };
      const last = lastOf([...selection]);
      const made = paste(steps, place ?? (last ? afterStep(last) : endPlace(def)));
      toast({ message: cleared > 0 ? t('automation.menu.pastedElsewhere', { count: cleared }) : t('automation.menu.pasted', { count: made.length }) });
    },
    duplicate: (ids) => {
      const last = lastOf(ids);
      if (readOnly || !last) return;
      paste(fragmentOf(def, new Set(ids)), afterStep(last));
    },
    remove: (ids) => {
      if (readOnly || ids.length === 0) return;
      const go = (kept?: string) => {
        draft.edit((d) => removeSteps(d, ids, kept));
        gone(goneWith(ids, kept));
      };
      const only = ids.length === 1 ? stepOf(ids[0] ?? '') : undefined;
      const all = goneWith(ids);
      const paths = only?.branches?.some((b) => b.next) === true;
      if (!paths && all.every((id) => ids.includes(id))) return go();
      void ask(only && paths ? deletePathsQuestion(def, only, t, format.list) : deleteQuestion(def, all, t, format.list)).then((answer) => (answer ? go(typeof answer === 'string' ? answer : undefined) : undefined));
    },
    switchOff: (ids, off) => (readOnly ? undefined : draft.edit((d) => setDisabled(d, new Set(ids), off))),
    move: (id, direction) => (readOnly ? undefined : draft.edit((d) => moveStep(d, id, direction) ?? d)),
    canMove: (id, direction) => !readOnly && moveStep(def, id, direction) !== null,
    insert: (where, id, choice) => {
      const s = stepOf(id);
      if (readOnly || !s) return;
      const added = make(choice);
      const [first, second] = added;
      if (!first) return;
      draft.edit((d) => (where === 'after' ? insertSteps(d, afterStep(s), added) : second ? insertStep(insertBefore(d, id, first), afterStep(first), second) : insertBefore(d, id, first)));
      open(first.id);
    },
    addAt: (place, choice) => {
      if (readOnly) return;
      const added = make(choice);
      const first = added[0];
      if (!first) return;
      draft.edit((d) => insertSteps(d, place, added));
      open(first.id);
    },
    copyBranch: (id) => copy(goneWith([id])),
    edit: (id) => open(id),
    rename: (id, name) => step(id, (s) => ({ ...s, name })),
    addPath: (id) => step(id, addPath),
    renamePath: (id, branchId, name) => step(id, (s) => ({ ...s, branches: (s.branches ?? []).map((b) => (b.id === branchId ? { ...b, name } : b)) })),
    movePath: (id, branchId, direction) => step(id, (s) => movePath(s, branchId, direction) ?? s),
    removePath: (id, branchId) => {
      if (readOnly) return;
      const go = () => draft.edit((d) => removeBranch(d, id, branchId));
      const gone = stepsGoneWith(def, id, [branchId]);
      if (gone.length === 0) go();
      else void ask(deleteQuestion(def, gone, t, format.list)).then((yes) => (yes ? go() : undefined));
    },
    stepNote: (id, text) => saveNotes({ steps: { [id]: text } }),
    addSticky: () => saveNotes({ sticky: [...stickyInput(notes.sticky), { text: t('automation.notes.newSticky'), nearStepId: null }] }),
    stickyText: (id, text) => sticky((n) => (n.id === id ? { ...n, text } : n)),
    stickyColour: (id, colour) => sticky((n) => (n.id === id ? { ...n, color: colour } : n)),
    removeSticky: (id) => sticky((n) => (n.id === id ? null : n)),
    selectAll: () => select(new Set(def.steps.map((s) => s.id))),
    undo: () => void draft.undo(),
    redo: () => void draft.redo(),
  };
}

export type Shortcut = 'copy' | 'cut' | 'paste' | 'duplicate' | 'delete' | 'undo' | 'redo' | 'selectAll' | 'clear' | 'menu' | 'help';

const apple = () => isApple(typeof navigator === 'undefined' ? '' : navigator.platform || navigator.userAgent);

export function shortcutOf(e: { key: string; code?: string; metaKey: boolean; ctrlKey: boolean; altKey: boolean; shiftKey: boolean }): Shortcut | null {
  const mod = apple() ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
  const plain = !e.metaKey && !e.ctrlKey && !e.altKey;
  const key = e.key.toLowerCase();
  const letter = (l: string) => key === l || e.code === `Key${l.toUpperCase()}`;
  if (e.key === 'ContextMenu' || (plain && e.shiftKey && e.key === 'F10')) return 'menu';
  if (plain && !e.shiftKey && (e.key === 'Delete' || e.key === 'Backspace')) return 'delete';
  if (plain && e.key === 'Escape') return 'clear';
  if (plain && e.key === '?') return 'help';
  if (!mod || e.altKey) return null;
  if (letter('z')) return e.shiftKey ? 'redo' : 'undo';
  if (e.shiftKey) return null;
  if (letter('y') && !apple()) return 'redo';
  if (letter('c')) return 'copy';
  if (letter('x')) return 'cut';
  if (letter('v')) return 'paste';
  if (letter('d')) return 'duplicate';
  if (letter('a')) return 'selectAll';
  return null;
}

const KEYS: Record<'copy' | 'cut' | 'paste' | 'duplicate' | 'selectAll' | 'undo' | 'redo', string> = {
  copy: 'mod+c',
  cut: 'mod+x',
  paste: 'mod+v',
  duplicate: 'mod+d',
  selectAll: 'mod+a',
  undo: 'mod+z',
  redo: 'mod+shift+z',
};
const keyLabel = (name: keyof typeof KEYS) => shortcutLabel(KEYS[name], apple());

export function ShortcutsHelp({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  const { t } = useApp();
  const shift = shortcutLabel('shift', apple());
  const rows: [MessageKey, string[]][] = [
    ['automation.keys.menu', [t('automation.keys.rightClick'), shortcutLabel('shift+F10', apple())]],
    ['automation.keys.addToSelection', [t('automation.keys.click', { key: shift })]],
    ['automation.keys.box', [t('automation.keys.drag', { key: shift })]],
    ['automation.keys.selectAll', [keyLabel('selectAll')]],
    ['automation.menu.copy', [keyLabel('copy')]],
    ['automation.menu.cut', [keyLabel('cut')]],
    ['automation.menu.paste', [keyLabel('paste')]],
    ['automation.menu.duplicate', [keyLabel('duplicate')]],
    ['automation.menu.delete', [t('automation.keys.deleteShort'), t('automation.keys.deleteKey')]],
    ['automation.keys.undo', [keyLabel('undo')]],
    ['automation.keys.redo', [keyLabel('redo')]],
    ['automation.keys.clear', [t('automation.keys.escKey')]],
    ['automation.keys.help', ['?']],
  ];
  return (
    <Popover open={open} onOpenChange={onOpenChange}>
      <PopoverTrigger asChild>
        <Button size="icon-sm" variant="ghost" aria-label={t('automation.keys.title')} data-testid="canvas-shortcuts">
          <Icon icon={Keyboard} size="sm" />
        </Button>
      </PopoverTrigger>
      <PopoverContent align="start" side="top" className="w-80" data-testid="canvas-shortcuts-help">
        <h2 className="pb-2 text-body-medium text-text">{t('automation.keys.title')}</h2>
        <dl className="flex flex-col gap-1.5">
          {rows.map(([label, keys]) => (
            <div key={label} className="flex items-center justify-between gap-3">
              <dt className="min-w-0 text-small text-text-secondary">{t(label)}</dt>
              <dd className="flex shrink-0 gap-1">
                {keys.map((key) => (
                  <Kbd key={key} className="whitespace-nowrap">
                    {key}
                  </Kbd>
                ))}
              </dd>
            </div>
          ))}
        </dl>
      </PopoverContent>
    </Popover>
  );
}

export type MenuTarget = { kind: 'step'; id: string } | { kind: 'note'; id: string } | { kind: 'canvas' };

export interface MenuAt {
  target: MenuTarget;
  x: number;
  y: number;
  back: HTMLElement | null;
}

type Page = { kind: 'main' } | { kind: 'choose'; then: (choice: StepChoice) => void } | { kind: 'paths' } | { kind: 'path'; branchId: string };

interface TextAsk {
  title: string;
  label: string;
  value: string;
  multiline: boolean;
  testId: string;
  emptyOk: boolean;
  save: (text: string) => void;
}

function Item({ icon, label, keys, onSelect, disabled, danger, testId, stay }: { icon: LucideIcon; label: string; keys?: string; onSelect: () => void; disabled?: boolean; danger?: boolean; testId: string; stay?: boolean }) {
  return (
    <MenuItem
      disabled={disabled ?? false}
      onSelect={(e) => {
        if (stay) e.preventDefault();
        onSelect();
      }}
      className={danger ? 'text-danger' : undefined}
      data-testid={testId}
    >
      <Icon icon={icon} size="sm" className={danger ? 'text-danger' : 'text-text-muted'} />
      <span className="min-w-0 flex-1 truncate">{label}</span>
      {keys ? (
        <span dir="ltr" className="ps-4 font-mono text-mono-kbd text-text-muted">
          {keys}
        </span>
      ) : null}
    </MenuItem>
  );
}

function ChooseStep({ onChoose, onBack }: { onChoose: (choice: StepChoice) => void; onBack: () => void }) {
  const { t } = useApp();
  const [query, setQuery] = useState('');
  const q = fold(query.trim());
  const { accountScope } = useApi();
  const { offers, probe } = useOfferedApps(true);
  const found = (group: string) => (STEP_CHOICES as readonly StepChoice[]).filter((c) => c.group === group && offers(c.app ?? '') && c.unlisted !== true && (accountScope || c.kind !== 'copy-contact') && (!q || fold(t(c.label)).includes(q)));
  const shown = STEP_GROUPS.filter((group) => found(group).length > 0);
  return (
    <>
      {probe}
      <Item icon={ChevronLeft} label={t('automation.menu.back')} onSelect={onBack} stay testId="canvas-menu-back" />
      <div className="relative px-1 py-1">
        <Icon icon={Search} size="sm" className="pointer-events-none absolute start-3 top-1/2 -translate-y-1/2 text-text-muted" />
        <Input
          type="search"
          autoFocus
          className="ps-8"
          aria-label={t('automation.canvas.findStep')}
          placeholder={t('automation.canvas.findStep')}
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          onKeyDown={(e) => {
            if (e.key !== 'ArrowDown' && e.key !== 'Escape' && e.key !== 'Tab') e.stopPropagation();
          }}
          data-testid="canvas-menu-find-step"
        />
      </div>
      {shown.length === 0 ? <p className="px-2 py-2 text-small text-text-muted">{t('automation.canvas.noStep')}</p> : null}
      {shown.map((group, i) => (
        <div key={group}>
          {i > 0 ? <MenuSeparator /> : null}
          <MenuLabel>{t(groupWords(group))}</MenuLabel>
          {found(group).map((choice) => (
            <Item key={choice.id} icon={choice.icon} label={t(choice.label)} onSelect={() => onChoose(choice)} testId={`canvas-menu-step-${choice.id}`} />
          ))}
        </div>
      ))}
    </>
  );
}

export function CanvasMenu({
  at,
  onClose,
  commands,
  definition,
  notes,
  selection,
  onFit,
}: {
  at: MenuAt | null;
  onClose: () => void;
  commands: CanvasCommands;
  definition: Definition;
  notes: WorkflowNotes;
  selection: ReadonlySet<string>;
  onFit: () => void;
}) {
  const { t } = useApp();
  const [page, setPage] = useState<Page>({ kind: 'main' });
  const [ask, setAsk] = useState<TextAsk | null>(null);
  const [last, setLast] = useState<MenuAt | null>(at);
  if (at && at !== last) {
    setLast(at);
    setPage({ kind: 'main' });
  }
  const shown = at ?? last;
  const c = commands;
  const content = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const box = content.current;
    if (!box || box.contains(document.activeElement)) return;
    box.querySelector<HTMLElement>('input, [role="menuitem"]:not([data-disabled])')?.focus();
  }, [page]);
  const off = c.readOnly;
  const choose = (then: (choice: StepChoice) => void) => setPage({ kind: 'choose', then });

  const body = (): ReactNode => {
    if (!shown) return null;
    const { target } = shown;
    if (page.kind === 'choose') return <ChooseStep onChoose={page.then} onBack={() => setPage({ kind: 'main' })} />;
    if (target.kind === 'canvas') {
      return (
        <>
          <Item icon={ClipboardPaste} label={t('automation.menu.paste')} keys={keyLabel('paste')} disabled={!c.canPaste()} onSelect={() => c.paste(endPlace(definition))} testId="canvas-menu-paste" />
          <Item icon={Plus} label={t('automation.menu.addStep')} disabled={off} stay onSelect={() => choose((choice) => c.addAt(endPlace(definition), choice))} testId="canvas-menu-add-step" />
          <Item icon={StickyIcon} label={t('automation.menu.addSticky')} disabled={off} onSelect={c.addSticky} testId="canvas-menu-add-sticky" />
          <MenuSeparator />
          <Item icon={SquareDashedMousePointer} label={t('automation.keys.selectAll')} keys={keyLabel('selectAll')} disabled={definition.steps.length === 0} onSelect={c.selectAll} testId="canvas-menu-select-all" />
          <Item icon={Maximize} label={t('automation.menu.fit')} onSelect={onFit} testId="canvas-menu-fit" />
        </>
      );
    }
    if (target.kind === 'note') {
      const note = notes.sticky.find((n) => n.id === target.id);
      if (!note) return null;
      return (
        <>
          <Item
            icon={Pencil}
            label={t('automation.menu.editSticky')}
            disabled={off}
            onSelect={() => setAsk({ title: t('automation.menu.editSticky'), label: t('automation.notes.stickyText'), value: note.text, multiline: true, testId: 'sticky-text-dialog', emptyOk: false, save: (text) => c.stickyText(note.id, text) })}
            testId="canvas-menu-edit-sticky"
          />
          <MenuSeparator />
          <MenuLabel>{t('automation.menu.colour')}</MenuLabel>
          {STICKY_COLOURS.map((colour) => (
            <MenuItem key={colour} disabled={off} onSelect={() => c.stickyColour(note.id, colour)} data-testid={`canvas-menu-colour-${colour}`} data-current={(note.color ?? 'yellow') === colour}>
              <span className={cn('size-4 rounded-full border border-border-strong', STICKY_FILL[colour])} aria-hidden="true" />
              <span className="flex-1">{t(`automation.colour.${colour}` as MessageKey)}</span>
              {(note.color ?? 'yellow') === colour ? <Icon icon={Check} size="sm" className="text-text-accent" aria-label={t('automation.menu.currentColour')} /> : null}
            </MenuItem>
          ))}
          <MenuSeparator />
          <Item icon={Trash2} label={t('automation.menu.deleteSticky')} danger disabled={off} onSelect={() => c.removeSticky(note.id)} testId="canvas-menu-delete-sticky" />
        </>
      );
    }
    const ids = selection.has(target.id) && selection.size > 1 ? [...selection] : [target.id];
    if (ids.length > 1) {
      const anyOn = definition.steps.some((s) => ids.includes(s.id) && !s.disabled);
      return (
        <>
          <MenuLabel>{t('automation.menu.selected', { count: ids.length })}</MenuLabel>
          <Item icon={Copy} label={t('automation.menu.copy')} keys={keyLabel('copy')} onSelect={() => c.copy(ids)} testId="canvas-menu-copy" />
          <Item icon={Scissors} label={t('automation.menu.cut')} keys={keyLabel('cut')} disabled={off} onSelect={() => c.cut(ids)} testId="canvas-menu-cut" />
          <Item icon={CopyPlus} label={t('automation.menu.duplicate')} keys={keyLabel('duplicate')} disabled={off} onSelect={() => c.duplicate(ids)} testId="canvas-menu-duplicate" />
          <MenuSeparator />
          <Item icon={Power} label={t(anyOn ? 'automation.menu.switchOff' : 'automation.menu.switchOn')} disabled={off} onSelect={() => c.switchOff(ids, anyOn)} testId="canvas-menu-switch" />
          <MenuSeparator />
          <Item icon={Trash2} label={t('automation.menu.deleteCount', { count: ids.length })} keys={t('automation.keys.deleteShort')} danger disabled={off} onSelect={() => c.remove(ids)} testId="canvas-menu-delete" />
        </>
      );
    }
    const step = definition.steps.find((s) => s.id === target.id);
    if (!step) return null;
    const name = step.name || t(kindWords(step));
    const paths = PATH_KINDS.includes(step.kind) ? (step.branches ?? []) : [];
    const note = notes.steps[step.id];
    if (page.kind === 'paths') {
      return (
        <>
          <Item icon={ChevronLeft} label={t('automation.menu.back')} onSelect={() => setPage({ kind: 'main' })} stay testId="canvas-menu-back" />
          <MenuLabel>{t('automation.menu.pathsOf', { step: name })}</MenuLabel>
          {paths.map((b) => (
            <Item key={b.id} icon={GitBranch} label={branchWords(step, b.id, t)} stay onSelect={() => setPage({ kind: 'path', branchId: b.id })} testId={`canvas-menu-path-${b.id}`} />
          ))}
          <MenuSeparator />
          <Item icon={Plus} label={t('automation.panel.addBranch')} disabled={off} stay onSelect={() => c.addPath(step.id)} testId="canvas-menu-add-path" />
        </>
      );
    }
    if (page.kind === 'path') {
      const at = paths.findIndex((b) => b.id === page.branchId);
      const branch = paths[at];
      if (!branch) return null;
      const isDefault = isDefaultPath(step, at);
      const label = branchWords(step, branch.id, t);
      const place: Place = { step: step.id, branch: branch.id };
      return (
        <>
          <Item icon={ChevronLeft} label={t('automation.menu.back')} onSelect={() => setPage({ kind: 'paths' })} stay testId="canvas-menu-back" />
          <MenuLabel>{label}</MenuLabel>
          <Item
            icon={Type}
            label={t('automation.menu.renamePath')}
            disabled={off}
            onSelect={() => setAsk({ title: t('automation.menu.renamePath'), label: t('automation.panel.branchName'), value: branch.name ?? '', multiline: false, testId: 'rename-path-dialog', emptyOk: true, save: (text) => c.renamePath(step.id, branch.id, text) })}
            testId="canvas-menu-rename-path"
          />
          <Item icon={ArrowUp} label={t('automation.menu.pathUp')} disabled={off || movePath(step, branch.id, 'up') === null} stay onSelect={() => c.movePath(step.id, branch.id, 'up')} testId="canvas-menu-path-up" />
          <Item icon={ArrowDown} label={t('automation.menu.pathDown')} disabled={off || movePath(step, branch.id, 'down') === null} stay onSelect={() => c.movePath(step.id, branch.id, 'down')} testId="canvas-menu-path-down" />
          <Item icon={Plus} label={t('automation.menu.addStepToPath')} disabled={off} stay onSelect={() => choose((choice) => c.addAt(place, choice))} testId="canvas-menu-path-add-step" />
          <Item icon={ClipboardPaste} label={t('automation.menu.pasteToPath')} disabled={!c.canPaste()} onSelect={() => c.paste(place)} testId="canvas-menu-path-paste" />
          <MenuSeparator />
          <Item
            icon={Trash2}
            label={t('automation.menu.deletePath')}
            danger
            disabled={off || isDefault || paths.length < 2}
            onSelect={() => c.removePath(step.id, branch.id)}
            testId="canvas-menu-delete-path"
          />
        </>
      );
    }
    return (
      <>
        <Item icon={Pencil} label={t('automation.menu.edit')} onSelect={() => c.edit(step.id)} testId="canvas-menu-edit" />
        <Item
          icon={Type}
          label={t('automation.menu.rename')}
          disabled={off}
          onSelect={() => setAsk({ title: t('automation.menu.rename'), label: t('automation.panel.name'), value: step.name ?? '', multiline: false, testId: 'rename-step-dialog', emptyOk: true, save: (text) => c.rename(step.id, text) })}
          testId="canvas-menu-rename"
        />
        <MenuSeparator />
        <Item icon={Copy} label={t('automation.menu.copy')} keys={keyLabel('copy')} onSelect={() => c.copy([step.id])} testId="canvas-menu-copy" />
        <Item icon={Scissors} label={t('automation.menu.cut')} keys={keyLabel('cut')} disabled={off} onSelect={() => c.cut([step.id])} testId="canvas-menu-cut" />
        <Item icon={ClipboardPaste} label={t('automation.menu.pasteAfter')} keys={keyLabel('paste')} disabled={!c.canPaste()} onSelect={() => c.paste(afterStep(step))} testId="canvas-menu-paste-after" />
        <Item icon={CopyPlus} label={t('automation.menu.duplicate')} keys={keyLabel('duplicate')} disabled={off} onSelect={() => c.duplicate([step.id])} testId="canvas-menu-duplicate" />
        <MenuSeparator />
        <Item icon={ArrowUp} label={t('automation.menu.moveUp')} disabled={!c.canMove(step.id, 'up')} onSelect={() => c.move(step.id, 'up')} testId="canvas-menu-move-up" />
        <Item icon={ArrowDown} label={t('automation.menu.moveDown')} disabled={!c.canMove(step.id, 'down')} onSelect={() => c.move(step.id, 'down')} testId="canvas-menu-move-down" />
        <Item icon={Plus} label={t('automation.menu.insertBefore')} disabled={off} stay onSelect={() => choose((choice) => c.insert('before', step.id, choice))} testId="canvas-menu-insert-before" />
        <Item icon={Plus} label={t('automation.menu.insertAfter')} disabled={off} stay onSelect={() => choose((choice) => c.insert('after', step.id, choice))} testId="canvas-menu-insert-after" />
        {paths.length > 0 ? (
          <>
            <MenuSeparator />
            <Item icon={GitBranch} label={t('automation.menu.paths', { count: paths.length })} stay onSelect={() => setPage({ kind: 'paths' })} testId="canvas-menu-paths" />
            <Item icon={Copy} label={t('automation.menu.copyBranch')} onSelect={() => c.copyBranch(step.id)} testId="canvas-menu-copy-branch" />
          </>
        ) : null}
        <MenuSeparator />
        <Item icon={Power} label={t(step.disabled ? 'automation.menu.switchOn' : 'automation.menu.switchOff')} disabled={off} onSelect={() => c.switchOff([step.id], !step.disabled)} testId="canvas-menu-switch" />
        <Item
          icon={StickyIcon}
          label={t(note ? 'automation.menu.editNote' : 'automation.menu.addNote')}
          disabled={off}
          onSelect={() => setAsk({ title: t(note ? 'automation.menu.editNote' : 'automation.menu.addNote'), label: t('automation.notes.stepNote'), value: note ?? '', multiline: true, testId: 'step-note-dialog', emptyOk: true, save: (text) => c.stepNote(step.id, text.trim() === '' ? null : text) })}
          testId="canvas-menu-note"
        />
        <MenuSeparator />
        <Item
          icon={Trash2}
          label={t('automation.menu.delete')}
          keys={t('automation.keys.deleteShort')}
          danger
          disabled={off}
          onSelect={() => c.remove([step.id])}
          testId="canvas-menu-delete"
        />
      </>
    );
  };

  return (
    <>
      <Menu open={at !== null} onOpenChange={(open) => (open ? undefined : onClose())}>
        <MenuTrigger asChild>
          <span
            aria-hidden="true"
            tabIndex={-1}
            className="pointer-events-none absolute start-[var(--menu-x)] top-[var(--menu-y)] size-0"
            style={{ '--menu-x': `${shown?.x ?? 0}px`, '--menu-y': `${shown?.y ?? 0}px` } as CSSProperties}
          />
        </MenuTrigger>
        <MenuContent
          ref={content}
          align="start"
          side="right"
          sideOffset={0}
          collisionPadding={8}
          className="max-h-[var(--radix-dropdown-menu-content-available-height)] w-64 overflow-y-auto"
          aria-label={t('automation.menu.label')}
          data-testid="canvas-menu"
          data-target={shown?.target.kind}
          onEscapeKeyDown={(e) => {
            e.preventDefault();
            flushSync(onClose);
            shown?.back?.focus({ preventScroll: true });
          }}
          onCloseAutoFocus={(e) => {
            e.preventDefault();
            if (!ask && document.activeElement === document.body) shown?.back?.focus({ preventScroll: true });
          }}
        >
          {body()}
        </MenuContent>
      </Menu>
      <TextDialog ask={ask} onClose={() => {
        setAsk(null);
        shown?.back?.focus({ preventScroll: true });
      }} />
    </>
  );
}

function TextDialog({ ask, onClose }: { ask: TextAsk | null; onClose: () => void }) {
  const { t } = useApp();
  const [value, setValue] = useState('');
  const [asked, setAsked] = useState<TextAsk | null>(null);
  if (ask !== asked) {
    setAsked(ask);
    if (ask) setValue(ask.value);
  }
  const ok = ask !== null && (ask.emptyOk || value.trim() !== '');
  return (
    <Dialog open={ask !== null} onOpenChange={(open) => (open ? undefined : onClose())}>
      {ask ? (
        <DialogContent title={ask.title} closeLabel={t('shell.close')} data-testid={ask.testId}>
          <form
            className="flex flex-col gap-4"
            onSubmit={(e) => {
              e.preventDefault();
              if (!ok) return;
              ask.save(ask.multiline ? value : value.trim());
              onClose();
            }}
          >
            <FieldRow label={ask.label} htmlFor="canvas-menu-text">
              {ask.multiline ? (
                <Textarea id="canvas-menu-text" rows={4} autoFocus value={value} onChange={(e) => setValue(e.target.value)} data-testid="canvas-menu-text" />
              ) : (
                <Input id="canvas-menu-text" autoFocus value={value} onChange={(e) => setValue(e.target.value)} data-testid="canvas-menu-text" />
              )}
            </FieldRow>
            <div className="flex justify-end gap-2">
              <Button variant="ghost" onClick={onClose}>
                {t('records.cancel')}
              </Button>
              <Button variant="primary" type="submit" disabled={!ok} data-testid="canvas-menu-save">
                {t('automation.menu.save')}
              </Button>
            </div>
          </form>
        </DialogContent>
      ) : null}
    </Dialog>
  );
}
