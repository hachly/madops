// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useCallback, useEffect, useRef, useState } from 'react';
import { useApi } from '../../api/api-context.tsx';
import { ToolCallError, type FieldProblem } from '../../api/tools.ts';
import type { Definition, Step, Trigger, Workflow } from './types.ts';

export type SaveState = 'saved' | 'saving' | 'held' | 'refused' | 'offline';

export type Check = (item: Readonly<Record<string, unknown>>, part: 'step' | 'trigger') => FieldProblem[] | null;

export interface Held {
  fresh: boolean;
  problems: FieldProblem[];
  sent: Readonly<Record<string, unknown>>;
}

interface Patch {
  steps?: Step[];
  removeSteps?: string[];
  triggers?: { [K in keyof Trigger]: Trigger[K] }[];
  removeTriggers?: string[];
  settings?: Definition['settings'];
}

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

export function diff(saved: Definition, local: Definition): Patch | null {
  const patch: Patch = {};
  const savedSteps = new Map(saved.steps.map((s) => [s.id, s]));
  const steps = local.steps.filter((s) => !same(savedSteps.get(s.id), s));
  const removeSteps = saved.steps.filter((s) => !local.steps.some((l) => l.id === s.id)).map((s) => s.id);
  const savedTriggers = new Map(saved.triggers.map((t) => [t.id, t]));
  const triggers = local.triggers.filter((t) => !same(savedTriggers.get(t.id), t));
  const removeTriggers = saved.triggers.filter((t) => !local.triggers.some((l) => l.id === t.id)).map((t) => t.id);
  if (steps.length) patch.steps = steps;
  if (removeSteps.length) patch.removeSteps = removeSteps;
  if (triggers.length) patch.triggers = triggers;
  if (removeTriggers.length) patch.removeTriggers = removeTriggers;
  if (!same(saved.settings, local.settings)) patch.settings = local.settings;
  return Object.keys(patch).length ? patch : null;
}

type Item = { id: string } & Record<string, unknown>;

function renamedOnly(as: string, now: string, problems: readonly FieldProblem[]): boolean {
  if (problems.some((p) => p.path === '' || p.path === 'name' || p.path.startsWith('name.'))) return false;
  const unnamed = (text: string) => {
    const item = JSON.parse(text) as Record<string, unknown>;
    delete item['name'];
    return item;
  };
  return same(unnamed(as), unnamed(now));
}

function leadsTo(item: Item): string[] {
  const out: unknown[] = [item['next'], item['target'], item['start']];
  const branches = item['branches'];
  if (Array.isArray(branches)) for (const branch of branches as unknown[]) if (typeof branch === 'object' && branch !== null) out.push((branch as Record<string, unknown>)['next']);
  return out.filter((id): id is string => typeof id === 'string');
}

function sendable(patch: Patch | null, held: ReadonlySet<string>, saved: Definition): { patch: Patch | null; waiting: Set<string> } {
  const waiting = new Set(held);
  if (!patch) return { patch: null, waiting };
  const known = new Set([...saved.steps, ...saved.triggers].map((item) => item.id));
  const items: Item[] = [...(patch.steps ?? []), ...(patch.triggers ?? [])];
  for (let grew = true; grew; ) {
    grew = false;
    for (const item of items) {
      if (waiting.has(item.id) || !leadsTo(item).some((id) => waiting.has(id) && !known.has(id))) continue;
      waiting.add(item.id);
      grew = true;
    }
  }
  const out: Patch = {};
  const steps = (patch.steps ?? []).filter((step) => !waiting.has(step.id));
  const triggers = (patch.triggers ?? []).filter((trigger) => !waiting.has(trigger.id));
  if (steps.length) out.steps = steps;
  if (patch.removeSteps) out.removeSteps = patch.removeSteps;
  if (triggers.length) out.triggers = triggers;
  if (patch.removeTriggers) out.removeTriggers = patch.removeTriggers;
  if (patch.settings) out.settings = patch.settings;
  return { patch: Object.keys(out).length ? out : null, waiting };
}

