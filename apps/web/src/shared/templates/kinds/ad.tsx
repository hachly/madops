// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Avatar, Icon } from '@mados/ui';
import type { TemplateCard } from '@mados/shared/templates';
import { Copy, Image } from 'lucide-react';
import { useMemo } from 'react';
import { useApi, useToolQuery } from '../../../api/api-context.tsx';
import type { ToolOutput } from '../../../api/tools.generated.ts';
import { useApp } from '../../../app-context.tsx';
import type { MessageKey } from '../../../i18n/translator.ts';
import { useAct } from '../../act.tsx';
import type { TemplateContext, TemplateExtras } from '../registry.ts';

type AdTemplate = ToolOutput<'ad-templates.list'>['templates'][number];

export interface Creative {
  headline: string;
  text: string;
  mediaUrl: string | null;
  link: string | null;
  callToAction: string | null;
}

const record = (x: unknown): Record<string, unknown> | null => (typeof x === 'object' && x !== null && !Array.isArray(x) ? (x as Record<string, unknown>) : null);
const str = (x: unknown): string | null => (typeof x === 'string' && x.trim() !== '' ? x : null);

export function creativeOf(definition: unknown): Creative | null {
  const sets = record(definition)?.['adSets'];
  if (!Array.isArray(sets)) return null;
  for (const set of sets) {
    const ads = record(set)?.['ads'];
    if (!Array.isArray(ads)) continue;
    for (const ad of ads) {
      const creatives = record(record(record(ad)?.['content'])?.['creatives']);
      if (!creatives) continue;
      const one = record(creatives['feed']) ?? Object.values(creatives).map(record).find((c) => c !== null) ?? null;
      if (!one) continue;
      return { headline: str(one['headline']) ?? '', text: str(one['text']) ?? '', mediaUrl: str(one['mediaUrl']), link: str(one['link']), callToAction: str(one['callToAction']) };
    }
  }
  return null;
}

const actionWords = (code: string): string => {
  const words = code.replace(/[_-]+/g, ' ').trim().toLowerCase();
  return words.charAt(0).toUpperCase() + words.slice(1);
};

const hostOf = (link: string | null): string | null => {
  if (!link) return null;
  try {
    return new URL(link).host;
  } catch {
    return null;
  }
};

export function AdMock({ creative, pageName, compact = false }: { creative: Creative | null; pageName: string; compact?: boolean }) {
  const { t } = useApp();
  return (
    <div className="flex flex-col bg-surface text-start" aria-hidden>
      <div className="flex items-center gap-2 p-2.5">
        <Avatar name={pageName} size={28} />
        <div className="flex min-w-0 flex-col">
          <span className="truncate text-small-medium text-text">{pageName}</span>
          <span className="text-micro text-text-muted">{t('ads.templates.sponsored')}</span>
        </div>
      </div>
      {creative?.text ? (
        <div className="px-2.5 pb-2">
          <p className={compact ? 'line-clamp-1 text-small text-text' : 'line-clamp-3 text-small text-text'}>{creative.text}</p>
        </div>
      ) : null}
      {creative?.mediaUrl ? (
        <img src={creative.mediaUrl} alt="" className="aspect-square w-full bg-surface-subtle object-cover" />
      ) : (
        <div className="flex aspect-square w-full items-center justify-center bg-surface-subtle text-text-muted">
          <Icon icon={Image} className="size-icon-lg" />
        </div>
      )}
      <div className="flex items-center justify-between gap-2 border-t border-border bg-surface-subtle px-2.5 py-2">
        <div className="flex min-w-0 flex-col">
          {hostOf(creative?.link ?? null) ? <span className="truncate text-micro text-text-muted">{hostOf(creative?.link ?? null)}</span> : null}
          <span className="truncate text-small-medium text-text">{creative?.headline || t('ads.templates.noWords')}</span>
        </div>
        {creative?.callToAction ? <span className="shrink-0 rounded-sm border border-border-strong bg-surface px-2 py-0.5 text-micro text-text-secondary">{actionWords(creative.callToAction)}</span> : null}
      </div>
    </div>
  );
}

