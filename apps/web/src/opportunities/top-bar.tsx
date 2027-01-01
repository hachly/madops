// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, cn, Icon, Menu, MenuContent, MenuItem, MenuLabel, MenuSeparator, MenuTrigger, Tooltip } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { ArrowDownUp, Check, Import, Kanban, List, Plus, Settings, TrendingUp, type LucideIcon } from 'lucide-react';
import type { ReactNode } from 'react';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import type { Sort } from '../records/types.ts';
import { PipelinePicker } from '../shared/pipeline-picker.tsx';
import { IfMay } from '../shared/may.tsx';
import type { Pipeline } from './shared.tsx';

export type OpportunitiesView = 'board' | 'list' | 'forecast';

const VIEW_ICONS: Record<OpportunitiesView, LucideIcon> = { board: Kanban, list: List, forecast: TrendingUp };

export interface TopBarProps {
  subAccountId: string;
  pipeline: Pipeline;
  onPipeline: (id: string) => void;
  count?: ReactNode;
  view: OpportunitiesView;
  views: readonly OpportunitiesView[];
  onView: (view: OpportunitiesView) => void;
  onImport: () => void;
  onAdd: () => void;
  all?: { offered: boolean; chosen: boolean };
}

export const ALL_PIPELINES = 'all';

export function TopBar({ subAccountId, pipeline, onPipeline, count, view, views, onView, onImport, onAdd, all }: TopBarProps) {
  const { t } = useApp();
  return (
    <div className="flex flex-wrap items-center gap-x-3 gap-y-2 px-4 pt-4 pb-3 max-sm:pointer-coarse:gap-1 max-sm:pointer-coarse:py-1 md:px-6">
      <div className="flex min-w-0 flex-1 basis-80 flex-wrap items-center gap-2 max-sm:pointer-coarse:contents">
        <div className="w-full max-w-full max-sm:pointer-coarse:w-auto max-sm:pointer-coarse:min-w-0 max-sm:pointer-coarse:flex-1 max-sm:pointer-coarse:basis-24 sm:w-64" data-testid="pipeline-select">
          <PipelinePicker
            value={all?.offered && all.chosen ? null : pipeline.id}
            onChange={(id) => onPipeline(id ?? ALL_PIPELINES)}
            clearable={all?.offered === true}
            label={t('records.opportunity.field.pipeline')}
            {...(all?.offered ? { placeholder: t('opportunities.allPipelines') } : {})}
          />
        </div>
        <Tooltip label={t('opportunities.pipelinesLink')}>
          <Button asChild variant="ghost" size="icon" aria-label={t('opportunities.pipelinesLink')}>
            <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: 'pipelines' }} data-testid="pipelines-settings">
              <Icon icon={Settings} />
            </Link>
          </Button>
        </Tooltip>
        {count ? (
          <span className={cn('inline-flex h-7 items-center rounded-full border border-accent-border bg-accent-soft px-3 text-small-medium whitespace-nowrap text-text-accent tabular-nums', view === 'board' && 'max-sm:pointer-coarse:hidden')} data-testid="opportunities-count">
            {count}
          </span>
        ) : null}
      </div>
      <div className="flex flex-wrap items-center gap-2 max-sm:pointer-coarse:ms-auto max-sm:pointer-coarse:gap-1">
        {views.length > 1 ? (
          <div className="flex h-control items-center overflow-hidden rounded-md border border-border-strong shadow-xs max-sm:pointer-coarse:h-auto" role="group" aria-label={t('opportunities.views')}>
            {views.map((id, index) => (
              <Tooltip key={id} label={t(`opportunities.view.${id}`)}>
                <button
                  type="button"
                  className={cn(
                    'inline-flex h-full w-9 items-center justify-center transition-colors max-sm:pointer-coarse:size-control',
                    index > 0 && 'border-s border-border-strong',
                    id === view ? 'bg-accent-soft text-text-accent' : 'bg-surface text-text-secondary hover:bg-hover hover:text-text',
                  )}
                  aria-label={t(`opportunities.view.${id}`)}
                  aria-pressed={id === view}
                  onClick={() => onView(id)}
                  data-testid={`view-${id}`}
                >
                  <Icon icon={VIEW_ICONS[id]} />
                </button>
              </Tooltip>
            ))}
          </div>
        ) : null}
        <IfMay tool="opportunities.import.start">
          <Button variant="secondary" className="max-sm:pointer-coarse:size-control" onClick={onImport} data-testid="import-button">
            <Icon icon={Import} size="sm" />
            <span className="max-sm:pointer-coarse:sr-only">{t('crm.import.button')}</span>
          </Button>
        </IfMay>
        <IfMay tool="opportunities.create">
          <Button variant="primary" className="max-sm:pointer-coarse:size-control" onClick={onAdd} data-testid="add-opportunity-button">
            <Icon icon={Plus} size="sm" />
            <span className="max-sm:pointer-coarse:sr-only">{t('opportunities.add.button')}</span>
          </Button>
        </IfMay>
      </div>
    </div>
  );
}

