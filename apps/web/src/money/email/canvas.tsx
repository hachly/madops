// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, cn, Icon, Input, Tooltip } from '@mados/ui';
import { AlignCenter, AlignLeft, AlignRight, ArrowDown, ArrowUp, Bold, Check, Copy, GripVertical, ImagePlus, Italic, LayoutTemplate, Link2, List, ListOrdered, Monitor, Plus, ShoppingBag, Smartphone, Trash2, Video } from 'lucide-react';
import { createContext, createElement, Fragment, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type DragEvent, type HTMLAttributes, type KeyboardEvent, type ReactNode, type Ref } from 'react';
import { createPortal } from 'react-dom';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { EMAIL_LOOK, LINK_SCHEMES, markLink, markParts, mergeFieldUses, replaceMergeFields, safeUrl, type MarkRun } from '@mados/shared';
import { MergeFieldPicker, withMergeField } from '../../shared/merge-fields.tsx';
import { canvasCss, ownColour, safeColour, safeFont, type Tokens } from './canvas-look.ts';
import { SnippetPicker, TriggerLinkPicker } from './text-pickers.tsx';
import { CHIP_CLASS, drawWords, placeIn, selectionIn, wordsOf, type ChipWords } from './words-dom.ts';
import {
  blockAt,
  canHold,
  duplicateAt,
  holderAt,
  insertAt,
  LAYOUT_TYPES,
  moveBy,
  moveTo,
  pathKey,
  pathsInOrder,
  removeAt,
  samePath,
  updateBlock,
  within,
  type Block,
  type Holder,
  type Path,
} from './email-document.ts';

export type Dragged = { kind: 'new'; type: string; blocks: Block[] } | { kind: 'move'; type: string; path: Path };

interface Drop {
  parent: Path;
  index: number;
}

const WRITTEN: Readonly<Record<string, 'line' | 'lines'>> = { heading: 'line', button: 'line', text: 'lines', footer: 'lines' };
export const isWritten = (type: string): boolean => WRITTEN[type] !== undefined;

const str = (value: unknown): string => (typeof value === 'string' ? value : '');
const SHOWABLE: ReadonlySet<string> = new Set(['section', 'heading', 'text', 'image', 'button', 'divider', 'spacer', 'social', 'footer', 'html', 'logo', 'video-link', 'products', 'review', 'faq']);
const showOf = (block: Block): 'desktop' | 'phone' | null => {
  const show = block.props?.['show'];
  return show === 'desktop' || show === 'phone' ? show : null;
};
const itemsIn = (value: unknown): Record<string, unknown>[] => (Array.isArray(value) ? value : []).filter((x): x is Record<string, unknown> => x !== null && typeof x === 'object' && !Array.isArray(x));
const num = (value: unknown): number | null => (typeof value === 'number' && Number.isFinite(value) ? value : null);
const ALIGNS = ['left', 'center', 'right'] as const;
const alignOf = (value: unknown): string | null => (typeof value === 'string' && (ALIGNS as readonly string[]).includes(value) ? value : null);

interface Vars {
  colour: string;
  bg: string;
  font: string;
  align: string;
  width: string;
  height: string;
  pady: string;
  runPad?: string;
}

function varsOf(block: Block): Vars {
  const p = block.props ?? {};
  const width = num(p['width']);
  const height = num(p['height']);
  const padding = num(p['padding']);
  return {
    colour: safeColour(p['colour']) ?? 'initial',
    bg: safeColour(p['background']) ?? 'initial',
    font: safeFont(p['font']) ?? 'initial',
    align: alignOf(p['align']) ?? 'initial',
    width: width !== null && block.type === 'image' ? `${Math.min(EMAIL_LOOK.width, Math.max(1, Math.round(width)))}px` : 'initial',
    height: height !== null && block.type === 'spacer' ? `${Math.min(EMAIL_LOOK.spacer.most, Math.max(0, Math.round(height)))}px` : 'initial',
    pady: padding !== null && block.type !== 'section' ? `${Math.min(200, Math.max(0, Math.round(padding)))}px` : 'initial',
    ...(padding !== null && block.type === 'section' ? { runPad: `${Math.min(200, Math.max(0, Math.round(padding)))}px` } : {}),
  };
}

type Tag = 'h1' | 'h2' | 'h3' | 'div' | 'span';

function Styled({ as = 'div', vars, ref, children, ...rest }: { as?: Tag; vars: Vars; ref?: Ref<HTMLElement> } & HTMLAttributes<HTMLElement>) {
  const style = { '--ec-colour': vars.colour, '--ec-bg': vars.bg, '--ec-font': vars.font, '--ec-align': vars.align, '--ec-width': vars.width, '--ec-height': vars.height, '--ec-pady': vars.pady, '--ec-run-pad': vars.runPad } as CSSProperties;
  return createElement(as, { ...rest, ref, style }, children);
}

export interface CanvasProps {
  blocks: Block[];
  tokens: Tokens;
  label: (type: string) => string;
  selected: Path | null;
  onSelect: (path: Path | null) => void;
  editing: Path | null;
  onEdit: (path: Path | null) => void;
  onChange: (blocks: Block[], key?: string) => void;
  dragged: Dragged | null;
  onDrag: (dragged: Dragged | null) => void;
  extraTools?: (path: Path, block: Block) => ReactNode;
  saved?: ReadonlyMap<string, { name: string; blocks: Block[] }> | undefined;
}

const ASIDE_ROOM = 48;