function useObjectiveWords(): (objective: string) => string {
  const { t } = useApp();
  return (objective) => {
    const key = `ads.objective.${objective}` as MessageKey;
    const words = t(key);
    return words === key ? objective : words;
  };
}

export function useAdExtras(enabled: boolean, context: TemplateContext): TemplateExtras | null {
  const { t, format } = useApp();
  const act = useAct();
  const objectiveWords = useObjectiveWords();
  const { cache } = useApi();
  const list = useToolQuery('ad-templates.list', enabled ? {} : null);
  const data = list.data;
  const byId = useMemo(() => new Map<string, AdTemplate>((data?.templates ?? []).map((x) => [x.id, x])), [data]);
  if (!data) return null;
  const of = (card: TemplateCard) => byId.get(card.id);
  const objectives = new Map<string, number>();
  for (const x of data.templates) objectives.set(x.objective, (objectives.get(x.objective) ?? 0) + 1);
  const favourite = (card: TemplateCard) => {
    const x = of(card);
    if (!x) return;
    void act({
      tool: 'ad-templates.update',
      input: { id: x.id, favorite: !x.favorite },
      done: () => t(x.favorite ? 'ads.templates.unfavourited' : 'ads.templates.favourited', { name: x.name }),
      apply: (saved) => {
        cache.update<ToolOutput<'ad-templates.list'>>('ad-templates.list', (page, input) => {
          if (input['favorite'] !== undefined || !page.templates.some((item) => item.id === saved.id)) return page;
          return { ...page, templates: page.templates.map((item) => (item.id === saved.id ? { ...item, favorite: saved.favorite } : item)) };
        });
      },
      refresh: ['ad-templates.list', 'templates.list'],
    });
  };
  const uses = (card: TemplateCard) => of(card)?.uses ?? 0;
  const created = (card: TemplateCard) => of(card)?.createdAt ?? '';
  return {
    categories: data.categories,
    facets: [
      {
        key: 'objective',
        label: t('ads.templates.objectives'),
        options: [...objectives.entries()].sort((a, b) => a[0].localeCompare(b[0])).map(([value, count]) => ({ value, label: objectiveWords(value), count })),
      },
    ],
    facetValue: (card, key) => (key === 'objective' ? (of(card)?.objective ?? null) : null),
    sorts: [
      { key: 'used', label: t('ads.templates.sort.used'), compare: (a, b) => uses(b) - uses(a) || created(b).localeCompare(created(a)) },
      { key: 'newest', label: t('ads.templates.sort.newest'), compare: (a, b) => created(b).localeCompare(created(a)) },
    ],
    art: (card) => <AdMock creative={creativeOf(of(card)?.definition)} pageName={context['pageName'] ?? card.name} />,
    favourite: { is: (card) => of(card)?.favorite ?? false, toggle: favourite },
    meta: (card) => (
      <span className="inline-flex items-center gap-1" title={t('ads.templates.uses', { count: uses(card) })}>
        <Icon icon={Copy} size="xs" />
        <span className="font-mono text-mono-small">{format.number(uses(card))}</span>
        <span className="sr-only">{t('ads.templates.uses', { count: uses(card) })}</span>
      </span>
    ),
    columns: [
      { key: 'objective', label: t('ads.templates.col.objective'), cell: (card) => objectiveWords(of(card)?.objective ?? '') },
      {
        key: 'levels',
        label: t('ads.templates.col.levels'),
        cell: (card) => format.list([t('ads.templates.adSets', { count: of(card)?.adSets ?? 0 }), t('ads.templates.ads', { count: of(card)?.ads ?? 0 })]),
      },
      { key: 'uses', label: t('ads.templates.col.uses'), end: true, cell: (card) => <span className="font-mono text-mono-small">{format.number(uses(card))}</span> },
    ],
  };
}
