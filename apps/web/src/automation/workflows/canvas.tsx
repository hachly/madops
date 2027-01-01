// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Icon, Menu, MenuContent, MenuItem, MenuTrigger, Mono, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, cn } from '@mados/ui';
import '@xyflow/react/dist/base.css';
import {
  Background,
  BaseEdge,
  EdgeLabelRenderer,
  Handle,
  MiniMap,
  Panel,
  Position,
  ReactFlow,
  ReactFlowProvider,
  applyNodeChanges,
  useReactFlow,
  useStoreApi,
  useViewport,
  type Edge,
  type EdgeProps,
  type Node,
  type NodeChange,
  type NodeProps,
} from '@xyflow/react';
import { ChartColumn, CircleAlert, Copy, Hand, Maximize, Minus, MoreHorizontal, Plus, StickyNote as StickyIcon, Trash2, Zap } from 'lucide-react';
import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent, type MouseEvent } from 'react';
import { CanvasMenu, ShortcutsHelp, shortcutOf, type CanvasCommands, type MenuAt, type MenuTarget } from './canvas-menu.tsx';
import { ErrorsTool, SearchTool, type CanvasProblem } from './canvas-tools.tsx';
import { STICKY_FILL } from './notes.tsx';
import { problemsSaid } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { endPlace, layoutDefinition, linePath, SIZE, stepChoiceWords, type CanvasEdge, type Place, type Point } from './graph.ts';
import { kindWords, stepIcon, triggerIcon, type StepChoice } from './steps.ts';
import { linkedOf, useRecordKinds } from './forms/target.tsx';
import { useTriggerWords } from './names.ts';
import { branchWords, clockWords, filterSummary, scheduleWords, stepSummary } from './summaries.ts';
import type { Definition, Step, StickyNote, Trigger, TriggerKind, WorkflowNotes } from './types.ts';
import type { Held } from './use-draft.ts';

export interface CanvasActions {
  add: (place: Place, choice: StepChoice) => void;
  pick: (place: Place) => void;
  focus: { id: string; at: number } | null;
  errors: readonly CanvasProblem[];
  find: (id: string) => void;
  copyTrigger: (id: string) => void;
  deleteTrigger: (id: string) => void;
  openStep: (id: string) => void;
  openTrigger: (id: string) => void;
  addTrigger: () => void;
  selected: string | null;
  problems: ReadonlyMap<string, string>;
  unsaved: ReadonlyMap<string, Held>;
  triggerKinds: readonly TriggerKind[];
  readOnly: boolean;
  editAccess: 'pending' | 'granted' | 'denied' | 'unknown';
  stats: CanvasStats;
  notes: CanvasNotes;
  selection: ReadonlySet<string>;
  select: (ids: ReadonlySet<string>) => void;
  commands: CanvasCommands;
}

export interface CanvasNotes {
  steps: ReadonlyMap<string, string>;
  sticky: readonly StickyNote[];
  all: WorkflowNotes;
  open: boolean;
  toggle: () => void;
}

const STICKY = { width: 200, height: 88 } as const;

export interface StepCounts {
  entered: number;
  waiting: number;
  done: number;
  skipped: number;
  stopped: number;
}

export const STATS_PERIODS = ['7', '30', '90', 'all'] as const;
export type StatsPeriod = (typeof STATS_PERIODS)[number];

export interface CanvasStats {
  on: boolean;
  period: StatsPeriod;
  toggle: () => void;
  setPeriod: (period: StatsPeriod) => void;
  loaded: boolean;
  steps: ReadonlyMap<string, StepCounts>;
  triggers: ReadonlyMap<string, number>;
  openStep: (stepId: string) => void;
}

interface NodeActions extends CanvasActions {
  openMenu: (from: HTMLElement, pointer: Point | null) => void;
}

const Actions = createContext<NodeActions | null>(null);

function useActions(): NodeActions {
  const value = useContext(Actions);
  if (!value) throw new Error('canvas nodes need the canvas actions');
  return value;
}

const hidden = 'opacity-0';
const isObjectKind = (value: unknown) => typeof value === 'string' && value.startsWith('custom:');