export function Canvas({ blocks, tokens, label, selected, onSelect, editing, onEdit, onChange, dragged, onDrag, extraTools, saved }: CanvasProps) {
  const { t } = useApp();
  const chipWords = useChipWords();
  const [drop, setDrop] = useState<Drop | null>(null);
  const [hovered, setHovered] = useState<Path | null>(null);
  const root = useRef<HTMLDivElement | null>(null);
  const elements = useRef(new Map<string, HTMLElement>());

  const [aside, setAside] = useState<number | null>(null);
  useLayoutEffect(() => {
    const measure = () => {
      const paper = root.current;
      const area = paper?.parentElement;
      const el = selected ? elements.current.get(pathKey(selected)) : undefined;
      if (!paper || !area || !el) return setAside(null);
      const rtl = getComputedStyle(paper).direction === 'rtl';
      const p = paper.getBoundingClientRect();
      const a = area.getBoundingClientRect();
      const b = el.getBoundingClientRect();
      const room = rtl ? p.left - a.left : a.right - p.right;
      setAside(room >= ASIDE_ROOM ? Math.max(0, Math.round(rtl ? b.left - p.left : p.right - b.right)) : null);
    };
    measure();
    window.addEventListener('resize', measure);
    return () => window.removeEventListener('resize', measure);
  }, [selected, editing, blocks]);

  const [dock, setDock] = useState<HTMLDivElement | null>(null);
  useEffect(() => {
    if (editing) elements.current.get(pathKey(editing))?.scrollIntoView({ block: 'nearest' });
  }, [editing]);

  useEffect(() => {
    if (!dragged) setDrop(null);
  }, [dragged]);

  const refocus = useRef(false);
  useEffect(() => {
    if (!refocus.current || editing) return;
    refocus.current = false;
    const el = selected ? elements.current.get(pathKey(selected)) : root.current;
    if (el && document.activeElement !== el) el.focus();
  });

  const select = (path: Path | null) => {
    if (editing && !samePath(editing, path)) onEdit(null);
    onSelect(path);
  };

  const land = () => {
    if (!dragged || !drop) return;
    if (dragged.kind === 'new') {
      onChange(insertAt(blocks, drop.parent, drop.index, dragged.blocks));
      select([...drop.parent, drop.index]);
    } else {
      const moved = moveTo(blocks, dragged.path, drop.parent, drop.index);
      if (moved) {
        onChange(moved.blocks);
        select(moved.path);
      }
    }
    setDrop(null);
    onDrag(null);
  };

  const order = pathsInOrder(blocks);
  const keyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (editing) return;
    const target = e.target as HTMLElement;
    const own = target.dataset['block'];
    if (own === undefined) return;
    if (!selected || own !== pathKey(selected)) {
      if (e.key === 'Enter' || e.key === ' ') {
        e.preventDefault();
        onSelect(own.split('-').map(Number));
      }
      return;
    }
    refocus.current = true;
    const mod = e.metaKey || e.ctrlKey;
    const at = order.findIndex((p) => samePath(p, selected));
    const block = blockAt(blocks, selected);
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      if (e.altKey) {
        const moved = moveBy(blocks, selected, e.key === 'ArrowUp' ? -1 : 1);
        if (moved) {
          onChange(moved.blocks);
          onSelect(moved.path);
        }
        return;
      }
      const next = order[at + (e.key === 'ArrowDown' ? 1 : -1)];
      if (next) onSelect(next);
    } else if (e.key === 'Enter') {
      e.preventDefault();
      if (block && isWritten(block.type)) onEdit(selected);
      else if (block?.children?.length) onSelect([...selected, 0]);
    } else if (e.key === 'Escape') {
      e.preventDefault();
      onSelect(selected.length > 1 ? selected.slice(0, -1) : null);
    } else if (e.key === 'Delete' || e.key === 'Backspace') {
      e.preventDefault();
      remove(selected);
    } else if (mod && e.key.toLowerCase() === 'd') {
      e.preventDefault();
      if (holderAt(blocks, selected.slice(0, -1)) === 'columns') return;
      const copied = duplicateAt(blocks, selected);
      if (copied) {
        onChange(copied.blocks);
        onSelect(copied.path);
      }
    }
  };

  const remove = (path: Path) => {
    const next = removeAt(blocks, path);
    onChange(next);
    const parent = path.slice(0, -1);
    const index = path.at(-1) ?? 0;
    const siblings = parent.length === 0 ? next : (blockAt(next, parent)?.children ?? []);
    if (siblings.length > index) select([...parent, index]);
    else if (index > 0) select([...parent, index - 1]);
    else select(parent.length > 0 ? parent : null);
  };

  const indexAt = (e: DragEvent<HTMLElement>, list: HTMLElement, row: boolean): number => {
    const items = Array.from(list.children).filter((el): el is HTMLElement => el instanceof HTMLElement && el.dataset['item'] !== undefined);
    for (const [i, el] of items.entries()) {
      const r = el.getBoundingClientRect();
      if (row ? e.clientX < r.left + r.width / 2 : e.clientY < r.top + r.height / 2) return i;
    }
    return items.length;
  };

  const list = (items: readonly Block[], parent: Path, holder: Holder, empty?: ReactNode, frozen = false): ReactNode => {
    const row = holder === 'columns';
    const runs = holder === 'body' || holder === 'section';
    if (frozen) {
      return (
        <div className={row ? 'ec-row' : 'flex flex-col'}>
          {items.map((b, i) => {
            const layout = LAYOUT_TYPES.has(b.type);
            const prev = items[i - 1];
            const next = items[i + 1];
            return (
              <div key={i} className={cn(runs && !layout && (!prev || LAYOUT_TYPES.has(prev.type)) && 'ec-run-start', runs && !layout && (!next || LAYOUT_TYPES.has(next.type)) && 'ec-run-end', row && 'ec-column')}>
                {look(b, [...parent, i], false, true)}
              </div>
            );
          })}
        </div>
      );
    }
    const over = (e: DragEvent<HTMLDivElement>) => {
      if (!dragged || !canHold(holder, dragged.type)) return;
      if (dragged.kind === 'move' && within(parent, dragged.path)) return;
      e.preventDefault();
      e.stopPropagation();
      e.dataTransfer.dropEffect = dragged.kind === 'move' ? 'move' : 'copy';
      const index = indexAt(e, e.currentTarget, row);
      setDrop((now) => (now && samePath(now.parent, parent) && now.index === index ? now : { parent, index }));
    };
    const dropped = (e: DragEvent<HTMLDivElement>) => {
      if (!drop || !samePath(drop.parent, parent)) return;
      e.preventDefault();
      e.stopPropagation();
      land();
    };
    const here = drop !== null && samePath(drop.parent, parent);
    const line = (i: number) =>
      here && drop.index === i ? (
        <div className={cn('relative z-20', row ? 'w-0 self-stretch' : 'h-0')} aria-hidden data-testid="drop-line">
          <div className={cn('absolute rounded-full bg-accent', row ? 'inset-y-1 -start-px w-0.5' : 'inset-x-2 -top-px h-0.5')} />
        </div>
      ) : null;
    return (
      <div className={cn(row ? 'ec-row' : 'flex min-h-2 flex-col', items.length === 0 && 'min-h-16')} onDragOver={over} onDrop={dropped} data-list={pathKey(parent) || 'body'}>
        {items.map((b, i) => {
          const path = [...parent, i];
          const layout = LAYOUT_TYPES.has(b.type);
          const prev = items[i - 1];
          const next = items[i + 1];
          const runStart = runs && !layout && (!prev || LAYOUT_TYPES.has(prev.type));
          const runEnd = runs && !layout && (!next || LAYOUT_TYPES.has(next.type));
          return (
            <Fragment key={pathKey(path)}>
              {line(i)}
              {view(b, path, cn(runStart && 'ec-run-start', runEnd && 'ec-run-end', row && 'ec-column'))}
            </Fragment>
          );
        })}
        {line(items.length)}
        {items.length === 0 ? (
          empty ?? (
            <div className={cn('light m-2 flex flex-1 items-center justify-center rounded-md border border-dashed p-4 text-small', here ? 'border-accent bg-accent-soft text-text-accent' : 'border-border-strong text-text-muted')} data-testid={`drop-empty-${pathKey(parent) || 'body'}`}>
              {t('money.email.canvas.dropHere')}
            </div>
          )
        ) : null}
      </div>
    );
  };

  const view = (b: Block, path: Path, extra: string | false | undefined): ReactNode => {
    const key = pathKey(path);
    const on = samePath(selected, path);
    const hover = !on && samePath(hovered, path);
    const writing = samePath(editing, path);
    const placed = b.type === 'block' ? saved?.get(str(b.props?.['blockId'])) : undefined;
    const name = placed ? t('money.email.canvas.placed', { name: placed.name }) : label(b.type);
    const parentHolder = holderAt(blocks, path.slice(0, -1));
    const index = path.at(-1) ?? 0;
    const siblings = path.length === 1 ? blocks.length : (blockAt(blocks, path.slice(0, -1))?.children?.length ?? 0);
    const width = b.type === 'column' ? num(b.props?.['width']) : null;
    const basis = width !== null && width >= 1 && width <= 100 ? `${Math.round(width)}%` : undefined;
    const show = showOf(b);
    const setShow = (next: 'desktop' | 'phone') =>
      onChange(
        updateBlock(blocks, path, (x) => {
          const props = { ...x.props };
          if (props['show'] === next) delete props['show'];
          else props['show'] = next;
          return { ...x, props };
        }),
      );
    return (
      <div
        key={key}
        style={{ '--ec-basis': basis, '--ec-grow': basis ? '0' : undefined } as CSSProperties}
        ref={(el) => {
          if (el) elements.current.set(key, el);
          else elements.current.delete(key);
        }}
        className={cn('relative', extra, on ? 'z-10 outline-2 -outline-offset-2 outline-accent' : hover ? 'outline-1 -outline-offset-1 outline-dashed outline-accent' : 'outline-0', 'focus-visible:outline-2 focus-visible:outline-focus', writing && 'scroll-mt-24')}
        data-item=""
        data-block={key}
        data-testid={`block-${key}`}
        data-type={b.type}
        role="group"
        aria-label={name}
        aria-current={on ? 'true' : undefined}
        tabIndex={on || (selected === null && key === '0') ? 0 : -1}
        onClick={(e) => {
          e.stopPropagation();
          if (on && isWritten(b.type) && !writing) onEdit(path);
          else if (!on) select(path);
        }}
        onMouseOver={(e) => {
          e.stopPropagation();
          if (!samePath(hovered, path)) setHovered(path);
        }}
        onMouseLeave={() => setHovered((now) => (samePath(now, path) ? null : now))}
      >
        {show === 'phone' ? <div className="opacity-50">{look(b, path, writing)}</div> : look(b, path, writing)}
        {show ? (
          <span className="pointer-events-none absolute end-1 top-1 z-10 flex items-center gap-1 rounded-sm border border-border bg-surface px-1 text-caption text-text-secondary" data-testid="block-shows">
            <Icon icon={show === 'desktop' ? Monitor : Smartphone} size="sm" />
            {t(`money.email.show.${show}`)}
          </span>
        ) : null}
        {on ? (
          <span className="pointer-events-none absolute start-0 -top-2.5 z-20 rounded-sm bg-accent px-1.5 py-0.5 text-caption-medium text-accent-text" data-testid="block-label">
            {name}
          </span>
        ) : null}
        {on && !writing ? (
          <div
            className={cn('absolute z-30 flex items-center gap-0.5 rounded-md border border-border bg-surface p-0.5 shadow-md', aside === null ? 'end-0 -top-8' : 'ec-aside top-0 flex-col')}
            style={{ '--ec-aside': aside === null ? undefined : `${aside}px` } as CSSProperties}
            role="toolbar"
            aria-orientation={aside === null ? 'horizontal' : 'vertical'}
            aria-label={t('money.email.canvas.blockTools', { block: name })}
            data-testid="block-tools"
            onClick={(e) => e.stopPropagation()}
          >
            <Tooltip label={t('money.email.canvas.drag')}>
              <span
                draggable
                tabIndex={-1}
                className="flex size-7 cursor-grab items-center justify-center rounded-sm text-text-muted hover:bg-hover active:cursor-grabbing"
                aria-label={t('money.email.canvas.drag')}
                data-testid="block-drag"
                onDragStart={(e) => {
                  e.dataTransfer.setData('text/plain', name);
                  e.dataTransfer.effectAllowed = 'move';
                  const el = elements.current.get(key);
                  if (el) e.dataTransfer.setDragImage(el, 16, 16);
                  onDrag({ kind: 'move', type: b.type, path });
                }}
                onDragEnd={() => onDrag(null)}
              >
                <Icon icon={GripVertical} size="sm" />
              </span>
            </Tooltip>
            <Tool label={t('money.email.moveUp')} icon={ArrowUp} disabled={index === 0} testId="block-up" onClick={() => move(path, -1)} />
            <Tool label={t('money.email.moveDown')} icon={ArrowDown} disabled={index >= siblings - 1} testId="block-down" onClick={() => move(path, 1)} />
            {parentHolder !== 'columns' ? <Tool label={t('money.email.canvas.duplicate')} icon={Copy} testId="block-duplicate" onClick={() => duplicate(path)} /> : null}
            {SHOWABLE.has(b.type) ? (
              <>
                <Tool label={t('money.email.show.desktopOnly')} icon={Monitor} pressed={show === 'desktop'} testId="block-desktop-only" onClick={() => setShow('desktop')} />
                <Tool label={t('money.email.show.phoneOnly')} icon={Smartphone} pressed={show === 'phone'} testId="block-phone-only" onClick={() => setShow('phone')} />
              </>
            ) : null}
            {extraTools?.(path, b)}
            <Tool label={t('money.email.removeBlock')} icon={Trash2} testId="block-remove" onClick={() => remove(path)} />
          </div>
        ) : null}
        {writing && dock ? createPortal(<WritingBar block={b} path={path} blocks={blocks} fallback={ownColour(b.type, 'colour') ?? safeColour(tokens['colour.text']) ?? EMAIL_LOOK.fallback.text} onChange={onChange} onDone={() => onEdit(null)} elementOf={() => elements.current.get(key) ?? null} />, dock) : null}
      </div>
    );
  };

  const move = (path: Path, by: -1 | 1) => {
    const moved = moveBy(blocks, path, by);
    if (moved) {
      onChange(moved.blocks);
      onSelect(moved.path);
    }
  };
  const duplicate = (path: Path) => {
    const copied = duplicateAt(blocks, path);
    if (copied) {
      onChange(copied.blocks);
      onSelect(copied.path);
    }
  };
  const setText = (path: Path, text: string) => onChange(updateBlock(blocks, path, (x) => ({ ...x, props: { ...x.props, text } })), `text:${pathKey(path)}`);

  const look = (b: Block, path: Path, writing: boolean, frozen = false): ReactNode => {
    const p = b.props ?? {};
    const vars = varsOf(b);
    switch (b.type) {
      case 'section':
        return (
          <Styled className="ec-section" vars={vars}>
            {list(b.children ?? [], path, 'section', undefined, frozen)}
          </Styled>
        );
      case 'columns':
        return list(b.children ?? [], path, 'columns', undefined, frozen);
      case 'column':
        return list(b.children ?? [], path, 'column', undefined, frozen);
      case 'block': {
        const placed = saved?.get(str(p['blockId']));
        if (!placed) {
          return (
            <div className="light m-2 flex items-center gap-2 rounded-md border border-dashed border-border-strong p-4 text-small text-text-muted">
              <Icon icon={LayoutTemplate} size="sm" />
              {saved ? t('money.email.canvas.placedMissing') : label(b.type)}
            </div>
          );
        }
        return list(placed.blocks, path, 'body', undefined, true);
      }
      case 'heading': {
        const level = Math.min(3, Math.max(1, Math.round(num(p['level']) ?? 1)));
        return <Words as={`h${level}` as 'h1'} className={`ec-heading ec-heading-${level}`} vars={vars} text={str(p['text'])} writing={writing} lines={false} onText={(v) => setText(path, v)} onDone={() => onEdit(null)} placeholder={t('money.email.canvas.emptyText')} />;
      }
      case 'text':
        return <Words as="div" className="ec-text" vars={vars} text={str(p['text'])} marks={p['marks'] === true} writing={writing} lines onText={(v) => setText(path, v)} onDone={() => onEdit(null)} placeholder={t('money.email.canvas.emptyText')} />;
      case 'footer':
        return <Words as="div" className="ec-footer" vars={vars} text={str(p['text'])} marks={p['marks'] === true} writing={writing} lines onText={(v) => setText(path, v)} onDone={() => onEdit(null)} placeholder={t('money.email.canvas.emptyText')} />;
      case 'button':
        return (
          <Styled className="ec-button-cell" vars={vars}>
            <Words as="span" className="ec-button" vars={vars} text={str(p['text'])} writing={writing} lines={false} onText={(v) => setText(path, v)} onDone={() => onEdit(null)} placeholder={t('money.email.canvas.emptyText')} />
          </Styled>
        );
      case 'image': {
        const src = str(p['src']);
        const shows = /^https?:\/\//i.test(src.trim()) && !src.includes('{{');
        return (
          <Styled className="ec-image-cell" vars={vars}>
            {shows ? (
              <img className="ec-image" src={src} alt={str(p['alt'])} draggable={false} />
            ) : (
              <span className="light flex h-40 w-full flex-col items-center justify-center gap-2 rounded-md border border-dashed border-border-strong bg-surface-subtle text-small text-text-muted">
                <Icon icon={ImagePlus} size="md" />
                {t('money.email.canvas.chooseImage')}
              </span>
            )}
          </Styled>
        );
      }
      case 'divider':
        return (
          <Styled className="ec-divider-cell" vars={vars}>
            <hr className="ec-divider" />
          </Styled>
        );
      case 'spacer':
        return <Styled className="ec-spacer" vars={vars} />;
      case 'social': {
        const items = (Array.isArray(p['links']) ? p['links'] : []).flatMap((item: unknown) => {
          if (item === null || typeof item !== 'object') return [];
          const entry = item as Record<string, unknown>;
          const network = str(entry['network']).trim();
          return str(entry['url'] ?? entry['href']).trim() ? [network || 'web'] : [];
        });
        return (
          <Styled className="ec-social" vars={vars}>
            {items.length === 0 ? (
              <span className="text-small text-text-muted">{t('money.email.canvas.noLinks')}</span>
            ) : (
              items.map((network, i) => (
                <span key={i} className="ec-social-item">
                  <span className="ec-social-icon" aria-hidden>
                    {network.slice(0, 1)}
                  </span>
                  {network}
                </span>
              ))
            )}
          </Styled>
        );
      }
      case 'logo': {
        const src = str(p['src']).trim() || str(tokens['logo']).trim();
        const shows = /^https?:\/\//i.test(src) && !src.includes('{{');
        const width = Math.min(EMAIL_LOOK.width, Math.max(1, Math.round(num(p['width']) ?? EMAIL_LOOK.logo.width)));
        return (
          <Styled className="ec-image-cell ec-logo" vars={{ ...vars, width: `${width}px` }}>
            {shows ? (
              <img className="ec-image" src={src} alt={str(p['alt']) || t('money.email.block.logo')} draggable={false} />
            ) : (
              <span className="light inline-flex h-16 w-40 flex-col items-center justify-center gap-1 rounded-md border border-dashed border-border-strong bg-surface-subtle text-caption text-text-muted">
                <Icon icon={ImagePlus} size="sm" />
                {t('money.email.canvas.noLogo')}
              </span>
            )}
          </Styled>
        );
      }
      case 'video-link': {
        const src = str(p['src']);
        const shows = /^https?:\/\//i.test(src.trim()) && !src.includes('{{');
        return (
          <Styled className="ec-image-cell" vars={vars}>
            {shows ? (
              <img className="ec-image" src={src} alt={str(p['alt'])} draggable={false} />
            ) : (
              <span className="light flex h-40 w-full flex-col items-center justify-center gap-2 rounded-md border border-dashed border-border-strong bg-surface-subtle text-small text-text-muted">
                <Icon icon={Video} size="md" />
                {t('money.email.canvas.chooseThumbnail')}
              </span>
            )}
            <span className="ec-button ec-video-button">
              {t('money.email.canvas.play', { label: str(p['label']) || t('money.email.canvas.playVideo') })}
            </span>
          </Styled>
        );
      }
      case 'products': {
        const items = itemsIn(p['items']);
        const per = Math.min(3, Math.max(1, Number(str(p['columns']) || '2') || 2));
        if (items.length === 0) {
          return (
            <div className="light m-2 flex items-center justify-center gap-2 rounded-md border border-dashed border-border-strong p-6 text-small text-text-muted">
              <Icon icon={ShoppingBag} size="sm" />
              {t('money.email.canvas.noProducts')}
            </div>
          );
        }
        return (
          <Styled className="ec-products" vars={vars}>
            {items.map((item, i) => (
              <div key={i} className="ec-product" style={{ '--ec-per': String(per) } as CSSProperties}>
                {/^https?:\/\//i.test(str(item['src'])) ? <img className="ec-image" src={str(item['src'])} alt={str(item['name'])} draggable={false} /> : null}
                {str(item['name']) ? <strong className="ec-product-name">{str(item['name'])}</strong> : null}
                {str(item['description']) ? <span>{str(item['description'])}</span> : null}
                {str(item['price']) ? <strong>{str(item['price'])}</strong> : null}
                {str(item['href']) ? <span className="ec-button">{str(p['button']) || t('money.email.canvas.buyNow')}</span> : null}
              </div>
            ))}
          </Styled>
        );
      }
      case 'review':
        return (
          <Styled className="ec-review" vars={vars}>
            {p['stars'] !== false ? <span className="ec-stars" aria-hidden>{t('money.email.canvas.stars')}</span> : null}
            <span className="ec-review-words">{str(p['text']) || t('money.email.canvas.reviewWords')}</span>
            <span className="ec-button">{str(p['button']) || t('money.email.canvas.reviewButton')}</span>
          </Styled>
        );
      case 'faq': {
        const items = itemsIn(p['items']);
        return (
          <Styled className="ec-text" vars={vars}>
            {items.length === 0 ? (
              <span className="text-small text-text-muted">{t('money.email.canvas.noQuestions')}</span>
            ) : (
              items.map((item, i) => (
                <p key={i} className="ec-faq">
                  <strong>{str(item['question'])}</strong>
                  <br />
                  {str(item['answer'])}
                </p>
              ))
            )}
          </Styled>
        );
      }
      case 'html':
        return (
          <Styled className="ec-html" vars={vars}>
            <iframe title={t('money.email.block.html')} sandbox="" srcDoc={str(p['html'])} tabIndex={-1} />
          </Styled>
        );
      default:
        return (
          <div className="light m-2 flex items-center gap-2 rounded-md border border-dashed border-border-strong p-4 text-small text-text-muted">
            <Icon icon={LayoutTemplate} size="sm" />
            {label(b.type)}
          </div>
        );
    }
  };

  return (
    <ChipWordsContext.Provider value={chipWords}>
      <style>{canvasCss(tokens)}</style>
      <div
        ref={root}
        className="ec relative mx-auto"
        tabIndex={-1}
        onKeyDown={keyDown}
        onClick={() => select(null)}
        onDragLeave={(e) => {
          if (!root.current?.contains(e.relatedTarget as Node | null)) setDrop(null);
        }}
        data-testid="email-canvas"
      >
        <div ref={setDock} className="sticky top-12 z-30 h-0" />
        {list(
          blocks,
          [],
          'body',
          <div className={cn('light flex min-h-64 flex-col items-center justify-center gap-2 border-2 border-dashed p-8 text-center', drop ? 'border-accent bg-accent-soft' : 'border-border-strong')} data-testid="canvas-empty">
            <Icon icon={Plus} size="md" className="text-text-muted" />
            <p className="text-body-medium text-text">{t('money.email.canvas.dropHere')}</p>
          </div>,
        )}
      </div>
    </ChipWordsContext.Provider>
  );
}

