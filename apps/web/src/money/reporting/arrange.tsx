// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { cn, Icon } from '@mados/ui';
import { GripHorizontal } from 'lucide-react';
import { useEffect, useRef, useState, type CSSProperties, type KeyboardEvent, type PointerEvent as ReactPointerEvent } from 'react';
import { createPortal } from 'react-dom';
import { useApi } from '../../api/api-context.tsx';
import { useAllowed } from '../../api/boot.ts';
import { useApp } from '../../app-context.tsx';
import { useSettingsChange } from '../../settings/access.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { isLive, LIVE_READ_LIST, LIVE_READS } from './live-lists.tsx';
import { REPORT_READS, type Dashboard, type DashboardFigure, type Period, type Widget } from './types.ts';
import { isUnsaved, useEdit } from './unsaved.ts';
import { WidgetMenu, type ArrangeItem } from './widget-menu.tsx';
import { WidgetCard, useMetricTitle } from './widgets.tsx';
import { errorOf } from '../../api/tools.ts';

type Layout = Widget['layout'];
const COLUMNS = 12;
const MAX_ROWS = 24;
const DRAG_AFTER = 4;

const clamp = (n: number, min: number, max: number) => Math.min(max, Math.max(min, n));

export function pack(sizes: readonly Pick<Layout, 'w' | 'h'>[]): Layout[] {
  const taken = new Set<string>();
  const free = (x: number, y: number, w: number, h: number) => {
    for (let dy = 0; dy < h; dy++) for (let dx = 0; dx < w; dx++) if (taken.has(`${x + dx},${y + dy}`)) return false;
    return true;
  };
  let cx = 0;
  let cy = 0;
  return sizes.map((size) => {
    const w = clamp(Math.round(size.w), 1, COLUMNS);
    const h = clamp(Math.round(size.h), 1, MAX_ROWS);
    let x = cx;
    let y = cy;
    while (x + w > COLUMNS || !free(x, y, w, h)) {
      x++;
      if (x + w > COLUMNS) {
        x = 0;
        y++;
      }
    }
    for (let dy = 0; dy < h; dy++) for (let dx = 0; dx < w; dx++) taken.add(`${x + dx},${y + dy}`);
    cx = x + w;
    cy = y;
    return { x, y, w, h };
  });
}

function merge(full: readonly Widget[], shown: readonly Widget[], hidden: (w: Widget) => boolean): Widget[] {
  let i = 0;
  return full.map((w) => (hidden(w) ? w : (shown[i++] ?? w)));
}

function moved<T>(list: readonly T[], from: number, to: number): T[] {
  const next = [...list];
  const [item] = next.splice(from, 1);
  if (item !== undefined) next.splice(to, 0, item);
  return next;
}

const resized = (list: readonly Widget[], id: string, size: Partial<Pick<Layout, 'w' | 'h'>>) => list.map((w) => (w.id === id ? { ...w, layout: { ...w.layout, ...size } } : w));

function vertical(list: readonly Widget[], index: number, down: boolean): number | null {
  const places = pack(list.map((w) => w.layout));
  const me = places[index];
  if (!me) return null;
  const overlaps = (p: Layout) => p.x < me.x + me.w && me.x < p.x + p.w;
  let best = -1;
  for (const [i, p] of places.entries()) {
    if (i === index || !overlaps(p)) continue;
    if (down ? p.y < me.y + me.h : p.y + p.h > me.y) continue;
    const b = places[best];
    if (!b || (down ? p.y < b.y : p.y > b.y)) best = i;
  }
  if (best < 0) return null;
  return down ? (best > index ? best : best + 1) : best < index ? best : best - 1;
}

type Arrange = { kind: 'move'; to: number } | { kind: 'size'; w?: number; h?: number };

