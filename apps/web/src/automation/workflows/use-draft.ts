// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useCallback, useEffect, useRef, useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { ToolCallError, type FieldProblem, errorOf } from '../../api/tools.ts';
import { itemsOf, leadsTo, rebase, same, SETTINGS, type Item, type Landed } from './rebase.ts';
import type { Definition, Step, Trigger, Workflow } from './types.ts';
import { undoneWords } from '../../shared/act.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { useApp } from '../../app-context.tsx';

export type SaveState = 'saved' | 'saving' | 'held' | 'clash' | 'refused' | 'offline';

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
  const settings = Object.entries(local.settings).filter(([key, value]) => !same(saved.settings[key], value));
  if (settings.length) patch.settings = Object.fromEntries(settings);
  return Object.keys(patch).length ? patch : null;
}

function renamedOnly(as: string, now: string, problems: readonly FieldProblem[]): boolean {
  if (problems.some((p) => p.path === '' || p.path === 'name' || p.path.startsWith('name.'))) return false;
  const unnamed = (text: string) => {
    const item = JSON.parse(text) as Record<string, unknown>;
    delete item['name'];
    return item;
  };
  return same(unnamed(as), unnamed(now));
}

function sendable(patch: Patch | null, held: ReadonlySet<string>, saved: Definition): Patch | null {
  const waiting = new Set(held);
  if (!patch) return null;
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
  if (patch.settings && !waiting.has(SETTINGS)) out.settings = patch.settings;
  return Object.keys(out).length ? out : null;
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
  clash: readonly string[] | null;
  settle: (keep: 'mine' | 'theirs') => void;
  adopted: ReadonlyMap<string, number>;
  edit: (change: (def: Definition) => Definition, options?: { soon?: boolean }) => void;
  flush: () => void;
  finish: () => Promise<{ clash: boolean; held: string[]; unsent: boolean }>;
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
  forget: () => void;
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
  const { t } = useApp();
  const toast = useToast();
  const [held, setHeld] = useState<ReadonlyMap<string, Held>>(new Map());
  const [clash, setClash] = useState<readonly string[] | null>(null);
  const [adopted, setAdopted] = useState<ReadonlyMap<string, number>>(new Map());
  const latest = useToolQuery('workflows.get', { id: initial.id }).data;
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
  const base = useRef(initial);
  const local = useRef(initial.draft);
  const clashes = useRef<ReadonlySet<string>>(new Set());
  const tangled = useRef(false);
  const followed = useRef<Workflow | undefined>(undefined);
  const edits = useRef(0);
  const sending = useRef<Promise<void> | null>(null);
  const unanswered = useRef<{ patch: Patch; items: Landed; edits: number } | null>(null);
  const timer = useRef<number | null>(null);

  const apply = useCallback((next: Workflow) => {
    saved.current = next;
    setWorkflow(next);
    api.cache.set(`workflows.get ${JSON.stringify({ id: next.id })}`, next, { supersedeRead: true });
    api.cache.invalidate('workflows.list', 'workflows.validate', 'workflows.versions.list');
  }, [api.cache]);

  const undoFrom = useRef(0);
  const forget = useCallback(() => {
    undoFrom.current = saved.current.revision;
    setEntries([]);
    setRedos([]);
  }, []);
  const remember = useCallback((id: string, revision = saved.current.revision, sent = ++order.current) => {
    if (revision < undoFrom.current) return;
    setEntries((list) => {
      const at = list.findLastIndex((e) => e.revision < revision || (e.revision === revision && e.order <= sent)) + 1;
      return list.toSpliced(at, 0, { id, revision, order: sent }).slice(-50);
    });
    setRedos([]);
  }, []);

  const showHolds = useCallback(() => setHeld(new Map([...holds.current].map(([id, hold]) => [id, hold.held]))), []);
  const showClashes = useCallback((now: ReadonlySet<string>, all = false) => {
    clashes.current = now;
    tangled.current = all;
    setClash(all ? [] : now.size > 0 ? [...now] : null);
  }, []);
  const settled = useCallback((): SaveState => {
    const failed = renaming.current?.refusal;
    if (failed) return failed.code === 'network' ? 'offline' : 'refused';
    if (tangled.current || clashes.current.size > 0) return 'clash';
    return sending.current || renames.current || unread.current.size ? 'saving' : holds.current.size ? 'held' : 'saved';
  }, []);

  const catchUp = useCallback((to: Workflow, landed: Landed = new Map()) => {
    if (unanswered.current || tangled.current || to.revision < base.current.revision || (to === base.current && landed.size === 0)) return;
    const next = rebase(base.current.draft, to.draft, local.current, landed);
    if (next === null) return showClashes(clashes.current, true);
    base.current = to;
    local.current = next.definition;
    setDefinition(next.definition);
    const [mine, theirs] = [itemsOf(next.definition), itemsOf(to.draft)];
    showClashes(new Set([...clashes.current, ...next.clashes].filter((id) => !same(mine.get(id), theirs.get(id)))));
    if (next.taken.size > 0) setAdopted((counts) => new Map([...counts, ...[...next.taken].map((id) => [id, (counts.get(id) ?? 0) + 1] as const)]));
  }, [showClashes]);

  const compose = useCallback((): Patch | null => {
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
    const changed = diff(base.current.draft, local.current);
    const known = new Set([...base.current.draft.steps, ...base.current.draft.triggers].map((item) => item.id));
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
    const patch = sendable(changed, new Set([...holds.current.keys(), ...unread.current, ...clashes.current]), base.current.draft);
    if (!patch && letGo) showHolds();
    return patch;
  }, [showHolds]);

  const latestSave = useRef<() => void>(() => undefined);
  const save = useCallback(() => {
    if (sending.current) return;
    if (!unanswered.current) {
      const patch = tangled.current ? null : compose();
      if (!patch) return setState(settled());
      const items = itemsOf(local.current);
      const ids = [...(patch.steps ?? []), ...(patch.triggers ?? [])].map((item) => item.id).concat(patch.removeSteps ?? [], patch.removeTriggers ?? [], patch.settings ? [SETTINGS] : []);
      unanswered.current = { patch, items: new Map(ids.map((id) => [id, JSON.stringify(items.get(id))])), edits: edits.current };
    }
    const { patch, edits: upTo } = unanswered.current;
    const send = async () => {
      try {
        const { data, entryId } = await api.change('workflows.update', { id: base.current.id, basedOn: base.current.revision, patch });
        const landed = unanswered.current?.items;
        sending.current = unanswered.current = null;
        if (data.revision > saved.current.revision) apply(data);
        catchUp(data, landed);
        if (entryId) remember(entryId, data.revision, 0);
        setError(renaming.current?.refusal ?? null);
        showHolds();
        catchUp(saved.current);
      } catch (caught) {
        let refusal = errorOf(caught);
        if (!unanswered.current) {
          sending.current = null;
          return latestSave.current();
        }
        if (refusal.code === 'network' || refusal.code === 'operation_in_progress') {
          sending.current = null;
          showHolds();
          setError(refusal);
          return setState(refusal.code === 'network' ? 'offline' : 'refused');
        }
        if (refusal.code === 'invalid_input') {
          try {
            const now = await api.call('workflows.get', { id: base.current.id });
            if (now.revision > saved.current.revision) apply(now);
          } catch (unreadable) {
            if (unreadable instanceof ToolCallError) refusal = unreadable;
          }
        }
        sending.current = unanswered.current = null;
        if (saved.current.revision > base.current.revision) {
          setError(renaming.current?.refusal ?? null);
          catchUp(saved.current);
        } else {
          const known = itemsOf(base.current.draft);
          const named = refusal.code === 'invalid_input' ? namedIn(refusal, patch) : null;
          const holding = named !== null && named.items.size > 0 && named.rest.length === 0;
          for (const item of holding ? [...(patch.steps ?? []), ...(patch.triggers ?? [])] : []) {
            const problems = named?.items.get(item.id);
            if (problems) holds.current.set(item.id, { as: JSON.stringify(item), held: { fresh: !known.has(item.id), problems, sent: item } });
          }
          showHolds();
          setError(holding ? (renaming.current?.refusal ?? null) : refusal);
          if (!holding && edits.current === upTo) return setState(refusal.code === 'network' ? 'offline' : 'refused');
        }
      }
      latestSave.current();
    };
    setState('saving');
    sending.current = send();
  }, [api, apply, catchUp, compose, showHolds, remember, settled]);
  latestSave.current = save;

  const naming = useRef<Promise<unknown> | null>(null);
  const flush = useCallback(() => {
    if (timer.current !== null) window.clearTimeout(timer.current);
    timer.current = null;
    save();
  }, [save]);

  const unsent = useCallback(() => unanswered.current !== null || diff(base.current.draft, local.current) !== null, []);

  const finish = useCallback(async () => {
    flush();
    await naming.current;
    while (sending.current) await sending.current;
    return { clash: tangled.current || clashes.current.size > 0, held: [...holds.current.keys()], unsent: unsent() };
  }, [flush, unsent]);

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
      else save();
    },
    [flush, save],
  );

  useEffect(() => () => {
    if (timer.current === null) return;
    window.clearTimeout(timer.current);
    timer.current = null;
    latestSave.current();
  }, []);

  const unsaved = useCallback(
    () =>
      holds.current.size > 0 || unread.current.size > 0 || tangled.current || clashes.current.size > 0 || renames.current > 0 || renaming.current !== null || unsent(),
    [unsent],
  );

  const put = useCallback(
    (next: Workflow, drop: boolean) => {
      if (next.revision >= saved.current.revision) apply(next);
      if (drop) {
        holds.current.clear();
        unread.current = new Set();
        renaming.current = null;
        unanswered.current = null;
        base.current = saved.current;
        local.current = saved.current.draft;
        setDefinition(local.current);
        showClashes(new Set());
      } else catchUp(saved.current);
      edits.current++;
      showHolds();
      setError(renaming.current?.refusal ?? null);
      save();
    },
    [apply, catchUp, save, showClashes, showHolds],
  );
  const replace = useCallback((next: Workflow, drop = false) => put(next, drop), [put]);

  const read = useCallback(
    async (drop: boolean) => {
      put(await api.call('workflows.get', { id: saved.current.id }), drop);
    },
    [api, put],
  );
  const reload = useCallback(() => read(true), [read]);

  const settle = useCallback(
    (keep: 'mine' | 'theirs') => {
      const ids = clashes.current;
      if (tangled.current) {
        if (keep === 'theirs') return put(saved.current, true);
        base.current = saved.current;
      } else if (keep === 'theirs') {
        const theirs = itemsOf(saved.current.draft);
        const { [SETTINGS]: settings, ...items } = Object.fromEntries([...ids].map((id) => [id, theirs.get(id)]));
        const taking = <T extends { id: string }>(item: T): T => (items[item.id] as T | undefined) ?? item;
        for (const id of ids) holds.current.delete(id);
        local.current = { ...local.current, steps: local.current.steps.map(taking), triggers: local.current.triggers.map(taking), settings: settings ? saved.current.draft.settings : local.current.settings };
        setAdopted((counts) => new Map([...counts, ...[...ids].map((id) => [id, (counts.get(id) ?? 0) + 1] as const)]));
      }
      edits.current++;
      setDefinition(local.current);
      showClashes(new Set());
      showHolds();
      save();
    },
    [put, save, showClashes, showHolds],
  );

  useEffect(() => {
    if (!latest || latest === followed.current || renames.current > 0) return;
    followed.current = latest;
    if (latest.revision < saved.current.revision || same(latest, saved.current)) return;
    saved.current = latest;
    setWorkflow(latest);
    if (latest.revision > base.current.revision) api.cache.invalidate('workflows.validate', 'workflows.versions.list');
    catchUp(latest);
    if (timer.current === null) save();
  }, [latest, state, api.cache, catchUp, save]);

  const setCheck = useCallback(
    (next: Check) => {
      check.current = next;
      save();
    },
    [save],
  );

  const sendName = useCallback(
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
        const refusal = errorOf(caught);
        renaming.current = { input: { ...(renaming.current?.input ?? {}), ...failed }, refusal };
      } finally {
        renames.current--;
        setError(renaming.current?.refusal ?? null);
        catchUp(saved.current);
        save();
      }
    },
    [api, apply, catchUp, remember, save],
  );

  const rename = useCallback(
    (input: { name?: string; type?: string }) => {
      const job = sendName(input);
      naming.current = Promise.all([naming.current, job]);
      return job;
    },
    [sendName],
  );

  const retry = useCallback(() => {
    const failed = renaming.current;
    if (failed) void rename(failed.input);
    flush();
  }, [rename, flush]);

  const undoStep = useCallback(
    async (entryId: string) => {
      const done = await api.call('activity-log.undo', { entryId });
      if (done.conflicts.length) toast({ message: undoneWords(t, done.conflicts.map((c) => c.reason)) });
      return done;
    },
    [api, t, toast],
  );

  const undo = useCallback(async () => {
    const entry = entries.at(-1);
    if (!entry) return;
    try {
      const done = await undoStep(entry.id);
      setEntries((list) => list.slice(0, -1));
      setRedos((list) => [...list.slice(-49), { ...entry, id: done.entryId }]);
      await read(false);
    } catch (caught) {
      setError(errorOf(caught));
    }
  }, [undoStep, entries, read]);

  const redo = useCallback(async () => {
    const entry = redos.at(-1);
    if (!entry) return;
    try {
      const done = await undoStep(entry.id);
      setRedos((list) => list.slice(0, -1));
      setEntries((list) => [...list.slice(-49), { ...entry, id: done.entryId }]);
      await read(false);
    } catch (caught) {
      setError(errorOf(caught));
    }
  }, [undoStep, redos, read]);

  return { workflow, definition, state, error, held, clash, settle, adopted, edit, flush, finish, retry, rename, replace, reload, setCheck, lastEntry: entries.at(-1)?.id ?? null, undo, canRedo: redos.length > 0, redo, remember, forget, unsaved };
}
