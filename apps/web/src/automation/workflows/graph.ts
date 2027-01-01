// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import dagre from '@dagrejs/dagre';
import type { Translate } from '../../i18n/translator.ts';
import { exitsOf, nameOf, newId, newKey } from './steps.ts';
import type { Branch, Definition, Step, Trigger } from './types.ts';

export type Place = { trigger: string } | { step: string; branch: string | null };

export function placeKey(place: Place): string {
  return 'trigger' in place ? `t.${place.trigger}` : `s.${place.step}.${place.branch ?? ''}`;
}

const nextAt = (def: Definition, place: Place): string | null => {
  if ('trigger' in place) return def.triggers.find((t) => t.id === place.trigger)?.start ?? null;
  const step = def.steps.find((s) => s.id === place.step);
  if (!step) return null;
  if (place.branch !== null) return step.branches?.find((b) => b.id === place.branch)?.next ?? null;
  return step.next ?? null;
};

function pointAt(def: Definition, place: Place, target: string | null): Definition {
  if ('trigger' in place) {
    const from = def.triggers.find((t) => t.id === place.trigger)?.start ?? null;
    return { ...def, triggers: def.triggers.map((t) => (t.id === place.trigger || t.start === from ? { ...t, start: target } : t)) };
  }
  return {
    ...def,
    steps: def.steps.map((s) => {
      if (s.id !== place.step) return s;
      if (place.branch !== null) return { ...s, branches: (s.branches ?? []).map((b) => (b.id === place.branch ? { ...b, next: target } : b)) };
      return { ...s, next: target };
    }),
  };
}

const branching = (step: Step) => (step.branches?.length ?? 0) > 0;

const goingOn = (step: Step, after: string | null): Step => (branching(step) ? { ...step, branches: (step.branches ?? []).map((b, i) => (i === 0 ? { ...b, next: after } : b)) } : { ...step, next: after });

export function insertStep(def: Definition, place: Place, step: Step): Definition {
  return pointAt({ ...def, steps: [...def.steps, goingOn(step, nextAt(def, place))] }, place, step.id);
}

export function insertSteps(def: Definition, place: Place, steps: readonly Step[]): Definition {
  let out = def;
  let at = place;
  for (const step of steps) {
    out = insertStep(out, at, step);
    at = { step: step.id, branch: null };
  }
  return out;
}

export function insertBefore(def: Definition, id: string, step: Step): Definition {
  const led = redirect(def, id, step.id);
  return { ...led, steps: [...led.steps, goingOn(step, id)] };
}

function reachable(def: Definition, starts: (string | null)[]): Set<string> {
  const byId = new Map(def.steps.map((s) => [s.id, s]));
  const seen = new Set<string>();
  const queue = starts.filter((s) => s !== null);
  while (queue.length) {
    const id = queue.pop() as string;
    if (seen.has(id)) continue;
    const step = byId.get(id);
    if (!step) continue;
    seen.add(id);
    for (const exit of exitsOf(step)) if (exit.next !== null) queue.push(exit.next);
    const aside = step.kind === 'goto' ? step['target'] : step.kind === 'loop' ? step['body'] : null;
    if (typeof aside === 'string') queue.push(aside);
  }
  return seen;
}

function redirect(def: Definition, id: string, to: string | null): Definition {
  return {
    ...def,
    triggers: def.triggers.map((t) => (t.start === id ? { ...t, start: to } : t)),
    steps: def.steps.map((s) => ({
      ...s,
      ...(s.next === id ? { next: to } : {}),
      ...(s.branches ? { branches: s.branches.map((b) => (b.next === id ? { ...b, next: to } : b)) } : {}),
    })),
  };
}

function pruned(def: Definition, now: Definition, cut: (string | null)[], kept: string | null): Definition {
  const below = reachable(def, cut);
  const starts = def.triggers.length > 0 ? now.triggers.map((t) => t.start) : [def.steps[0]?.id ?? null];
  const left = reachable(now, [...starts, kept, ...now.steps.filter((s) => !below.has(s.id)).map((s) => s.id)]);
  return { ...now, steps: now.steps.filter((s) => left.has(s.id)) };
}

export function removeStep(def: Definition, id: string, keptPath?: string): Definition {
  const step = def.steps.find((s) => s.id === id);
  if (!step) return def;
  const branches = step.branches ?? [];
  const after = branches.length === 0 ? (step.next ?? null) : (branches.find((b) => b.id === keptPath)?.next ?? null);
  const joined = redirect({ ...def, steps: def.steps.filter((s) => s.id !== id) }, id, after);
  return pruned(def, joined, branches.map((b) => b.next ?? null), after);
}