function arrangeFor(event: KeyboardEvent, index: number, widget: Widget, count: number): Arrange | null {
  if (!event.altKey) return null;
  const forward = event.key === 'ArrowRight' || event.key === 'ArrowDown';
  const back = event.key === 'ArrowLeft' || event.key === 'ArrowUp';
  if (!forward && !back) return null;
  const rtl = document.documentElement.dir === 'rtl' && (event.key === 'ArrowRight' || event.key === 'ArrowLeft');
  const later = rtl ? back : forward;
  if (event.shiftKey) return { kind: 'size', w: clamp(widget.layout.w + (later ? 1 : -1), 1, COLUMNS) };
  const to = index + (later ? 1 : -1);
  return to < 0 || to >= count ? null : { kind: 'move', to };
}

function measure(grid: HTMLElement) {
  const style = getComputedStyle(grid);
  const columns = style.gridTemplateColumns.split(' ').filter(Boolean).length;
  const gap = Number.parseFloat(style.columnGap) || 0;
  const rowGap = Number.parseFloat(style.rowGap) || 0;
  const row = Number.parseFloat(style.gridAutoRows) || 0;
  const column = (grid.clientWidth - gap * (columns - 1)) / Math.max(1, columns);
  return { columns, gap, rowGap, row, column };
}

interface Drag {
  id: string;
  kind: 'move' | 'resize';
  pointer: number;
  x: number;
  y: number;
  started: boolean;
  offsetX: number;
  offsetY: number;
  width: number;
  height: number;
  from: Widget[];
}

interface Ghost {
  id: string;
  x: number;
  y: number;
  width: number;
  height: number;
}