export function Tool({ label, icon, onClick, disabled = false, pressed, testId }: { label: string; icon: typeof Plus; onClick: () => void; disabled?: boolean; pressed?: boolean; testId: string }) {
  return (
    <Tooltip label={label}>
      <Button size="icon-sm" variant="ghost" aria-label={label} aria-pressed={pressed} disabled={disabled} onClick={onClick} data-testid={testId}>
        <Icon icon={icon} size="sm" />
      </Button>
    </Tooltip>
  );
}

const ChipWordsContext = createContext<ChipWords>({ label: (field) => field, title: (field) => field });

const fieldWords = (field: string): string => {
  const last = field.split('.').at(-1) ?? field;
  const spaced = last.replace(/_/g, ' ').replace(/([a-z])([A-Z])/g, '$1 $2').trim().toLowerCase();
  return spaced.charAt(0).toUpperCase() + spaced.slice(1);
};

function useChipWords(): ChipWords {
  const { t } = useApp();
  const fields = useToolQuery('merge-fields.list', { for: 'email' });
  return useMemo(() => {
    const labels = new Map((fields.data?.fields ?? []).flatMap((f) => [[f.name, f.label] as const, ...f.aliases.map((a) => [a, f.label] as const)]));
    const label = (field: string) => labels.get(field) ?? fieldWords(field);
    return {
      label,
      title: (field: string, fallback: string | null) =>
        fallback ? t('money.email.canvas.chipFallback', { field: `{{${field}}}`, fallback }) : t('money.email.canvas.chipNoFallback', { field: `{{${field}}}` }),
    };
  }, [fields.data, t]);
}