function TriggerNode({ data }: NodeProps<Node<{ trigger: Trigger }>>) {
  const { t, prefs, format } = useApp();
  const { openTrigger, selected, problems, unsaved, triggerKinds, stats, readOnly, copyTrigger, deleteTrigger } = useActions();
  const trigger = data.trigger;
  const held = selected === trigger.id ? undefined : unsaved.get(trigger.id);
  const problem = held ? problemsSaid(held.problems) : problems.get(trigger.id);
  const { base, value } = useTriggerWords(trigger, triggerKinds);
  const title = value ? `${base}: ${value}` : base;
  const when = trigger.kind === 'schedule' ? scheduleWords(trigger.options, t, clockWords(format.dateLocale, prefs.hourCycle, format.list)) : '';
  return (
    <div className="relative size-full">
      <div className={cn('flex size-full flex-col rounded-md border bg-surface', selected === trigger.id ? 'border-accent' : 'border-border-strong')}>
        <button type="button" onClick={() => openTrigger(trigger.id)} data-testid={`trigger-${trigger.id}`} className="nodrag flex min-h-0 flex-1 items-center gap-3 rounded-t-md px-3 text-start hover:bg-hover">
          <span className="flex size-8 shrink-0 items-center justify-center rounded-md bg-accent-soft text-text-accent">
            <Icon icon={triggerIcon(trigger)} size="sm" />
          </span>
          <span className="flex min-w-0 flex-1 flex-col">
            <span className="text-caption text-text-muted">{t('automation.canvas.trigger')}</span>
            <span className="truncate text-body-medium text-text">{base}</span>
            {value ? <span className="truncate text-caption text-text-secondary">{value}</span> : null}
            {when ? (
              <span className="truncate text-caption text-text-secondary" data-testid={`trigger-when-${trigger.id}`}>
                {when}
              </span>
            ) : null}
          </span>
          {problem ? <Icon icon={CircleAlert} size="sm" className={cn('shrink-0', held && !held.fresh ? 'text-danger' : 'text-warning')} aria-label={problem} /> : null}
        </button>
        <div className="flex h-8 items-center gap-1 border-t border-border ps-3 pe-1 pointer-coarse:gap-5">
          <span className="min-w-0 flex-1 truncate text-caption text-text-muted" data-testid={`trigger-filters-${trigger.id}`}>
            {filterSummary(trigger.filter, t)}
          </span>
          <Button size="sm" variant={stats.on ? 'secondary' : 'ghost'} className="nodrag tap-area h-6 px-1.5 pointer-coarse:relative" aria-pressed={stats.on} onClick={stats.toggle} data-testid={`trigger-stats-${trigger.id}`}>
            {t('automation.canvas.stats')}
          </Button>
          <Button size="icon-sm" variant="ghost" className="nodrag tap-area size-6 pointer-coarse:relative" disabled={readOnly} aria-label={t('automation.canvas.copyTrigger', { trigger: title })} onClick={() => copyTrigger(trigger.id)} data-testid={`trigger-copy-${trigger.id}`}>
            <Icon icon={Copy} size="xs" />
          </Button>
          <Button size="icon-sm" variant="ghost" className="nodrag tap-area size-6 pointer-coarse:relative" disabled={readOnly} aria-label={t('automation.canvas.deleteTrigger', { trigger: title })} onClick={() => deleteTrigger(trigger.id)} data-testid={`trigger-delete-${trigger.id}`}>
            <Icon icon={Trash2} size="xs" />
          </Button>
        </div>
      </div>
      {stats.on && stats.loaded ? <TriggerCount count={stats.triggers.get(trigger.id) ?? 0} /> : null}
      <Handle type="source" position={Position.Bottom} className={hidden} isConnectable={false} />
    </div>
  );
}

function TriggerCount({ count }: { count: number }) {
  const { t, format } = useApp();
  return (
    <span className="absolute -top-2.5 end-2 rounded-full border border-border bg-surface px-2 text-caption text-text-secondary" data-testid="trigger-count">
      {t('automation.stats.enrolled', { count: format.number(count) })}
    </span>
  );
}

function StepCount({ stepId, counts }: { stepId: string; counts: StepCounts }) {
  const { t, format } = useApp();
  const { stats } = useActions();
  const parts = [
    t('automation.stats.entered', { count: format.number(counts.entered) }),
    ...(counts.waiting ? [t('automation.stats.waiting', { count: format.number(counts.waiting) })] : []),
    ...(counts.skipped ? [t('automation.stats.skipped', { count: format.number(counts.skipped) })] : []),
    ...(counts.stopped ? [t('automation.stats.stopped', { count: format.number(counts.stopped) })] : []),
  ];
  return (
    <span className="pointer-events-none absolute inset-x-2 -top-2.5 flex justify-end">
      <button
        type="button"
        onClick={() => stats.openStep(stepId)}
        className="nodrag pointer-events-auto flex max-w-full items-center rounded-full border border-border bg-surface px-2 text-caption text-text-secondary hover:bg-hover"
        aria-label={t('automation.stats.open', { counts: parts.join(', ') })}
        data-testid={`step-count-${stepId}`}
      >
        <Mono className="truncate text-mono-meta">{parts.join(' · ')}</Mono>
      </button>
    </span>
  );
}