export function removeBranch(def: Definition, stepId: string, branchId: string): Definition {
  const step = def.steps.find((s) => s.id === stepId);
  const branch = step?.branches?.find((b) => b.id === branchId);
  if (!step || !branch) return def;
  const at = (step.branches ?? []).findIndex((b) => b.id === branchId);
  let left = (step.branches ?? []).filter((b) => b.id !== branchId);
  if (step.kind === 'split' && left.length > 0) {
    const heir = Math.max(0, at - 1);
    left = left.map((b, i) => (i === heir ? { ...b, percent: (b.percent ?? 0) + (branch.percent ?? 0) } : b));
  }
  const kept: Step = { ...step, branches: left };
  const withKept = { ...def, steps: def.steps.map((s) => (s.id === stepId ? kept : s)) };
  return pruned(def, withKept, [branch.next ?? null], null);
}

export function replaceStep(def: Definition, step: Step): Definition {
  return { ...def, steps: def.steps.map((s) => (s.id === step.id ? step : s)) };
}

export function replaceTrigger(def: Definition, trigger: Trigger): Definition {
  return { ...def, triggers: def.triggers.map((t) => (t.id === trigger.id ? trigger : t)) };
}

export function removeTrigger(def: Definition, id: string): Definition {
  return { ...def, triggers: def.triggers.filter((t) => t.id !== id) };
}

export function removeSteps(def: Definition, ids: Iterable<string>, keptPath?: string): Definition {
  let out = def;
  for (const id of ids) out = removeStep(out, id, keptPath);
  return out;
}

export function goneFrom(def: Definition, now: Definition): string[] {
  const left = new Set(now.steps.map((s) => s.id));
  return def.steps.filter((s) => !left.has(s.id)).map((s) => s.id);
}

export function setDisabled(def: Definition, ids: ReadonlySet<string>, off: boolean): Definition {
  return { ...def, steps: def.steps.map((s) => (ids.has(s.id) ? { ...s, disabled: off } : s)) };
}

export function runOrder(def: Definition): string[] {
  const byId = new Map(def.steps.map((s) => [s.id, s]));
  const seen = new Set<string>();
  const visit = (id: string | null) => {
    if (id === null || seen.has(id) || !byId.has(id)) return;
    seen.add(id);
    const step = byId.get(id) as Step;
    for (const exit of exitsOf(step)) visit(exit.next);
  };
  for (const t of def.triggers) visit(t.start);
  for (const s of def.steps) visit(s.id);
  return [...seen];
}

function openEnd(steps: readonly Step[], entry: string): Place | null {
  const byId = new Map(steps.map((s) => [s.id, s]));
  const seen = new Set<string>();
  for (let at: string | null = entry; at !== null && !seen.has(at); ) {
    seen.add(at);
    const step = byId.get(at);
    if (!step || step.kind === 'goto') return null;
    const first = step.branches?.[0];
    if (first) {
      if ((first.next ?? null) === null || !byId.has(first.next ?? '')) return { step: step.id, branch: first.id };
      at = first.next ?? null;
    } else {
      if ((step.next ?? null) === null || !byId.has(step.next ?? '')) return { step: step.id, branch: null };
      at = step.next ?? null;
    }
  }
  return null;
}

function setNext(steps: Step[], place: Place, to: string | null): void {
  if ('trigger' in place) return;
  const at = steps.findIndex((s) => s.id === place.step);
  const step = steps[at];
  if (!step) return;
  steps[at] = place.branch === null ? { ...step, next: to } : { ...step, branches: (step.branches ?? []).map((b) => (b.id === place.branch ? { ...b, next: to } : b)) };
}

export function fragmentOf(def: Definition, ids: ReadonlySet<string>): Step[] {
  const keep = (next: string | null | undefined) => (next && ids.has(next) ? next : null);
  const steps: Step[] = runOrder(def)
    .filter((id) => ids.has(id))
    .map((id) => {
      const s = structuredClone(def.steps.find((step) => step.id === id) as Step);
      return { ...s, ...('next' in s ? { next: keep(s.next) } : {}), ...(s.branches ? { branches: s.branches.map((b) => ({ ...b, next: keep(b.next) })) } : {}) };
    });
  const targeted = new Set(steps.flatMap((s) => [s.next, ...(s.branches ?? []).map((b) => b.next)]).filter((n): n is string => typeof n === 'string'));
  const entries = steps.filter((s) => !targeted.has(s.id)).map((s) => s.id);
  for (let i = 0; i + 1 < entries.length; i++) {
    const end = openEnd(steps, entries[i] as string);
    if (end) setNext(steps, end, entries[i + 1] as string);
  }
  return steps;
}