export interface StatusView {
  id: string;
  label: string;
}

export function StatusViews({ views, value, onChange }: { views: readonly StatusView[]; value: string | null; onChange: (id: string | null) => void }) {
  const { t } = useApp();
  const all: StatusView = { id: 'all', label: t('opportunities.view.all') };
  return (
    <div className="flex min-h-10 min-w-0 flex-1 items-end gap-4 max-sm:gap-0 max-sm:overflow-x-auto" role="group" aria-label={t('records.list.quickFilters')}>
      {[...views, all].map((view) => {
        const current = view.id === 'all' ? value === null : value === view.id;
        return (
          <button
            key={view.id}
            type="button"
            className={cn(
              '-mb-px inline-flex h-control shrink-0 items-center justify-center border-b-2 px-1 text-body-medium transition-colors max-sm:min-w-control max-sm:text-control-sm',
              current ? 'border-accent text-text-accent' : 'border-transparent text-text-secondary hover:text-text',
            )}
            aria-pressed={current}
            onClick={() => onChange(view.id === 'all' ? null : view.id)}
            data-testid={`quick-${view.id}`}
          >
            {view.label}
          </button>
        );
      })}
    </div>
  );
}

export const SORTS = {
  recent: { field: 'createdAt', direction: 'desc' },
  value: { field: 'value', direction: 'desc' },
  close: { field: 'expectedCloseDate', direction: 'asc' },
  name: { field: 'name', direction: 'asc' },
} as const satisfies Record<string, Sort>;
export type SortId = keyof typeof SORTS;
const SORT_IDS = Object.keys(SORTS) as SortId[];

export function SortMenu({ value, onChange }: { value: SortId | null; onChange: (id: SortId | null) => void }) {
  const { t } = useApp();
  const word = (id: SortId) => t(`opportunities.sort.${id}` as MessageKey);
  return (
    <Menu>
      <MenuTrigger asChild>
        <Button variant={value ? 'secondary' : 'ghost'} data-testid="sort-button">
          <Icon icon={ArrowDownUp} size="sm" />
          {value ? t('opportunities.sort.chosen', { order: word(value) }) : t('opportunities.sort.button')}
        </Button>
      </MenuTrigger>
      <MenuContent align="start">
        <MenuLabel>{t('opportunities.sort.title')}</MenuLabel>
        {SORT_IDS.map((id) => (
          <MenuItem key={id} onSelect={() => onChange(id)} data-testid={`sort-${id}`}>
            <Icon icon={Check} size="sm" className={id === value ? 'text-text-accent' : 'invisible'} />
            {word(id)}
          </MenuItem>
        ))}
        {value ? (
          <>
            <MenuSeparator />
            <MenuItem onSelect={() => onChange(null)}>{t('opportunities.sort.clear')}</MenuItem>
          </>
        ) : null}
      </MenuContent>
    </Menu>
  );
}