export function WidgetGrid({ dashboard, figures, period }: { dashboard: Dashboard; figures: readonly DashboardFigure[]; period: Period }) {
  const { t } = useApp();
  const api = useApi();
  const { undo } = useSettingsChange();
  const toast = useToast();
  const editable = dashboard.access !== 'view';
  const edit = useEdit(dashboard);
  const { allowed, failed } = useAllowed(LIVE_READ_LIST);
  const [said, setSaid] = useState('');
  const refs = useRef(new Map<string, HTMLDivElement>());
  const gridRef = useRef<HTMLDivElement>(null);
  const [focus, setFocus] = useState<string | null>(null);
  const [draft, setDraft] = useState<Widget[] | null>(null);
  const [ghost, setGhost] = useState<Ghost | null>(null);
  const [active, setActive] = useState<string | null>(null);
  const drag = useRef<Drag | null>(null);
  const ghostRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const box = ghostRef.current;
    const card = ghost ? refs.current.get(ghost.id)?.firstElementChild : null;
    if (!box || !card) return;
    const copy = card.cloneNode(true) as HTMLElement;
    for (const el of [copy, ...copy.querySelectorAll('[data-testid], [id]')]) {
      el.removeAttribute('data-testid');
      el.removeAttribute('id');
    }
    box.replaceChildren(copy);
  }, [ghost?.id]);
  const widgets = draft ?? dashboard.widgets;
  const hidden = (w: Widget) => isLive(w.type) && !failed && !allowed?.has(LIVE_READS[w.type]);
  const shown = widgets.filter((w) => !hidden(w));
  const places = pack(shown.map((w) => w.layout));

  const editRef = useRef(edit);
  editRef.current = edit;
  const dashboardRef = useRef(dashboard);
  dashboardRef.current = dashboard;
  const after = useRef<Dashboard | null>(null);
  const created = useRef<Dashboard | null>(null);
  const pending = useRef<{ order: Widget[]; from: Dashboard; said: string } | null>(null);
  const running = useRef(false);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    if (focus) refs.current.get(focus)?.focus();
  }, [focus, dashboard.version]);
  useEffect(() => {
    const newest = after.current;
    if (newest && newest.id === dashboard.id && dashboard.version < newest.version) return;
    if (!running.current && !drag.current) setDraft(null);
  }, [dashboard.id, dashboard.version]);

  const metricTitle = useMetricTitle();
  const titleOf = (w: Widget) => w.title ?? (isLive(w.type) ? t(w.type === 'upcoming-bookings' ? 'home.bookings' : w.type === 'unread-conversations' ? 'home.unreadTitle' : 'home.myTasks') : metricTitle(w));

  const realOf = (order: readonly Widget[], from: Dashboard, saved: Dashboard): Widget[] =>
    isUnsaved(from) ? order.map((w) => ({ ...(saved.widgets[from.widgets.findIndex((x) => x.id === w.id)] ?? w), layout: w.layout })) : [...order];

  const save = async (order: Widget[], from: Dashboard, message: string): Promise<boolean> => {
    const write = async (saved: Dashboard): Promise<boolean> => {
      const real = realOf(order, from, saved);
      const base = after.current && after.current.id === saved.id && after.current.version > saved.version ? after.current : saved;
      const placed = pack(real.map((w) => w.layout));
      setFocus((f) => {
        const i = order.findIndex((w) => w.id === f);
        return i >= 0 ? (real[i]?.id ?? f) : f;
      });
      try {
        const { data, entryId } = await api.change('dashboards.update', { id: base.id, version: base.version, widgets: real.map((w, i) => ({ id: w.id, type: w.type, layout: placed[i] ?? w.layout })) });
        after.current = data;
        api.cache.update<{ dashboard: Dashboard | null; figures: DashboardFigure[] }>('dashboards.get', (current) =>
          current.dashboard !== null && current.dashboard.id === data.id ? { ...current, dashboard: { ...data, access: current.dashboard.access } } : current,
        );
        toast(entryId === null ? { message } : { message, actionLabel: t('records.undo'), onAction: () => void undo([entryId], REPORT_READS) });
        return true;
      } catch (caught) {
        toast({ message: errorOf(caught).message, tone: 'danger' });
        return false;
      }
    };
    if (isUnsaved(from) && created.current) return write(created.current);
    if (!isUnsaved(from)) return write(isUnsaved(dashboardRef.current) || dashboardRef.current.id !== from.id ? from : dashboardRef.current);
    const result = await editRef.current(async (saved) => {
      if (isUnsaved(from)) {
        created.current = saved;
        setDraft((d) => (d ? realOf(d, from, saved) : d));
        const waiting = pending.current;
        if (waiting) pending.current = { ...waiting, order: realOf(waiting.order, waiting.from, saved), from: saved };
      }
      return write(saved);
    });
    return result === true;
  };

  const run = async () => {
    running.current = true;
    setSaving(true);
    let ok = true;
    while (pending.current && ok) {
      const next = pending.current;
      pending.current = null;
      ok = await save(next.order, next.from, next.said);
      if (ok) setSaid(next.said);
    }
    pending.current = null;
    running.current = false;
    setSaving(false);
    if (!ok) {
      setDraft(null);
      api.cache.invalidate('dashboards.get');
    }
  };

  const commit = (order: Widget[], message: string) => {
    setDraft(order);
    pending.current = { order, from: dashboard, said: message };
    if (!running.current) void run();
  };

  const arrange = (widget: Widget, change: Arrange) => {
    const title = titleOf(widget);
    const index = shown.indexOf(widget);
    if (change.kind === 'move') {
      if (change.to === index || change.to < 0 || change.to >= shown.length) return;
      commit(merge(widgets, moved(shown, index, change.to), hidden), t('money.report.arrange.moved', { title, place: change.to + 1, count: shown.length }));
      setFocus(widget.id);
      return;
    }
    const w = change.w ?? widget.layout.w;
    const h = change.h ?? widget.layout.h;
    if (w === widget.layout.w && h === widget.layout.h) return;
    commit(resized(widgets, widget.id, { w, h }), h !== widget.layout.h ? t('money.report.arrange.resizedHeight', { title, height: h }) : t('money.report.arrange.resized', { title, width: w }));
    setFocus(widget.id);
  };

  const menuItems = (widget: Widget, index: number): ArrangeItem[] => {
    const up = vertical(shown, index, false);
    const down = vertical(shown, index, true);
    const { w, h } = widget.layout;
    return [
      { label: t('money.report.arrange.earlier'), testId: 'widget-earlier', disabled: index === 0, onSelect: () => arrange(widget, { kind: 'move', to: index - 1 }) },
      { label: t('money.report.arrange.later'), testId: 'widget-later', disabled: index === shown.length - 1, onSelect: () => arrange(widget, { kind: 'move', to: index + 1 }) },
      { label: t('money.report.arrange.up'), testId: 'widget-up', disabled: up === null, onSelect: () => (up === null ? undefined : arrange(widget, { kind: 'move', to: up })) },
      { label: t('money.report.arrange.down'), testId: 'widget-down', disabled: down === null, onSelect: () => (down === null ? undefined : arrange(widget, { kind: 'move', to: down })) },
      { label: t('money.report.arrange.wider'), testId: 'widget-wider', disabled: w >= COLUMNS, onSelect: () => arrange(widget, { kind: 'size', w: w + 1 }), separated: true },
      { label: t('money.report.arrange.narrower'), testId: 'widget-narrower', disabled: w <= 1, onSelect: () => arrange(widget, { kind: 'size', w: w - 1 }) },
      { label: t('money.report.arrange.taller'), testId: 'widget-taller', disabled: h >= MAX_ROWS, onSelect: () => arrange(widget, { kind: 'size', h: h + 1 }) },
      { label: t('money.report.arrange.shorter'), testId: 'widget-shorter', disabled: h <= 1, onSelect: () => arrange(widget, { kind: 'size', h: h - 1 }) },
    ];
  };

  const ghostAt = (event: ReactPointerEvent, d: Drag): Ghost => {
    const view = document.documentElement;
    const left = clamp(event.clientX - d.offsetX, 0, Math.max(0, view.clientWidth - d.width));
    const top = clamp(event.clientY - d.offsetY, 0, Math.max(0, view.clientHeight - d.height));
    const x = view.dir === 'rtl' ? left - (view.clientWidth - d.width) : left;
    return { id: d.id, x, y: top, width: d.width, height: d.height };
  };

  const press = (event: ReactPointerEvent<HTMLDivElement>, widget: Widget, kind: Drag['kind']) => {
    if (!editable || event.button !== 0 || !gridRef.current) return;
    const grid = measure(gridRef.current);
    if (grid.columns < 2) return;
    const tile = refs.current.get(widget.id);
    if (!tile) return;
    const rect = tile.getBoundingClientRect();
    if (kind === 'move') {
      const target = event.target as HTMLElement;
      if (target.closest('a, button, input, select, textarea, [role="menuitem"], [data-no-drag]')) return;
      const header = tile.querySelector('header')?.getBoundingClientRect().bottom ?? rect.top + 40;
      if (event.clientY > header) return;
    } else {
      if (grid.columns !== COLUMNS) return;
      event.stopPropagation();
    }
    drag.current = { id: widget.id, kind, pointer: event.pointerId, x: event.clientX, y: event.clientY, started: false, offsetX: event.clientX - rect.left, offsetY: event.clientY - rect.top, width: rect.width, height: rect.height, from: widgets };
    event.currentTarget.setPointerCapture(event.pointerId);
  };

  const pointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    if (!d || d.pointer !== event.pointerId || !gridRef.current) return;
    if (!d.started) {
      if (Math.hypot(event.clientX - d.x, event.clientY - d.y) < DRAG_AFTER) return;
      d.started = true;
      setActive(d.id);
      setDraft(widgets);
    }
    event.preventDefault();
    const now = draft ?? widgets;
    const widget = now.find((w) => w.id === d.id);
    if (!widget) return;
    if (d.kind === 'resize') {
      const grid = measure(gridRef.current);
      const dx = (event.clientX - d.x) * (document.documentElement.dir === 'rtl' ? -1 : 1);
      const w = clamp(Math.round((d.width + dx + grid.gap) / (grid.column + grid.gap)), 1, COLUMNS);
      const h = clamp(Math.round((d.height + event.clientY - d.y + grid.rowGap) / (grid.row + grid.rowGap)), 1, MAX_ROWS);
      if (w !== widget.layout.w || h !== widget.layout.h) setDraft(resized(now, d.id, { w, h }));
      return;
    }
    setGhost(ghostAt(event, d));
    const under = document
      .elementsFromPoint(event.clientX, event.clientY)
      .map((el) => (el instanceof HTMLElement ? el.closest<HTMLElement>('[data-widget-id]') : null))
      .find((el) => el && el.dataset['widgetId'] !== d.id && gridRef.current?.contains(el));
    const overId = under?.dataset['widgetId'];
    if (!under || !overId) return;
    const visible = now.filter((w) => !hidden(w));
    const from = visible.findIndex((w) => w.id === d.id);
    const over = visible.findIndex((w) => w.id === overId);
    if (from < 0 || over < 0) return;
    const rect = under.getBoundingClientRect();
    const rtl = document.documentElement.dir === 'rtl';
    const wide = rect.width > gridRef.current.clientWidth * 0.66;
    const firstHalf = wide ? event.clientY < rect.top + rect.height / 2 : rtl ? event.clientX > rect.left + rect.width / 2 : event.clientX < rect.left + rect.width / 2;
    let to = firstHalf ? over : over + 1;
    if (from < to) to--;
    if (to !== from) setDraft(merge(now, moved(visible, from, to), hidden));
  };

  const release = (event: ReactPointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    if (!d || d.pointer !== event.pointerId) return;
    drag.current = null;
    setGhost(null);
    setActive(null);
    if (!d.started) return;
    const now = draft ?? widgets;
    const same = now.length === d.from.length && now.every((w, i) => w.id === d.from[i]?.id && w.layout.w === d.from[i]?.layout.w && w.layout.h === d.from[i]?.layout.h);
    if (same) {
      if (!running.current) setDraft(null);
      return;
    }
    const widget = now.find((w) => w.id === d.id);
    const title = widget ? titleOf(widget) : '';
    commit(now, d.kind === 'resize' ? t('money.report.arrange.resizedTo', { title, width: widget?.layout.w ?? 0, height: widget?.layout.h ?? 0 }) : t('money.report.arrange.dropped', { title }));
  };

  const cancel = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (drag.current?.pointer !== event.pointerId) return;
    drag.current = null;
    setGhost(null);
    setActive(null);
    if (!running.current) setDraft(null);
  };

  return (
    <>
      <div
        ref={gridRef}
        className="grid grid-cols-1 gap-3 md:auto-rows-(--grid-row) md:grid-cols-6 lg:grid-cols-12"
        style={{ '--grid-row': 'calc(var(--spacing) * 16)' } as CSSProperties}
        data-testid="dashboard-grid"
        aria-busy={saving}
      >
        {shown.map((widget, index) => {
          const drawnId = created.current && isUnsaved(dashboard) ? dashboard.widgets[created.current.widgets.findIndex((w) => w.id === widget.id)]?.id : undefined;
          const figure = figures.find((f) => f.widgetId === widget.id) ?? figures.find((f) => f.widgetId === drawnId) ?? null;
          const title = titleOf(widget);
          const place = places[index] ?? widget.layout;
          const col = `${place.x + 1} / span ${place.w}`;
          const row = `${place.y + 1} / span ${place.h}`;
          const colMd = `span ${place.w <= 5 ? 3 : 6}`;
          const rowMd = `span ${place.h}`;
          const placed = 'md:col-(--tile-col-md) md:row-(--tile-row-md) lg:col-(--tile-col) lg:row-(--tile-row)';
          if (!editable)
            return (
              <div key={widget.id} className={cn('group relative flex min-w-0 flex-col', placed)} style={{ '--tile-col': col, '--tile-row': row, '--tile-col-md': colMd, '--tile-row-md': rowMd } as CSSProperties}>
                <WidgetCard widget={widget} figure={figure} fill />
                <div className="absolute end-1.5 top-1.5 pointer-coarse:-top-0.5 opacity-0 transition-opacity group-hover:opacity-100 group-focus-within:opacity-100 max-md:opacity-100">
                  <WidgetMenu dashboard={dashboard} widget={widget} period={period} title={title} />
                </div>
              </div>
            );
          const dragging = active === widget.id;
          return (
            <div
              key={widget.id}
              ref={(el) => {
                if (el) refs.current.set(widget.id, el);
                else refs.current.delete(widget.id);
              }}
              tabIndex={0}
              role="group"
              aria-label={t('money.report.arrange.widget', { title })}
              aria-keyshortcuts="Alt+ArrowLeft Alt+ArrowRight Alt+Shift+ArrowLeft Alt+Shift+ArrowRight"
              aria-describedby="widget-arrange-help"
              className={cn(
                'group relative flex min-w-0 touch-pan-y flex-col rounded-lg outline-offset-2 focus-visible:outline-2 focus-visible:outline-accent md:[&_header]:cursor-grab',
                placed,
                dragging && 'select-none',
                dragging && ghost && 'opacity-40 outline-2 outline-dashed outline-border-strong',
              )}
              style={{ '--tile-col': col, '--tile-row': row, '--tile-col-md': colMd, '--tile-row-md': rowMd } as CSSProperties}
              data-testid="arrangeable-widget"
              data-widget-id={widget.id}
              data-width={widget.layout.w}
              data-height={widget.layout.h}
              onKeyDown={(event) => {
                if (event.target !== event.currentTarget) return;
                const asked = arrangeFor(event, index, widget, shown.length);
                if (!asked) return;
                event.preventDefault();
                arrange(widget, asked);
              }}
              onPointerDown={(event) => press(event, widget, 'move')}
              onPointerMove={pointerMove}
              onPointerUp={release}
              onPointerCancel={cancel}
            >
              <WidgetCard widget={widget} figure={figure} fill />
              <span aria-hidden className="pointer-events-none absolute inset-x-0 top-0.5 flex justify-center text-text-muted opacity-0 transition-opacity group-hover:opacity-100 max-md:hidden">
                <Icon icon={GripHorizontal} size="sm" />
              </span>
              <div className="absolute end-1.5 top-1.5 pointer-coarse:-top-0.5 opacity-0 transition-opacity group-hover:opacity-100 group-focus-within:opacity-100 max-md:opacity-100" data-no-drag>
                <WidgetMenu dashboard={dashboard} widget={widget} period={period} title={title} arrange={menuItems(widget, index)} />
              </div>
              <div
                aria-hidden
                className="absolute end-0 bottom-0 hidden size-4 cursor-nwse-resize items-end justify-end p-0.5 opacity-0 transition-opacity group-hover:opacity-100 lg:flex rtl:cursor-nesw-resize"
                data-testid="widget-resize"
                onPointerDown={(event) => press(event, widget, 'resize')}
              >
                <span className="size-2 rounded-ee-sm border-e-2 border-b-2 border-border-strong" />
              </div>
            </div>
          );
        })}
      </div>
      {ghost
        ? createPortal(
            <div
              ref={ghostRef}
              aria-hidden
              className="pointer-events-none fixed start-0 top-0 z-50 flex h-(--ghost-h) w-(--ghost-w) translate-x-(--ghost-x) translate-y-(--ghost-y) flex-col rounded-lg shadow-menu *:h-full"
              style={{ '--ghost-x': `${ghost.x}px`, '--ghost-y': `${ghost.y}px`, '--ghost-w': `${ghost.width}px`, '--ghost-h': `${ghost.height}px` } as CSSProperties}
            />,
            document.body,
          )
        : null}
      {editable ? (
        <p id="widget-arrange-help" className="sr-only">
          {t('money.report.arrange.help')}
        </p>
      ) : null}
      <p className="sr-only" aria-live="polite" data-testid="widget-arrange-said">
        {said}
      </p>
    </>
  );
}