function Chip({ raw }: { raw: string }) {
  const words = useContext(ChipWordsContext);
  const use = mergeFieldUses(raw)[0];
  const field = use?.field ?? raw.trim();
  const fallback = use?.fallback === undefined ? null : use.fallback.trim();
  return (
    <span className={CHIP_CLASS} title={words.title(field, fallback)} data-testid="canvas-chip" data-raw={raw}>
      {words.label(field)}
    </span>
  );
}

function WithChips({ text }: { text: string }) {
  const parts: ReactNode[] = [];
  let at = 0;
  for (const use of mergeFieldUses(text)) {
    if (use.index > at) parts.push(text.slice(at, use.index));
    parts.push(<Chip key={use.index} raw={use.whole} />);
    at = use.index + use.whole.length;
  }
  if (at < text.length) parts.push(text.slice(at));
  return parts;
}

function Words({ as, className, vars, text, marks = false, writing, lines, onText, onDone, placeholder }: { as: Tag; className: string; vars: Vars; text: string; marks?: boolean; writing: boolean; lines: boolean; onText: (text: string) => void; onDone: () => void; placeholder: string }) {
  const chips = useContext(ChipWordsContext);
  const ref = useRef<HTMLElement | null>(null);
  const read = useRef(text);
  const composing = useRef(false);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!writing || !el) return;
    drawWords(el, text, marks, chips);
    read.current = text;
    el.focus();
    placeIn(el, text.length);
  }, [writing]);
  useEffect(() => {
    const el = ref.current;
    if (!writing || !el || text === read.current) return;
    const selection = window.getSelection();
    const at = selectionIn(el, selection && selection.rangeCount > 0 ? selection.getRangeAt(0) : null);
    drawWords(el, text, marks, chips);
    read.current = text;
    if (at && document.activeElement === el) placeIn(el, Math.min(at[0], text.length), Math.min(at[1], text.length));
  }, [text, writing, marks, chips]);
  const take = (el: HTMLElement) => {
    const selection = window.getSelection();
    const at = selectionIn(el, selection && selection.rangeCount > 0 ? selection.getRangeAt(0) : null);
    const value = wordsOf(el);
    const next = lines ? value : value.replace(/\n+/g, ' ');
    read.current = next;
    drawWords(el, next, marks, chips);
    if (at) placeIn(el, Math.min(at[0], next.length), Math.min(at[1], next.length));
    onText(next);
  };
  if (!writing) {
    return (
      <Styled key="shown" as={as} className={cn(className, text === '' && 'opacity-60', marks && 'ec-marked')} vars={vars}>
        {text === '' ? placeholder : marks ? <Marked text={text} /> : <WithChips text={text} />}
      </Styled>
    );
  }
  return (
    <Styled
      key="writing"
      as={as}
      vars={vars}
      ref={ref}
      className={className}
      contentEditable="plaintext-only"
      suppressContentEditableWarning
      role="textbox"
      aria-multiline={lines}
      aria-label={placeholder}
      data-testid="canvas-writing"
      data-writing=""
      onCompositionStart={() => {
        composing.current = true;
      }}
      onCompositionEnd={(e) => {
        composing.current = false;
        take(e.currentTarget);
      }}
      onInput={(e) => {
        if (!composing.current) take(e.currentTarget);
      }}
      onDrop={(e) => e.preventDefault()}
      onKeyDown={(e) => {
        const mod = e.metaKey || e.ctrlKey;
        const key = e.key.toLowerCase();
        if (!(mod && (key === 's' || key === 'z' || key === 'y'))) e.stopPropagation();
        if ((e.key === 'Backspace' || e.key === 'Delete') && !mod) {
          const el = e.currentTarget;
          const selection = window.getSelection();
          const at = selectionIn(el, selection && selection.rangeCount > 0 ? selection.getRangeAt(0) : null);
          if (!at || at[0] !== at[1]) return;
          const value = wordsOf(el);
          const field = mergeFieldUses(value).find((use) => (e.key === 'Backspace' ? use.index + use.whole.length === at[0] : use.index === at[0]));
          if (!field) return;
          e.preventDefault();
          const next = `${value.slice(0, field.index)}${value.slice(field.index + field.whole.length)}`;
          read.current = next;
          drawWords(el, next, marks, chips);
          placeIn(el, field.index);
          onText(next);
          return;
        }
        if (e.key === 'Escape' || (!lines && e.key === 'Enter')) {
          e.preventDefault();
          onDone();
        } else if (e.key === 'Enter') {
          e.preventDefault();
          const el = e.currentTarget;
          const selection = window.getSelection();
          const at = selectionIn(el, selection && selection.rangeCount > 0 ? selection.getRangeAt(0) : null);
          if (!at) return;
          const value = wordsOf(el);
          const next = `${value.slice(0, at[0])}\n${value.slice(at[1])}`;
          read.current = next;
          drawWords(el, next, marks, chips);
          placeIn(el, at[0] + 1);
          onText(next);
        }
      }}
      onClick={(e) => e.stopPropagation()}
    />
  );
}

