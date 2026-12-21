// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Icon, Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger, cn } from '@mados/ui';
import { Code, EllipsisVertical, Pencil, Plus, Send, Star, Trash2, Undo2 } from 'lucide-react';
import type { CSSProperties, ReactNode } from 'react';
import { useApp } from '../../app-context.tsx';
import type { Colors, Layout, ReviewWidget, WidgetTemplate } from './types.ts';

export function Segmented<T extends string>({ value, options, onChange, label, testId }: { value: T; options: readonly { value: T; label: string; icon?: ReactNode }[]; onChange: (next: T) => void; label: string; testId: string }) {
  return (
    <div role="group" aria-label={label} className="flex h-control-lg shrink-0 gap-0.5 rounded-md bg-surface-subtle p-0.5" data-testid={testId}>
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          aria-pressed={o.value === value}
          aria-label={o.icon ? o.label : undefined}
          title={o.icon ? o.label : undefined}
          onClick={() => onChange(o.value)}
          className={cn('inline-flex flex-1 items-center justify-center gap-1.5 rounded-sm text-body-medium transition-colors', o.value === value ? 'bg-surface text-text shadow-selected-tab' : 'text-text-secondary hover:text-text')}
          data-testid={`${testId}-${o.value}`}
        >
          {o.icon ?? o.label}
        </button>
      ))}
    </div>
  );
}

export function LayoutThumb({ layout, colors }: { layout: Layout; colors: Colors }) {
  const card = (key: string | number, tall = 'h-6', ai = false) => (
    <span key={key} className={cn('flex flex-col gap-0.5 rounded-xs border border-(--t-border) bg-(--t-card) p-0.5', tall)}>
      <span className={cn('h-0.5 w-3 rounded-full', ai ? 'bg-(--t-ai)' : 'bg-(--t-star)')} />
      <span className="h-0.5 w-full rounded-full bg-(--t-line) opacity-50" />
      <span className="h-0.5 w-2/3 rounded-full bg-(--t-line) opacity-50" />
    </span>
  );
  const header = (
    <span className="flex items-center justify-between">
      <span className="h-1 w-1/3 rounded-full bg-(--t-text)" />
      <span className="h-2 w-5 rounded-xs bg-(--t-btn)" />
    </span>
  );
  let body: ReactNode;
  if (layout === 'list') body = <span className="flex flex-col gap-1">{[0, 1, 2].map((i) => card(i, 'h-5'))}</span>;
  else if (layout === 'grid') body = <span className="grid grid-cols-4 gap-1">{[0, 1, 2, 3, 4, 5].map((i) => card(i, 'h-6', i === 0))}</span>;
  else if (layout === 'masonry')
    body = (
      <span className="grid grid-cols-4 items-start gap-1">
        {['h-9', 'h-6', 'h-8', 'h-5'].map((h, i) => card(i, h, i === 0))}
      </span>
    );
  else if (layout === 'carousel')
    body = (
      <span className="flex flex-col gap-1.5">
        <span className="grid grid-cols-4 gap-1">{[0, 1, 2, 3].map((i) => card(i, 'h-8', i === 0))}</span>
        <span className="flex justify-center gap-0.5">
          <span className="size-1 rounded-full bg-(--t-btn)" />
          <span className="size-1 rounded-full bg-(--t-line) opacity-50" />
        </span>
      </span>
    );
  else if (layout === 'slider')
    body = (
      <span className="grid grid-cols-4 gap-1">
        {card('ai', 'h-9', true)}
        <span className="col-span-3 flex">{card('big', 'h-9 w-full')}</span>
      </span>
    );
  else if (layout === 'badge')
    body = (
      <span className="flex h-12 items-end">
        <span className="flex w-1/2 items-center gap-1 rounded-sm border border-(--t-border) bg-(--t-card) p-1 shadow-card">
          <span className="size-2 rounded-full bg-(--t-star)" />
          <span className="h-0.5 flex-1 rounded-full bg-(--t-line) opacity-60" />
        </span>
      </span>
    );
  else
    body = (
      <span className="flex flex-col gap-2">
        <span className="h-1 w-2/5 rounded-full bg-(--t-text) opacity-70" />
        <span className="grid grid-cols-2 gap-3">
          {[0, 1].map((i) => (
            <span key={i} className="flex flex-col gap-0.5">
              <span className="h-0.5 w-3 rounded-full bg-(--t-star)" />
              <span className="h-0.5 w-full rounded-full bg-(--t-line) opacity-50" />
              <span className="h-0.5 w-4/5 rounded-full bg-(--t-line) opacity-50" />
            </span>
          ))}
        </span>
      </span>
    );
  return (
    <span style={{
      '--t-bg': colors.widgetBackground,
      '--t-text': colors.widgetPrimary,
      '--t-card': colors.reviewBackground,
      '--t-line': colors.reviewSecondary,
      '--t-border': colors.border,
      '--t-star': colors.star,
      '--t-btn': colors.button,
      '--t-ai': colors.aiSummary,
    } as CSSProperties} className="flex w-full flex-col gap-1.5 rounded-sm bg-(--t-bg) p-2 shadow-card" aria-hidden>
      {layout === 'badge' || layout === 'classic' ? null : header}
      {body}
    </span>
  );
}