export function pasteSteps(def: Definition, place: Place, fragment: readonly Step[]): { definition: Definition; ids: string[] } {
  if (fragment.length === 0) return { definition: def, ids: [] };
  const fresh = new Map(fragment.map((s) => [s.id, newId(s.kind)]));
  const here = new Set(def.steps.map((s) => s.id));
  const renamed = (next: string | null | undefined) => (next ? (fresh.get(next) ?? null) : null);
  const copies: Step[] = fragment.map((s) => {
    const copy: Step = { ...structuredClone(s), id: fresh.get(s.id) as string };
    if ('next' in copy) copy.next = renamed(copy.next);
    if (copy.branches) copy.branches = copy.branches.map((b) => ({ ...b, next: renamed(b.next) }));
    if (copy.kind === 'goto' && typeof copy['target'] === 'string') copy['target'] = fresh.get(copy['target']) ?? (here.has(copy['target']) ? copy['target'] : '');
    if (copy.kind === 'loop' && typeof copy['body'] === 'string') copy['body'] = fresh.get(copy['body']) ?? copy['body'];
    return copy;
  });
  const entry = copies[0] as Step;
  const end = openEnd(copies, entry.id);
  if (end) setNext(copies, end, nextAt(def, place));
  return { definition: pointAt({ ...def, steps: [...def.steps, ...copies] }, place, entry.id), ids: copies.map((c) => c.id) };
}

export function endPlace(def: Definition): Place {
  const targeted = new Set(def.steps.flatMap((s) => exitsOf(s).map((e) => e.next)).filter((n): n is string => n !== null));
  const { start } = def.triggers[0] ?? { start: def.steps.find((s) => !targeted.has(s.id))?.id ?? null };
  const end = start === null ? null : openEnd(def.steps, start);
  return end ?? { trigger: def.triggers[0]?.id ?? '' };
}

export function afterStep(step: Step): Place {
  return { step: step.id, branch: step.branches?.[0]?.id ?? null };
}

export function moveStep(def: Definition, id: string, direction: 'up' | 'down'): Definition | null {
  const step = def.steps.find((s) => s.id === id);
  if (!step || branching(step) || step.kind === 'goto') return null;
  if (direction === 'up') {
    if (def.triggers.some((t) => t.start === id)) return null;
    const before = def.steps.filter((s) => exitsOf(s).some((e) => e.next === id));
    const only = before[0];
    if (!only || before.length !== 1) return null;
    return insertBefore(removeStep(def, id), only.id, { ...step, next: null });
  }
  const after = def.steps.find((s) => s.id === (step.next ?? null));
  if (!after || branching(after) || after.kind === 'goto') return null;
  return insertStep(removeStep(def, id), { step: after.id, branch: null }, { ...step, next: null });
}

export const PATH_KINDS: readonly string[] = ['if-else', 'split', 'router'];
const LAST_IS_DEFAULT: readonly string[] = ['if-else', 'router'];

export const isDefaultPath = (step: Step, index: number) => LAST_IS_DEFAULT.includes(step.kind) && index === (step.branches?.length ?? 0) - 1;

export function addPath(step: Step): Step {
  const branches = step.branches ?? [];
  const fresh: Branch = {
    id: newKey('branch', new Set(branches.map((b) => b.id))),
    name: '',
    next: null,
    ...(step.kind === 'if-else' ? { condition: { field: 'tags', op: 'contains', value: '' } } : {}),
    ...(step.kind === 'router' ? { values: [] } : {}),
    ...(step.kind === 'split' ? { percent: 0 } : {}),
  };
  return { ...step, branches: LAST_IS_DEFAULT.includes(step.kind) ? [...branches.slice(0, -1), fresh, ...branches.slice(-1)] : [...branches, fresh] };
}

export function movePath(step: Step, branchId: string, direction: 'up' | 'down'): Step | null {
  const branches = [...(step.branches ?? [])];
  const at = branches.findIndex((b) => b.id === branchId);
  const to = direction === 'up' ? at - 1 : at + 1;
  if (at < 0 || to < 0 || to >= branches.length || isDefaultPath(step, at) || isDefaultPath(step, to)) return null;
  [branches[at], branches[to]] = [branches[to] as Branch, branches[at] as Branch];
  return { ...step, branches };
}

export interface Point {
  x: number;
  y: number;
}