function AddTriggerNode() {
  const { t } = useApp();
  const { addTrigger, readOnly } = useActions();
  return (
    <div className="relative size-full">
      <button
        type="button"
        disabled={readOnly}
        onClick={addTrigger}
        data-testid="add-trigger"
        className="nodrag flex size-full items-center justify-center gap-2 rounded-md border border-dashed border-border-strong bg-surface-subtle text-body text-text-secondary hover:bg-hover disabled:opacity-50"
      >
        <Icon icon={Zap} size="sm" />
        {t('automation.canvas.addTrigger')}
      </button>
      <Handle type="source" position={Position.Bottom} className={hidden} isConnectable={false} />
    </div>
  );
}

function StepNode({ data, selected: picked }: NodeProps<Node<{ step: Step; goesTo: string | null }>>) {
  const { t } = useApp();
  const { openStep, openMenu, selected, problems, unsaved, stats, notes } = useActions();
  const step = data.step;
  const name = step.name || t(kindWords(step));
  const records = useRecordKinds(isObjectKind(linkedOf(step['target'])?.kind));
  const summary = data.goesTo === null ? stepSummary(step, t, records) : t('automation.summary.goto', { step: data.goesTo });
  const note = notes.steps.get(step.id);
  const notSaved = selected === step.id ? undefined : unsaved.get(step.id);
  const problem = notSaved ? problemsSaid(notSaved.problems) : problems.get(step.id);
  return (
    <div className="relative w-full">
      <Handle type="target" position={Position.Top} className={hidden} isConnectable={false} />
      <button
        type="button"
        onClick={(e) => (e.shiftKey || e.metaKey || e.ctrlKey ? undefined : openStep(step.id))}
        data-testid={`step-${step.id}`}
        data-kind={step.kind}
        data-selected={picked ? 'true' : undefined}
        aria-pressed={picked}
        className={cn(
          'nodrag flex h-16 w-full items-center gap-3 rounded-md border bg-surface ps-3 pe-11 text-start shadow-none hover:bg-hover',
          picked ? 'border-accent bg-accent-soft hover:bg-accent-soft' : selected === step.id ? 'border-accent' : 'border-border',
          step.disabled ? 'opacity-60' : '',
        )}
      >
        <span className="flex size-8 shrink-0 items-center justify-center rounded-md bg-chip text-text-secondary">
          <Icon icon={stepIcon(step)} size="sm" />
        </span>
        <span className="flex min-w-0 flex-1 flex-col">
          <span className="truncate text-body-medium text-text">{name}</span>
          {notSaved || summary ? <span className="truncate text-caption text-text-muted">{notSaved ? t('automation.canvas.notSaved') : summary}</span> : null}
        </span>
        {note ? <Icon icon={StickyIcon} size="sm" className="shrink-0 text-text-muted" aria-label={t('automation.notes.hasNote', { note })} data-testid="step-note-mark" /> : null}
        {step.disabled ? <Badge>{t('automation.canvas.off')}</Badge> : null}
        {problem ? <Icon icon={CircleAlert} size="sm" className={cn('shrink-0', notSaved && !notSaved.fresh ? 'text-danger' : 'text-warning')} aria-label={problem} /> : null}
      </button>
      <Button
        size="icon-sm"
        variant="ghost"
        className="nodrag absolute end-2 top-1/2 -translate-y-1/2"
        aria-label={t('automation.canvas.stepMenu', { step: name })}
        aria-haspopup="menu"
        onClick={(e) => {
          const box = e.currentTarget.getBoundingClientRect();
          openMenu(e.currentTarget, { x: box.left, y: box.bottom });
        }}
        data-testid={`open-menu-${step.id}`}
      >
        <Icon icon={MoreHorizontal} size="sm" />
      </Button>
      {stats.on && stats.loaded ? <StepCount stepId={step.id} counts={stats.steps.get(step.id) ?? { entered: 0, waiting: 0, done: 0, skipped: 0, stopped: 0 }} /> : null}
      <Handle type="source" position={Position.Bottom} className={hidden} isConnectable={false} />
    </div>
  );
}