function Tile({ selected, onSelect, label, children, chip, menu, testId }: { selected: boolean; onSelect: () => void; label: string; children: ReactNode; chip?: ReactNode; menu?: ReactNode; testId: string }) {
  return (
    <div className="flex min-w-0 flex-col gap-1.5" data-testid={testId}>
      <div className={cn('relative h-40 overflow-hidden rounded-lg border bg-surface transition-colors', selected ? 'border-accent bg-accent-soft ring-1 ring-accent' : 'border-border hover:border-border-strong')}>
        <button type="button" onClick={onSelect} aria-pressed={selected} aria-label={label} className="flex size-full items-center justify-center px-4 pt-6 pb-3">
          {children}
        </button>
        {chip ? <span className="pointer-events-none absolute start-2 top-2">{chip}</span> : null}
        {menu ? <span className="absolute end-1 top-1">{menu}</span> : null}
      </div>
      <span className={cn('truncate text-center text-body', selected ? 'text-text-accent' : 'text-text')}>{label}</span>
    </div>
  );
}

export function SavedTiles({
  widgets,
  selectedId,
  themes,
  onSelect,
  onCreate,
  onEdit,
  onDefault,
  onPublish,
  onEmbed,
  onDelete,
}: {
  widgets: readonly ReviewWidget[];
  selectedId: string | null;
  themes: { light: Colors; dark: Colors } | undefined;
  onSelect: (w: ReviewWidget) => void;
  onCreate: () => void;
  onEdit: (w: ReviewWidget) => void;
  onDefault: (w: ReviewWidget) => void;
  onPublish: (w: ReviewWidget, status: 'draft' | 'published') => void;
  onEmbed: (w: ReviewWidget) => void;
  onDelete: (w: ReviewWidget) => void;
}) {
  const { t } = useApp();
  return (
    <div className="grid grid-cols-2 gap-x-3 gap-y-4" data-testid="widget-saved">
      <div className="flex flex-col gap-1.5">
        <button type="button" onClick={onCreate} className="flex h-40 flex-col items-center justify-center gap-1 rounded-lg border border-border bg-surface text-body-medium text-text hover:border-border-strong hover:bg-hover" data-testid="widget-create">
          <Icon icon={Plus} size="md" />
          {t('reputation.widget.createNew')}
        </button>
      </div>
      {widgets.map((w) => (
        <Tile
          key={w.id}
          selected={w.id === selectedId}
          onSelect={() => onSelect(w)}
          label={w.name}
          testId={`widget-tile-${w.name}`}
          chip={
            <span className="flex flex-col items-start gap-1">
              {w.isDefault ? (
                <Badge tone="accent">
                  <Icon icon={Star} size="xs" />
                  {t('reputation.widget.default')}
                </Badge>
              ) : null}
              {w.status === 'published' ? <Badge tone="success">{t('reputation.widget.status.published')}</Badge> : null}
            </span>
          }
          menu={
            <Menu>
              <MenuTrigger asChild>
                <Button size="icon-sm" variant="ghost" aria-label={t('reputation.widget.actions', { name: w.name })} data-testid={`widget-menu-${w.name}`}>
                  <Icon icon={EllipsisVertical} size="sm" />
                </Button>
              </MenuTrigger>
              <MenuContent>
                <MenuItem onSelect={() => onEdit(w)}>
                  <Icon icon={Pencil} size="sm" />
                  {t('reputation.widget.edit')}
                </MenuItem>
                {w.isDefault ? null : (
                  <MenuItem onSelect={() => onDefault(w)} data-testid="widget-make-default">
                    <Icon icon={Star} size="sm" />
                    {t('reputation.widget.makeDefault')}
                  </MenuItem>
                )}
                {w.status === 'published' ? (
                  <MenuItem onSelect={() => onPublish(w, 'draft')}>
                    <Icon icon={Undo2} size="sm" />
                    {t('reputation.widget.unpublish')}
                  </MenuItem>
                ) : (
                  <MenuItem onSelect={() => onPublish(w, 'published')} data-testid="widget-publish">
                    <Icon icon={Send} size="sm" />
                    {t('reputation.widget.publish')}
                  </MenuItem>
                )}
                <MenuItem onSelect={() => onEmbed(w)}>
                  <Icon icon={Code} size="sm" />
                  {t('reputation.widget.embedCode')}
                </MenuItem>
                <MenuSeparator />
                <MenuItem onSelect={() => onDelete(w)} className="text-danger" data-testid="widget-delete">
                  <Icon icon={Trash2} size="sm" />
                  {t('reputation.widget.delete')}
                </MenuItem>
              </MenuContent>
            </Menu>
          }
        >
          <LayoutThumb layout={w.layout} colors={w.design.theme === 'custom' || themes === undefined ? w.design.colors : themes[w.design.theme]} />
        </Tile>
      ))}
    </div>
  );
}

export function TemplateTiles({ templates, selectedId, themes, onSelect }: { templates: readonly WidgetTemplate[]; selectedId: string | null; themes: { light: Colors; dark: Colors } | undefined; onSelect: (t: WidgetTemplate) => void }) {
  return (
    <div className="grid grid-cols-2 gap-x-3 gap-y-4" data-testid="widget-templates">
      {templates.map((tpl) => (
        <Tile key={tpl.id} selected={tpl.id === selectedId} onSelect={() => onSelect(tpl)} label={tpl.name} testId={`widget-template-${tpl.id}`}>
          <LayoutThumb layout={tpl.layout} colors={tpl.design.theme === 'custom' || themes === undefined ? tpl.design.colors : themes[tpl.design.theme]} />
        </Tile>
      ))}
    </div>
  );
}