interface LayoutGraph {
  setGraph(label: { rankdir: string; nodesep: number; ranksep: number }): void;
  setNode(id: string, label: { width: number; height: number }): void;
  setEdge(from: string, to: string, label: object, name: string): void;
  edge(from: string, to: string, name: string): { points: Point[] } | undefined;
  node(id: string): { x: number; y: number; width: number; rank: number; order: number; edgeObj?: { name: string } } | undefined;
  nodes(): string[];
  successors(id: string): string[] | undefined;
}
const layoutLib = dagre as unknown as { graphlib: { Graph: new (options: { multigraph: boolean }) => LayoutGraph }; layout: (graph: LayoutGraph, options: { customOrder: (graph: LayoutGraph) => void }) => void };

export const SIZE = { trigger: { width: 280, height: 96 }, step: { width: 280, height: 68 }, end: { width: 120, height: 64 }, addTrigger: { width: 200, height: 96 } } as const;

export type CanvasNode =
  | { id: string; type: 'trigger'; trigger: Trigger; x: number; y: number }
  | { id: string; type: 'step'; step: Step; x: number; y: number }
  | { id: string; type: 'end'; place: Place; x: number; y: number }
  | { id: string; type: 'add-trigger'; x: number; y: number };

export interface CanvasEdge {
  id: string;
  source: string;
  target: string;
  place: Place | null;
  branch: Branch | null;
  placeholder?: boolean;
  bends: Point[];
}

const PATH_NAME_WIDTH = 176;

function inListedOrder(graph: LayoutGraph, edges: readonly CanvasEdge[]): void {
  const listed = new Map(edges.map((edge, i) => [edge.id, i]));
  const reached = new Set<string>();
  const taken = new Map<number, number>();
  const visit = (id: string) => {
    const node = graph.node(id);
    if (!node || reached.has(id)) return;
    reached.add(id);
    node.order = taken.get(node.rank) ?? 0;
    taken.set(node.rank, node.order + 1);
    const at = (next: string) => listed.get(graph.node(next)?.edgeObj?.name ?? '') ?? edges.length;
    const next = [...(graph.successors(id) ?? [])].sort((x, y) => at(x) - at(y));
    for (const to of next) {
      const bend = graph.node(to);
      if (!node.edgeObj && bend?.edgeObj && edges[at(to)]?.branch) bend.width = PATH_NAME_WIDTH;
    }
    next.forEach(visit);
  };
  const nodes = graph.nodes();
  const top = (id: string) => (id.startsWith('t:') ? 0 : id.startsWith('s:') ? 1 : 2);
  [...nodes].sort((x, y) => top(x) - top(y)).forEach(visit);
}