function StickyNode({ data }: NodeProps<Node<{ note: StickyNote }>>) {
  const { t } = useApp();
  const { notes } = useActions();
  return (
    <button
      type="button"
      onClick={() => (notes.open ? undefined : notes.toggle())}
      aria-label={t('automation.notes.openSticky', { note: data.note.text })}
      className={cn('nodrag flex size-full flex-col rounded-md border border-border p-2 text-start hover:border-border-strong', STICKY_FILL[data.note.color ?? 'yellow'])}
      data-testid="sticky-note"
      data-note={data.note.id}
    >
      <span className="line-clamp-4 whitespace-pre-wrap break-words text-small text-text">{data.note.text}</span>
    </button>
  );
}

function EndNode({ data }: NodeProps<Node<{ place: Place }>>) {
  const { t } = useApp();
  const { readOnly, pick } = useActions();
  return (
    <div className="flex w-full flex-col items-center gap-2">
      <Handle type="target" position={Position.Top} className={hidden} isConnectable={false} />
      <Button size="icon-sm" variant="secondary" className="nodrag rounded-full" disabled={readOnly} aria-label={t('automation.canvas.addStep')} onClick={() => pick(data.place)} data-testid="add-step-end">
        <Icon icon={Plus} size="sm" />
      </Button>
      <span className="rounded-full border border-border bg-surface px-3 font-mono text-mono-badge text-text-muted" data-testid="canvas-end">
        {t('automation.canvas.end')}
      </span>
    </div>
  );
}

function StepEdge({ id, sourceX, sourceY, targetX, targetY, data }: EdgeProps<Edge<{ edge: CanvasEdge; label: string | null }>>) {
  const { t } = useApp();
  const { readOnly, pick } = useActions();
  const edge = data?.edge;
  const [at = { x: sourceX, y: (sourceY + targetY) / 2 }, ...further] = edge?.bends ?? [];
  const path = linePath({ x: sourceX, y: sourceY }, [at, ...further], { x: targetX, y: targetY });
  if (edge?.placeholder) return <BaseEdge id={id} path={path} className="stroke-border-strong" strokeDasharray="4 4" />;
  const share = typeof edge?.branch?.percent === 'number' ? ` · ${edge.branch.percent}%` : '';
  const branchName = edge?.branch ? `${data?.label ?? edge.branch.id}${share}` : null;
  const jump = edge && edge.place === null && edge.target.startsWith('s:') && !edge.branch;
  return (
    <>
      <BaseEdge id={id} path={path} className={cn('stroke-border-strong', jump ? 'opacity-50' : '')} />
      {(edge?.place && !readOnly) || branchName ? (
        <EdgeLabelRenderer>
          <div className="pointer-events-none absolute start-0 top-0 translate-x-[var(--x)] translate-y-[var(--y)]" style={{ '--x': `${at.x}px`, '--y': `${at.y}px` } as CSSProperties}>
            <div className="nodrag nopan pointer-events-auto flex -translate-x-1/2 -translate-y-1/2 flex-col items-center gap-1">
              {branchName ? <span title={branchName} className="max-w-44 truncate rounded-sm border border-border bg-surface px-1.5 text-caption text-text-secondary">{branchName}</span> : null}
              {edge?.place && !readOnly ? (
                <Button size="icon-sm" variant="secondary" className="rounded-full" aria-label={t('automation.canvas.addStepHere')} onClick={() => (edge.place ? pick(edge.place) : undefined)} data-testid="add-step-between">
                  <Icon icon={Plus} size="xs" />
                </Button>
              ) : null}
            </div>
          </div>
        </EdgeLabelRenderer>
      ) : null}
    </>
  );
}

const noop = () => undefined;

const FIT = { maxZoom: 1, padding: { top: '72px', bottom: '72px', left: '32px', right: '32px' } } as const;

const nodeTypes = { trigger: TriggerNode, step: StepNode, end: EndNode, 'add-trigger': AddTriggerNode, sticky: StickyNode };
const edgeTypes = { step: StepEdge };