function withWaiting(saved: Definition, local: Definition, waiting: ReadonlySet<string>): Definition {
  if (waiting.size === 0) return saved;
  const merge = <T extends { id: string }>(savedItems: T[], localItems: T[]): T[] => {
    const mine = new Map(localItems.filter((item) => waiting.has(item.id)).map((item) => [item.id, item]));
    const out = savedItems.map((item) => mine.get(item.id) ?? item);
    for (const item of mine.values()) if (!savedItems.some((s) => s.id === item.id)) out.push(item);
    return out;
  };
  return { ...saved, steps: merge(saved.steps, local.steps), triggers: merge(saved.triggers, local.triggers) };
}

function namedIn(error: ToolCallError, patch: Patch): { items: Map<string, FieldProblem[]>; rest: FieldProblem[] } {
  const items = new Map<string, FieldProblem[]>();
  const rest: FieldProblem[] = [];
  for (const field of error.body.fields ?? []) {
    const [head, group, at, ...inside] = field.path.split('.');
    const list: { id: string }[] | undefined = head !== 'patch' ? undefined : group === 'steps' ? patch.steps : group === 'triggers' ? patch.triggers : undefined;
    const id = list && at !== undefined ? (/^\d+$/.test(at) ? list[Number(at)]?.id : list.find((item) => item.id === at)?.id) : undefined;
    if (id === undefined) rest.push(field);
    else items.set(id, [...(items.get(id) ?? []), { path: inside.join('.'), message: field.message }]);
  }
  return { items, rest };
}

export interface Draft {
  workflow: Workflow;
  definition: Definition;
  state: SaveState;
  error: ToolCallError | null;
  held: ReadonlyMap<string, Held>;
  edit: (change: (def: Definition) => Definition, options?: { soon?: boolean }) => void;
  flush: () => void;
  retry: () => void;
  rename: (input: { name?: string; type?: string }) => Promise<void>;
  replace: (workflow: Workflow, drop?: boolean) => void;
  reload: () => Promise<void>;
  setCheck: (check: Check) => void;
  lastEntry: string | null;
  undo: () => Promise<void>;
  canRedo: boolean;
  redo: () => Promise<void>;
  remember: (entryId: string) => void;
  unsaved: () => boolean;
}

const TYPING_MS = 700;

type SavedEdit = { id: string; revision: number; order: number };