export const linkGoes = (href: string): boolean => href.includes('{{') || safeUrl(markLink(href), LINK_SCHEMES) !== null;

interface Kept {
  text: string;
  fields: string[];
}
const keepFields = (text: string): Kept => {
  const fields: string[] = [];
  const kept = replaceMergeFields(text.replace(/[\uE000\uE001]/g, ''), ({ whole }) => {
    fields.push(whole);
    return `\uE000${fields.length - 1}\uE001`;
  });
  return { text: kept, fields };
};
const putBack = (text: string, kept: Kept) => text.replace(/\uE000(\d+)\uE001/g, (_whole, i: string) => kept.fields[Number(i)] ?? '');

function Run({ run, kept }: { run: MarkRun; kept: Kept }) {
  const { t } = useApp();
  let out: ReactNode = <WithChips text={putBack(run.text, kept)} />;
  if (run.bold) out = <strong>{out}</strong>;
  if (run.italic) out = <em>{out}</em>;
  if (run.href !== undefined) {
    const href = putBack(run.href, kept);
    out = linkGoes(href) ? (
      <span className="underline">{out}</span>
    ) : (
      <span className="text-danger underline decoration-wavy" title={t('money.email.canvas.linkBroken', { link: href })} data-testid="canvas-broken-link">
        {out}
      </span>
    );
  }
  return out;
}