function Zoom({ pan, onPan }: { pan: boolean; onPan: (on: boolean) => void }) {
  const { t } = useApp();
  const flow = useReactFlow();
  const { zoom } = useViewport();
  return (
    <Panel position="bottom-left" className="glass flex items-center gap-1 rounded-md p-1">
      <Button size="icon-sm" variant={pan ? 'secondary' : 'ghost'} className="max-md:hidden" aria-label={t('automation.canvas.hand')} aria-pressed={pan} onClick={() => onPan(!pan)} data-testid="canvas-hand">
        <Icon icon={Hand} size="sm" />
      </Button>
      <Button size="icon-sm" variant="ghost" className="max-md:hidden" aria-label={t('automation.canvas.zoomIn')} onClick={() => void flow.zoomIn()}>
        <Icon icon={Plus} size="sm" />
      </Button>
      <Button size="sm" variant="ghost" className="min-w-12 px-1 font-mono text-mono-small tabular-nums max-md:hidden" aria-label={t('automation.canvas.zoomReset')} onClick={() => void flow.zoomTo(1, { duration: 200 })} data-testid="canvas-zoom-level">
        {t('automation.canvas.zoomLevel', { percent: Math.round(zoom * 100) })}
      </Button>
      <Button size="icon-sm" variant="ghost" className="max-md:hidden" aria-label={t('automation.canvas.zoomOut')} onClick={() => void flow.zoomOut()}>
        <Icon icon={Minus} size="sm" />
      </Button>
      <Button size="icon-sm" variant="ghost" aria-label={t('automation.canvas.fit')} onClick={() => void flow.fitView(FIT)}>
        <Icon icon={Maximize} size="sm" />
      </Button>
    </Panel>
  );
}