export function useDraft(initial: Workflow): Draft {
  const api = useApi();
  const [workflow, setWorkflow] = useState(initial);
  const [definition, setDefinition] = useState(initial.draft);
  const [state, setState] = useState<SaveState>('saved');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [held, setHeld] = useState<ReadonlyMap<string, Held>>(new Map());
  const [entries, setEntries] = useState<SavedEdit[]>([]);
  const [redos, setRedos] = useState<SavedEdit[]>([]);
  const renames = useRef(0);
  const order = useRef(0);
  const latestRename = useRef({ name: 0, type: 0 });
  const holds = useRef(new Map<string, { as: string; held: Held }>());
  const check = useRef<Check | null>(null);
  const unread = useRef(new Set<string>());
  const renaming = useRef<{ input: { name?: string; type?: string }; refusal: ToolCallError } | null>(null);
  const saved = useRef(initial);
  const local = useRef(initial.draft);
  const edits = useRef(0);
  const busy = useRef(0);
  const lastSent = useRef(-1);
  const timer = useRef<number | null>(null);

  const apply = useCallback((next: Workflow) => {
    saved.current = next;
    setWorkflow(next);
    api.cache.set(`workflows.get ${JSON.stringify({ id: next.id })}`, next, { supersedeRead: true });
    api.cache.invalidate('workflows.list', 'workflows.validate', 'workflows.versions.list');
  }, [api.cache]);

  const remember = useCallback((id: string, revision = saved.current.revision, sent = ++order.current) => {
    setEntries((list) => {
      // The draft change creates its revision before any renames at the same revision.
      const at = list.findLastIndex((e) => e.revision < revision || (e.revision === revision && e.order <= sent)) + 1;
      return list.toSpliced(at, 0, { id, revision, order: sent }).slice(-50);
    });
    setRedos([]);
  }, []);

  const showHolds = useCallback(() => setHeld(new Map([...holds.current].map(([id, hold]) => [id, hold.held]))), []);
  const settled = useCallback((): SaveState => {
    const failed = renaming.current?.refusal;
    if (failed) return failed.code === 'network' ? 'offline' : 'refused';
    return renames.current || unread.current.size ? 'saving' : holds.current.size ? 'held' : 'saved';
  }, []);

  const save = useCallback(async () => {
    const now = new Map([...local.current.steps, ...local.current.triggers].map((item) => [item.id, JSON.stringify(item)]));
    let letGo = false;
    for (const [id, hold] of holds.current) {
      const item = now.get(id);
      if (item === hold.as) continue;
      if (item !== undefined && renamedOnly(hold.as, item, hold.held.problems)) hold.as = item;
      else {
        holds.current.delete(id);
        letGo = true;
      }
    }
    const changed = diff(saved.current.draft, local.current);
    const known = new Set([...saved.current.draft.steps, ...saved.current.draft.triggers].map((item) => item.id));
    unread.current = new Set();
    const judge = check.current;
    if (changed && judge) {
      const parts = [...(changed.steps ?? []).map((item) => ['step', item] as const), ...(changed.triggers ?? []).map((item) => ['trigger', item] as const)];
      for (const [part, item] of parts) {
        if (holds.current.has(item.id)) continue;
        const lacks = judge(item, part);
        if (lacks === null) unread.current.add(item.id);
        else if (lacks.length > 0) {
          holds.current.set(item.id, { as: JSON.stringify(item), held: { fresh: !known.has(item.id), problems: lacks, sent: item } });
          letGo = true;
        }
      }
    }
    const { patch, waiting } = sendable(changed, new Set([...holds.current.keys(), ...unread.current]), saved.current.draft);
    if (!patch) {
      if (letGo) showHolds();
      if (busy.current === 0) setState(settled());
      return;
    }
    if (busy.current > 0 && lastSent.current === edits.current) return;
    const first = busy.current === 0;
    busy.current++;
    setState('saving');
    const sent = edits.current;
    lastSent.current = sent;
    let newest: boolean;
    try {
      const { data, entryId } = await api.change('workflows.update', { id: saved.current.id, ...(first ? { basedOn: saved.current.revision } : {}), patch });
      newest = data.revision >= saved.current.revision;
      if (data.revision > saved.current.revision) apply(data);
      if (entryId) remember(entryId, data.revision, 0);
      setError(renaming.current?.refusal ?? null);
      showHolds();
    } catch (caught) {
      const refusal = caught instanceof ToolCallError ? caught : new ToolCallError({ code: 'internal', message: String(caught) });
      busy.current--;
      const named = refusal.code === 'invalid_input' ? namedIn(refusal, patch) : null;
      if (named && named.items.size > 0 && named.rest.length === 0) {
        const known = new Set([...saved.current.draft.steps, ...saved.current.draft.triggers].map((item) => item.id));
        for (const item of [...(patch.steps ?? []), ...(patch.triggers ?? [])]) {
          const problems = named.items.get(item.id);
          if (problems) holds.current.set(item.id, { as: JSON.stringify(item), held: { fresh: !known.has(item.id), problems, sent: item } });
        }
        showHolds();
        setError(renaming.current?.refusal ?? null);
        if (busy.current === 0) void save();
        return;
      }
      showHolds();
      setError(refusal);
      setState(refusal.code === 'network' ? 'offline' : 'refused');
      return;
    }
    busy.current--;
    if (busy.current > 0) return;
    if (edits.current === sent && newest) {
      local.current = withWaiting(saved.current.draft, local.current, waiting);
      setDefinition(local.current);
      if ([...waiting].some((id) => !holds.current.has(id) && !unread.current.has(id))) void save();
      else setState(settled());
    } else void save();
  }, [api, apply, showHolds, remember, settled]);

  const flush = useCallback(() => {
    if (timer.current !== null) window.clearTimeout(timer.current);
    timer.current = null;
    void save();
  }, [save]);

  const edit = useCallback(
    (change: (def: Definition) => Definition, options: { soon?: boolean } = {}) => {
      const next = change(local.current);
      if (same(next, local.current)) return;
      local.current = next;
      edits.current++;
      setDefinition(next);
      if (timer.current !== null) window.clearTimeout(timer.current);
      timer.current = null;
      if (options.soon) timer.current = window.setTimeout(flush, TYPING_MS);
      else void save();
    },
    [flush, save],
  );

  const latestSave = useRef(save);
  latestSave.current = save;
  useEffect(() => () => {
    if (timer.current === null) return;
    window.clearTimeout(timer.current);
    timer.current = null;
    void latestSave.current();
  }, []);

  const unsaved = useCallback(
    () => holds.current.size > 0 || unread.current.size > 0 || renames.current > 0 || renaming.current !== null || (busy.current === 0 && timer.current === null && diff(saved.current.draft, local.current) !== null),
    [],
  );

  const put = useCallback(
    (next: Workflow, drop: boolean) => {
      apply(next);
      if (drop) {
        holds.current.clear();
        unread.current = new Set();
        renaming.current = null;
      }
      const kept = drop ? new Set<string>() : sendable(diff(next.draft, local.current), new Set([...holds.current.keys(), ...unread.current]), next.draft).waiting;
      local.current = withWaiting(next.draft, local.current, kept);
      edits.current++;
      setDefinition(local.current);
      showHolds();
      setError(renaming.current?.refusal ?? null);
      setState(settled());
    },
    [apply, showHolds, settled],
  );
  const replace = useCallback((next: Workflow, drop = false) => put(next, drop), [put]);

  const read = useCallback(
    async (drop: boolean) => {
      put(await api.call('workflows.get', { id: saved.current.id }), drop);
    },
    [api, put],
  );
  const reload = useCallback(() => read(true), [read]);

  const setCheck = useCallback(
    (next: Check) => {
      check.current = next;
      void save();
    },
    [save],
  );

  const rename = useCallback(
    async (input: { name?: string; type?: string }) => {
      const sent = ++order.current;
      const keys = Object.keys(input) as (keyof typeof input)[];
      for (const key of keys) latestRename.current[key] = sent;
      renames.current++;
      setState('saving');
      try {
        const { data, entryId } = await api.change('workflows.update', { id: saved.current.id, ...input });
        if (data.revision > saved.current.revision) apply(data);
        else if (data.revision === saved.current.revision) {
          const next = { ...saved.current };
          for (const key of keys) if (latestRename.current[key] === sent) next[key] = data[key];
          apply(next);
        }
        if (entryId) remember(entryId, data.revision, sent);
        const rest = { ...(renaming.current?.input ?? {}) };
        for (const key of keys) if (latestRename.current[key] === sent) delete rest[key];
        renaming.current = renaming.current && Object.keys(rest).length > 0 ? { ...renaming.current, input: rest } : null;
      } catch (caught) {
        const failed = { ...input };
        for (const key of keys) if (latestRename.current[key] !== sent) delete failed[key];
        if (Object.keys(failed).length === 0) return;
        const refusal = caught instanceof ToolCallError ? caught : new ToolCallError({ code: 'internal', message: String(caught) });
        renaming.current = { input: { ...(renaming.current?.input ?? {}), ...failed }, refusal };
      } finally {
        renames.current--;
        setError(renaming.current?.refusal ?? null);
        if (busy.current === 0) setState(settled());
      }
    },
    [api, apply, remember, settled],
  );

  const retry = useCallback(() => {
    const failed = renaming.current;
    if (failed) void rename(failed.input);
    flush();
  }, [rename, flush]);

  const undo = useCallback(async () => {
    const entry = entries.at(-1);
    if (!entry) return;
    try {
      const done = await api.call('activity-log.undo', { entryId: entry.id });
      setEntries((list) => list.slice(0, -1));
      setRedos((list) => [...list.slice(-49), { ...entry, id: done.entryId }]);
      await read(false);
    } catch (caught) {
      setError(caught instanceof ToolCallError ? caught : new ToolCallError({ code: 'internal', message: String(caught) }));
    }
  }, [api, entries, read]);

  const redo = useCallback(async () => {
    const entry = redos.at(-1);
    if (!entry) return;
    try {
      const done = await api.call('activity-log.undo', { entryId: entry.id });
      setRedos((list) => list.slice(0, -1));
      setEntries((list) => [...list.slice(-49), { ...entry, id: done.entryId }]);
      await read(false);
    } catch (caught) {
      setError(caught instanceof ToolCallError ? caught : new ToolCallError({ code: 'internal', message: String(caught) }));
    }
  }, [api, redos, read]);

  return { workflow, definition, state, error, held, edit, flush, retry, rename, replace, reload, setCheck, lastEntry: entries.at(-1)?.id ?? null, undo, canRedo: redos.length > 0, redo, remember, unsaved };
}