function Marked({ text }: { text: string }) {
  const kept = keepFields(text);
  return markParts(kept.text).map((part, i) => {
    if (part.kind === 'lines') {
      return (
        <Fragment key={i}>
          {part.lines.map((line, j) => (
            <Fragment key={j}>
              {j > 0 ? <br /> : null}
              {line.map((run, k) => (
                <Run key={k} run={run} kept={kept} />
              ))}
            </Fragment>
          ))}
        </Fragment>
      );
    }
    const items = part.items.map((item, j) => (
      <li key={j}>
        {item.map((run, k) => (
          <Run key={k} run={run} kept={kept} />
        ))}
      </li>
    ));
    return part.kind === 'bullets' ? <ul key={i}>{items}</ul> : <ol key={i}>{items}</ol>;
  });
}

function WritingBar({ block, path, blocks, fallback, onChange, onDone, elementOf }: { block: Block; path: Path; blocks: Block[]; fallback: string; onChange: (blocks: Block[], key?: string) => void; onDone: () => void; elementOf: () => HTMLElement | null }) {
  const { t } = useApp();
  const p = block.props ?? {};
  const set = (name: string, value: unknown, key?: string) =>
    onChange(
      updateBlock(blocks, path, (x) => {
        const props = { ...x.props };
        if (value === undefined || value === '') delete props[name];
        else props[name] = value;
        return { ...x, props };
      }),
      key,
    );
  const range = useRef<Range | null>(null);
  useEffect(() => {
    const keepRange = () => {
      const selection = window.getSelection();
      const writing = elementOf()?.querySelector('[data-writing]');
      if (selection && selection.rangeCount > 0 && writing?.contains(selection.anchorNode)) range.current = selection.getRangeAt(0).cloneRange();
    };
    document.addEventListener('selectionchange', keepRange);
    return () => document.removeEventListener('selectionchange', keepRange);
  }, [elementOf]);
  const insert = (field: string) => {
    const writing = elementOf()?.querySelector<HTMLElement>('[data-writing]');
    if (writing && range.current) {
      const at = selectionIn(writing, range.current);
      const words = at && /\S$/.test(wordsOf(writing).slice(0, at[0])) ? ` ${field}` : field;
      writing.focus();
      const selection = window.getSelection();
      selection?.removeAllRanges();
      selection?.addRange(range.current);
      if (document.execCommand('insertText', false, words)) {
        window.setTimeout(() => {
          writing.focus();
          if (at) placeIn(writing, at[0] + words.length);
        }, 30);
        return;
      }
    }
    set('text', withMergeField(str(p['text']), field));
  };
  const editable = () => elementOf()?.querySelector<HTMLElement>('[data-writing]') ?? null;
  const offsets = (): [number, number] | null => {
    const el = editable();
    return el ? selectionIn(el, range.current) : null;
  };
  const write = (next: string, caret: number) => {
    onChange(updateBlock(blocks, path, (x) => ({ ...x, props: { ...x.props, text: next, marks: true } })), `text:${pathKey(path)}`);
    window.setTimeout(() => {
      const el = editable();
      if (!el || wordsOf(el) !== next) return;
      el.focus();
      placeIn(el, Math.min(caret, next.length));
    }, 30);
  };
  const words = (): { text: string; start: number; end: number } | null => {
    const at = offsets();
    const el = editable();
    return at && el ? { text: wordsOf(el), start: at[0], end: at[1] } : null;
  };
  const wrap = (open: string, close = open) => {
    const w = words();
    if (!w) return;
    const chosen = w.text.slice(w.start, w.end);
    write(`${w.text.slice(0, w.start)}${open}${chosen}${close}${w.text.slice(w.end)}`, chosen ? w.end + open.length + close.length : w.start + open.length);
  };
  const listOf = (numbered: boolean) => {
    const w = words();
    if (!w) return;
    const from = w.text.lastIndexOf('\n', w.start - 1) + 1;
    const found = w.text.indexOf('\n', w.end);
    const to = found < 0 ? w.text.length : found;
    const own = numbered ? /^\s*\d{1,3}[.)]\s+/ : /^\s*[-*]\s+/;
    const lines = w.text.slice(from, to).split('\n');
    const all = lines.every((l) => own.test(l));
    const out = lines.map((l, i) => (all ? l.replace(own, '') : `${numbered ? `${i + 1}.` : '-'} ${l.replace(/^\s*(?:[-*]|\d{1,3}[.)])\s+/, '')}`)).join('\n');
    write(`${w.text.slice(0, from)}${out}${w.text.slice(to)}`, from + out.length);
  };
  const [linking, setLinking] = useState<string | null>(null);
  const addLink = () => {
    const href = (linking ?? '').trim();
    setLinking(null);
    if (!href) return;
    const w = words();
    if (!w) return;
    const chosen = w.text.slice(w.start, w.end) || href;
    const made = `[${chosen}](${href})`;
    write(`${w.text.slice(0, w.start)}${made}${w.text.slice(w.end)}`, w.start + made.length);
  };
  const addTrigger = (name: string, url: string) => {
    const w = words();
    const text = w?.text ?? str(p['text']);
    const start = w?.start ?? text.length;
    const end = w?.end ?? text.length;
    const chosen = text.slice(start, end) || name;
    const made = `${start === end && /\S$/.test(text.slice(0, start)) ? ' ' : ''}[${chosen}](${url})`;
    write(`${text.slice(0, start)}${made}${text.slice(end)}`, start + made.length);
  };
  const marked = block.type === 'text' || block.type === 'footer';
  const hasColour = block.type !== 'footer';
  const own = safeColour(p['colour']);
  const align = alignOf(p['align']);
  const keepFocus = (e: { preventDefault: () => void }) => e.preventDefault();
  const all = linking === null;
  return (
    <div className="absolute end-0 -top-10 z-30 flex max-w-full flex-wrap items-center gap-0.5 rounded-md border border-border bg-surface p-0.5 shadow-md" role="toolbar" aria-label={t('money.email.canvas.textTools')} data-testid="text-tools" onClick={(e) => e.stopPropagation()} onMouseDown={(e) => (e.target instanceof HTMLInputElement ? undefined : keepFocus(e))}>
      {marked ? (
        <>
          {all ? (
            <>
              <Tool label={t('money.email.canvas.bold')} icon={Bold} testId="text-bold" onClick={() => wrap('**')} />
              <Tool label={t('money.email.canvas.italic')} icon={Italic} testId="text-italic" onClick={() => wrap('*')} />
            </>
          ) : null}
          <Tool label={t('money.email.canvas.link')} icon={Link2} pressed={linking !== null} testId="text-link" onClick={() => setLinking((now) => (now === null ? 'https://' : null))} />
          {linking !== null ? (
            <form
              className="flex items-center gap-0.5"
              onSubmit={(e) => {
                e.preventDefault();
                addLink();
              }}
            >
              <Input type="url" autoFocus className="h-7 w-52" aria-label={t('money.email.canvas.linkAddress')} value={linking} onChange={(e) => setLinking(e.target.value)} onKeyDown={(e) => e.stopPropagation()} data-testid="text-link-address" />
              <Tool label={t('money.email.canvas.linkAdd')} icon={Check} testId="text-link-add" onClick={addLink} />
            </form>
          ) : null}
          {all ? (
            <>
              <Tool label={t('money.email.canvas.bullets')} icon={List} testId="text-bullets" onClick={() => listOf(false)} />
              <Tool label={t('money.email.canvas.numbers')} icon={ListOrdered} testId="text-numbers" onClick={() => listOf(true)} />
              <span className="mx-0.5 h-5 w-px bg-border" aria-hidden />
            </>
          ) : null}
        </>
      ) : null}
      {all ? (
        <>
          {([['left', AlignLeft], ['center', AlignCenter], ['right', AlignRight]] as const).map(([value, icon]) => (
            <Tool key={value} label={t(`money.email.choice.${value}`)} icon={icon} pressed={align === value} testId={`text-align-${value}`} onClick={() => set('align', align === value ? undefined : value)} />
          ))}
          {hasColour ? (
            <Tooltip label={t('money.email.prop.colour')}>
              <label className="flex size-7 cursor-pointer items-center justify-center rounded-sm hover:bg-hover">
                <span className="sr-only">{t('money.email.prop.colour')}</span>
                <input type="color" className="size-5 cursor-pointer rounded-sm border border-border-strong bg-surface" value={own ?? fallback} onChange={(e) => set('colour', e.target.value, `colour:${pathKey(path)}`)} data-testid="text-colour" />
              </label>
            </Tooltip>
          ) : null}
          <MergeFieldPicker for="email" onPick={insert} />
          <SnippetPicker onPick={insert} />
          {marked ? <TriggerLinkPicker onPick={addTrigger} /> : null}
        </>
      ) : null}
      {all ? <Tool label={t('money.email.canvas.done')} icon={Check} testId="text-done" onClick={onDone} /> : null}
    </div>
  );
}