function StatsBar({ onAddAction, steps }: { onAddAction: () => void; steps: readonly { id: string; name: string }[] }) {
  const { t, format } = useApp();
  const { stats, notes, addTrigger, readOnly, commands, errors, find } = useActions();
  const count = notes.steps.size + notes.sticky.length;
  return (
    <Panel position="top-right" className="glass flex items-center gap-1 rounded-md p-1">
      <ErrorsTool problems={errors} onProblem={find} />
      <SearchTool steps={steps} onFind={find} />
      <Button size="sm" variant={notes.open ? 'secondary' : 'ghost'} aria-pressed={notes.open} onClick={notes.toggle} data-testid="notes-toggle">
        <Icon icon={StickyIcon} size="sm" />
        {count > 0 ? t('automation.notes.buttonCount', { count: format.number(count) }) : t('automation.notes.button')}
      </Button>
      <Button size="sm" variant={stats.on ? 'secondary' : 'ghost'} aria-pressed={stats.on} onClick={stats.toggle} data-testid="stats-toggle">
        <Icon icon={ChartColumn} size="sm" />
        {t('automation.stats.button')}
      </Button>
      {stats.on ? (
        <Select value={stats.period} onValueChange={(value) => stats.setPeriod(value as StatsPeriod)}>
          <SelectTrigger className="h-control-sm w-40" aria-label={t('automation.stats.period')} data-testid="stats-period">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {STATS_PERIODS.map((p) => (
              <SelectItem key={p} value={p}>
                {t(`automation.stats.period.${p}` as MessageKey)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      ) : null}
      <Menu>
        <MenuTrigger asChild>
          <Button size="sm" variant="primary" disabled={readOnly} data-testid="canvas-add">
            <Icon icon={Plus} size="sm" />
            {t('automation.canvas.add')}
          </Button>
        </MenuTrigger>
        <MenuContent align="end">
          <MenuItem onSelect={addTrigger} data-testid="canvas-add-trigger">
            <Icon icon={Zap} size="sm" className="text-text-muted" />
            {t('automation.picker.addTrigger')}
          </MenuItem>
          <MenuItem onSelect={onAddAction} data-testid="canvas-add-action">
            <Icon icon={Plus} size="sm" className="text-text-muted" />
            {t('automation.picker.addAction')}
          </MenuItem>
          <MenuItem onSelect={commands.addSticky} data-testid="canvas-add-sticky">
            <Icon icon={StickyIcon} size="sm" className="text-text-muted" />
            {t('automation.menu.addSticky')}
          </MenuItem>
        </MenuContent>
      </Menu>
    </Panel>
  );
}

function ShortcutsBar({ help, onHelp }: { help: boolean; onHelp: (open: boolean) => void }) {
  return (
    <Panel position="top-left" className="glass flex rounded-md p-1 max-md:hidden">
      <ShortcutsHelp open={help} onOpenChange={onHelp} />
    </Panel>
  );
}

const READABLE = 0.75;

function FitOnGrow({ nodes }: { nodes: readonly Node[] }) {
  const flow = useReactFlow();
  const store = useStoreApi();
  const latest = useRef(nodes);
  latest.current = nodes;
  const seen = useRef<ReadonlySet<string>>(new Set());
  const fit = useCallback(async () => {
    const [before, known, now] = [flow.getViewport(), seen.current, latest.current];
    seen.current = new Set(now.map((n) => n.id));
    await flow.fitView({ ...FIT, duration: 0 });
    if (flow.getZoom() >= READABLE) return;
    const opening = known.size === 0;
    const at = now.find((n) => !known.has(n.id) && (n.type === 'trigger' || n.type === 'step'));
    if (!at) return void flow.setViewport(before);
    const middle = at.position.x + (at.width ?? 0) / 2;
    if (opening) return void flow.setViewport({ x: store.getState().width / 2 - middle * READABLE, y: 72 - at.position.y * READABLE, zoom: READABLE });
    void flow.setCenter(middle, at.position.y + (at.height ?? 0) / 2, { zoom: Math.min(1, Math.max(before.zoom, READABLE)), duration: 0 });
  }, [flow, store]);
  useEffect(() => {
    let frame = window.requestAnimationFrame(() => {
      frame = window.requestAnimationFrame(() => void fit());
    });
    return () => window.cancelAnimationFrame(frame);
  }, [nodes.length, fit]);
  return null;
}

const sizeOf = (type: string) => (type === 'trigger' ? SIZE.trigger : type === 'step' ? SIZE.step : type === 'end' ? SIZE.end : SIZE.addTrigger);

const mapColour = (node: Node) => (node.type === 'trigger' ? 'var(--accent-soft)' : node.type === 'sticky' ? 'var(--warning-soft)' : 'var(--chip)');

function stickyNodes(sticky: readonly StickyNote[], laid: readonly { id: string; x: number; y: number; type: string }[]): Node[] {
  const gap = 12;
  const left = laid.reduce((least, n) => Math.min(least, n.x), 0);
  const top = laid.reduce((least, n) => Math.min(least, n.y), 0);
  const stacked = new Map<string, number>();
  return sticky.map((note) => {
    const step = note.nearStepId === null ? undefined : laid.find((n) => n.type === 'step' && n.id === `s:${note.nearStepId}`);
    const key = step ? step.id : '';
    const at = stacked.get(key) ?? 0;
    stacked.set(key, at + 1);
    const position = step ? { x: step.x + SIZE.step.width + 32, y: step.y + at * (STICKY.height + gap) } : { x: left - STICKY.width - 32, y: top + at * (STICKY.height + gap) };
    return { id: `n:${note.id}`, type: 'sticky', position, data: { note }, width: STICKY.width, height: STICKY.height, draggable: false, connectable: false, selectable: false };
  });
}

function targetOf(node: HTMLElement | null): MenuTarget {
  const id = node?.dataset['id'] ?? '';
  if (id.startsWith('s:')) return { kind: 'step', id: id.slice(2) };
  if (id.startsWith('n:')) return { kind: 'note', id: id.slice(2) };
  return { kind: 'canvas' };
}

function FocusOn({ focus }: { focus: { id: string; at: number } | null }) {
  const flow = useReactFlow();
  useEffect(() => {
    if (!focus) return;
    const timer = window.setTimeout(() => {
      const node = flow.getNode(`s:${focus.id}`) ?? flow.getNode(`t:${focus.id}`);
      if (!node) return;
      const width = node.width ?? node.measured?.width ?? 0;
      const height = node.height ?? node.measured?.height ?? 0;
      void flow.setCenter(node.position.x + width / 2, node.position.y + height / 2, { zoom: Math.max(flow.getZoom(), 1), duration: 300 });
    }, 60);
    return () => window.clearTimeout(timer);
  }, [focus, flow]);
  return null;
}

function FitHandle({ fit }: { fit: { current: () => void } }) {
  const flow = useReactFlow();
  useEffect(() => {
    fit.current = () => void flow.fitView({ ...FIT, duration: 200 });
  }, [fit, flow]);
  return null;
}

export function WorkflowCanvas({ definition, actions }: { definition: Definition; actions: CanvasActions }) {
  const { t, prefs } = useApp();
  const sticky = actions.notes.sticky;
  const stepNames = useMemo(() => definition.steps.map((s) => ({ id: s.id, name: s.name || t(kindWords(s)) })), [definition.steps, t]);
  const { selection, select, commands, editAccess, readOnly } = actions;
  const pendingDelete = useRef<{ from: HTMLElement; selection: ReadonlySet<string>; definition: Definition; ids: string[]; at: number } | null>(null);
  const cancelDelete = () => { pendingDelete.current = null; };
  useEffect(() => {
    const key = pendingDelete.current;
    if (!key || editAccess === 'pending') return;
    cancelDelete();
    if (editAccess !== 'granted' || readOnly || Date.now() - key.at > 2000) return;
    if (key.from === document.activeElement && document.hasFocus() && key.definition === definition && key.selection === selection) commands.remove(key.ids);
  }, [commands, definition, selection, readOnly, editAccess]);
  const { nodes, edges } = useMemo(() => {
    const laid = layoutDefinition(definition);
    return {
      nodes: [
        ...laid.nodes.map((n): Node => {
          const size = sizeOf(n.type);
          const data: Record<string, unknown> = n.type === 'trigger' ? { trigger: n.trigger } : n.type === 'step' ? { step: n.step, goesTo: n.step.kind === 'goto' && typeof n.step['target'] === 'string' && n.step['target'] ? stepChoiceWords(definition, definition.steps, n.step['target'], t) : null } : n.type === 'end' ? { place: n.place } : {};
          return { id: n.id, type: n.type, position: { x: n.x, y: n.y }, data, width: size.width, height: size.height, draggable: false, connectable: false, selectable: n.type === 'step' };
        }),
        ...stickyNodes(sticky, laid.nodes),
      ],
      edges: laid.edges.map((e): Edge => {
        const label = e.branch ? branchWords(definition.steps.find((s) => `s:${s.id}` === e.source), e.branch.id, t) : null;
        return { id: e.id, source: e.source, target: e.target, type: 'step', data: { edge: e, label }, selectable: false, focusable: false };
      }),
    };
  }, [definition, sticky, t]);
  const [shown, setShown] = useState<Node[]>(nodes);
  useEffect(() => setShown((now) => nodes.map((n) => {
    const measured = now.find((o) => o.id === n.id)?.measured;
    return measured ? { ...n, measured } : n;
  })), [nodes]);
  const withSelection = useMemo(() => shown.map((n) => (n.selectable ? { ...n, selected: selection.has(n.id.slice(2)) } : n)), [shown, selection]);
  const picked = useRef(selection);
  useEffect(() => {
    picked.current = selection;
  }, [selection]);
  const onNodesChange = useCallback(
    (changes: NodeChange[]) => {
      const next = new Set(picked.current);
      let moved = false;
      for (const change of changes) {
        if (change.type !== 'select' || !change.id.startsWith('s:')) continue;
        const id = change.id.slice(2);
        if (change.selected === next.has(id)) continue;
        if (change.selected) next.add(id);
        else next.delete(id);
        moved = true;
      }
      if (moved) select(next);
      const rest = changes.filter((c) => c.type !== 'select');
      if (rest.length) setShown((now) => applyNodeChanges(rest, now));
    },
    [select],
  );

  const section = useRef<HTMLElement>(null);
  const fit = useRef<() => void>(noop);
  const [menu, setMenu] = useState<MenuAt | null>(null);
  const [help, setHelp] = useState(false);
  const [pan, setPan] = useState(true);
  const openMenu = (from: HTMLElement, pointer: Point | null) => {
    const node = from.closest<HTMLElement>('.react-flow__node');
    const target = targetOf(node);
    if (target.kind === 'step' && !selection.has(target.id)) select(new Set([target.id]));
    const box = (node ?? section.current ?? from).getBoundingClientRect();
    const inside = pointer !== null && pointer.x >= box.left && pointer.x <= box.right && pointer.y >= box.top && pointer.y <= box.bottom;
    const at = inside && pointer ? pointer : node ? { x: box.left + 24, y: box.bottom - 8 } : { x: box.left + box.width / 2, y: box.top + box.height / 3 };
    const frame = section.current?.getBoundingClientRect() ?? { left: 0, top: 0 };
    setMenu({ target, x: at.x - frame.left, y: at.y - frame.top, back: from.closest<HTMLElement>('[aria-haspopup="menu"]') ?? node?.querySelector<HTMLElement>('button') ?? section.current });
  };
  const ours = (target: EventTarget) => target instanceof Node && section.current?.contains(target) === true;
  const onContextMenu = (e: MouseEvent<HTMLElement>) => {
    if (!ours(e.target)) return;
    const from = e.target as HTMLElement;
    if (from.closest('.react-flow__panel, input, textarea')) return;
    e.preventDefault();
    openMenu(from, e.clientX === 0 && e.clientY === 0 ? null : { x: e.clientX, y: e.clientY });
  };
  const onKeyDown = (e: KeyboardEvent<HTMLElement>) => {
    cancelDelete();
    if (!ours(e.target)) return;
    const from = e.target as HTMLElement;
    if (from.closest('input, textarea, select, [contenteditable="true"], [role="menu"], [role="dialog"], .react-flow__panel')) return;
    const which = shortcutOf(e);
    if (!which) return;
    const focused = from.closest<HTMLElement>('.react-flow__node')?.dataset['id'] ?? '';
    const acting = selection.size > 0 ? [...selection] : focused.startsWith('s:') ? [focused.slice(2)] : [];
    const act: Partial<Record<typeof which, () => void>> = {
      menu: () => openMenu(from, null),
      help: () => setHelp(true),
      undo: commands.undo,
      redo: commands.redo,
      selectAll: commands.selectAll,
      ...(commands.canPaste() ? { paste: () => commands.paste() } : {}),
      ...(selection.size > 0 ? { clear: () => select(new Set()) } : {}),
      ...(acting.length > 0
        ? { copy: () => commands.copy(acting), cut: () => commands.cut(acting), duplicate: () => commands.duplicate(acting), delete: () => commands.remove(acting) }
        : {}),
    };
    const run = act[which];
    if (!run) return;
    e.preventDefault();
    if (which === 'delete' && editAccess === 'pending') {
      pendingDelete.current = { from, selection, definition, ids: acting, at: Date.now() };
      return;
    }
    run();
  };

  return (
    <Actions.Provider value={{ ...actions, openMenu }}>
      <section
        ref={section}
        dir="ltr"
        tabIndex={0}
        aria-label={t('automation.canvas.label')}
        data-testid="workflow-canvas"
        className="@container/canvas relative h-full min-h-0 flex-1 bg-surface-subtle outline-none focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent"
        onContextMenu={onContextMenu}
        onKeyDown={onKeyDown}
        onBlurCapture={cancelDelete}
        onPointerDownCapture={(e) => {
          cancelDelete();
          if (!ours(e.target)) return;
          const from = e.target as HTMLElement;
          if (from.closest('input, textarea, select, a, .react-flow__panel')) return;
          const step = from.closest<HTMLElement>('.react-flow__node')?.querySelector<HTMLElement>('button');
          if (step) step.focus({ preventScroll: true });
          else if (!from.closest('button') && section.current && !section.current.contains(document.activeElement)) section.current.focus({ preventScroll: true });
        }}
      >
        <ReactFlowProvider>
          <ReactFlow
            nodes={withSelection}
            onNodesChange={onNodesChange}
            edges={edges}
            nodeTypes={nodeTypes}
            edgeTypes={edgeTypes}
            nodesDraggable={false}
            nodesConnectable={false}
            elementsSelectable
            selectionKeyCode="Shift"
            multiSelectionKeyCode={MULTI_KEYS}
            panOnDrag={pan}
            selectionOnDrag={!pan}
            proOptions={PRO_OPTIONS}
            fitView
            fitViewOptions={FIT}
            minZoom={0.2}
            maxZoom={1.5}
            deleteKeyCode={null}
            onNodeClick={noop}
            colorMode={prefs.theme}
          >
            <Background gap={24} size={1} color="var(--border-strong)" />
            <ShortcutsBar help={help} onHelp={setHelp} />
            <Zoom pan={pan} onPan={setPan} />
            <StatsBar onAddAction={() => actions.pick(endPlace(definition))} steps={stepNames} />
            <MiniMap position="bottom-right" pannable zoomable ariaLabel={t('automation.canvas.minimap')} className="glass overflow-hidden rounded-md @max-5xl/canvas:hidden" nodeColor={mapColour} nodeBorderRadius={4} maskColor="var(--hover)" bgColor="var(--surface)" />
            <FitOnGrow nodes={nodes} />
            <FitHandle fit={fit} />
            <FocusOn focus={actions.focus} />
          </ReactFlow>
        </ReactFlowProvider>
        <CanvasMenu at={menu} onClose={() => setMenu(null)} commands={commands} definition={definition} notes={actions.notes.all} selection={selection} onFit={() => fit.current()} />
      </section>
    </Actions.Provider>
  );
}

const MULTI_KEYS = ['Shift', 'Meta', 'Control'];
const PRO_OPTIONS = { hideAttribution: true };