export function layoutDefinition(def: Definition): { nodes: CanvasNode[]; edges: CanvasEdge[] } {
  const ids = new Set(def.steps.map((s) => s.id));
  type Unplaced = CanvasNode extends infer N ? (N extends CanvasNode ? Omit<N, 'x' | 'y'> : never) : never;
  type Spec = { id: string; size: { width: number; height: number }; node: Unplaced };
  const specs: Spec[] = [];
  const ends: Spec[] = [];
  const edges: CanvasEdge[] = [];
  const target = (from: string, place: Place, next: string | null, branch: Branch | null) => {
    if (next !== null && ids.has(next)) {
      edges.push({ id: `${from}->${next}:${placeKey(place)}`, source: from, target: `s:${next}`, place, branch, bends: [] });
      return;
    }
    const shared = 'trigger' in place ? 'e:triggers' : null;
    const endId = shared ?? `e:${placeKey(place)}`;
    if (!ends.some((e) => e.id === endId)) ends.push({ id: endId, size: SIZE.end, node: { id: endId, type: 'end', place } });
    edges.push({ id: `${from}->${endId}`, source: from, target: endId, place: null, branch, bends: [] });
  };
  for (const trigger of def.triggers) specs.push({ id: `t:${trigger.id}`, size: SIZE.trigger, node: { id: `t:${trigger.id}`, type: 'trigger', trigger } });
  specs.push({ id: 'add-trigger', size: SIZE.addTrigger, node: { id: 'add-trigger', type: 'add-trigger' } });
  for (const step of def.steps) specs.push({ id: `s:${step.id}`, size: SIZE.step, node: { id: `s:${step.id}`, type: 'step', step } });
  for (const trigger of def.triggers) target(`t:${trigger.id}`, { trigger: trigger.id }, trigger.start, null);
  if (def.triggers.length === 0 && def.steps.length === 0) ends.push({ id: 'e:none', size: SIZE.end, node: { id: 'e:none', type: 'end', place: { trigger: '' } } });
  for (const step of def.steps) {
    for (const exit of exitsOf(step)) target(`s:${step.id}`, { step: step.id, branch: exit.branch?.id ?? null }, exit.next, exit.branch);
    if (step.kind === 'goto' && typeof step['target'] === 'string' && ids.has(step['target'])) {
      edges.push({ id: `s:${step.id}->goto`, source: `s:${step.id}`, target: `s:${step['target']}`, place: null, branch: null, bends: [] });
    }
  }
  const first = def.triggers[0]?.start ?? null;
  const merge = first !== null && ids.has(first) ? `s:${first}` : ends.some((e) => e.id === 'e:triggers') ? 'e:triggers' : ends.some((e) => e.id === 'e:none') ? 'e:none' : null;
  if (merge) edges.push({ id: 'add-trigger->merge', source: 'add-trigger', target: merge, place: null, branch: null, placeholder: true, bends: [] });
  const order = new Map<string, number>();
  const seen = (id: string) => (order.has(id) ? undefined : order.set(id, order.size));
  for (const trigger of def.triggers) seen(`t:${trigger.id}`);
  seen('add-trigger');
  const queue = def.triggers.map((t) => `t:${t.id}`);
  for (let at = 0; at < queue.length; at++) {
    for (const edge of edges) {
      if (edge.source !== queue[at] || edge.placeholder || order.has(edge.target)) continue;
      seen(edge.target);
      if (edge.target.startsWith('s:')) queue.push(edge.target);
    }
  }
  const rank = (id: string) => order.get(id) ?? Number.MAX_SAFE_INTEGER;
  const all = [...specs, ...ends].sort((a, b) => rank(a.id) - rank(b.id));
  const graph = new layoutLib.graphlib.Graph({ multigraph: true });
  graph.setGraph({ rankdir: 'TB', nodesep: 48, ranksep: 56 });
  const laidOut = (id: string) => id !== 'add-trigger' || def.triggers.length === 0;
  for (const spec of all) if (laidOut(spec.id)) graph.setNode(spec.id, { width: spec.size.width, height: spec.size.height });
  for (const edge of edges) if (laidOut(edge.source)) graph.setEdge(edge.source, edge.target, {}, edge.id);
  layoutLib.layout(graph, { customOrder: (ranked) => inListedOrder(ranked, edges) });
  for (const edge of edges) edge.bends = graph.edge(edge.source, edge.target, edge.id)?.points.slice(1, -1) ?? [];
  const nodes = all.map((spec) => {
    const at = graph.node(spec.id);
    return { ...spec.node, x: (at?.x ?? 0) - spec.size.width / 2, y: (at?.y ?? 0) - spec.size.height / 2 };
  });
  const triggers = nodes.filter((n) => n.type === 'trigger');
  const add = nodes.find((n) => n.type === 'add-trigger');
  if (add && triggers.length > 0) {
    add.x = triggers.reduce((right, n) => Math.max(right, n.x + SIZE.trigger.width), -Infinity) + 48;
    add.y = triggers[0]?.y ?? add.y;
  }
  return { nodes, edges };
}

const TURN = 12;
const CORNER = 8;

export function linePath(from: Point, bends: readonly Point[], to: Point): string {
  const corners: Point[] = [from];
  [...bends, to].forEach((next, i) => {
    const last = i === 0 ? from : (bends[i - 1] as Point);
    const down = Math.sign(next.y - last.y) * TURN;
    const y = i % 2 === 0 ? next.y - down : last.y + down;
    if (next.x !== last.x) corners.push({ x: last.x, y }, { x: next.x, y });
  });
  corners.push(to);
  const toward = (a: Point, b: Point) => {
    const length = Math.hypot(b.x - a.x, b.y - a.y) || 1;
    const part = Math.min(CORNER, length / 2) / length;
    return `${a.x + (b.x - a.x) * part},${a.y + (b.y - a.y) * part}`;
  };
  const turns = corners.slice(1, -1).map((corner, i) => `L${toward(corner, corners[i] as Point)} Q${corner.x},${corner.y} ${toward(corner, corners[i + 2] as Point)}`);
  return [`M${from.x},${from.y}`, ...turns, `L${to.x},${to.y}`].join(' ');
}

export function stepChoiceWords(definition: Definition, among: readonly Step[], id: string, t: Translate): string {
  const name = nameOf(definition, id, t) ?? t('automation.trigger.gone');
  if (among.filter((s) => nameOf(definition, s.id, t) === name).length < 2) return name;
  return t('automation.panel.stepInOrder', { name, number: runOrder(definition).indexOf(id) + 1 });
}
