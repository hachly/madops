// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, EmptyState, Icon, Input, NavItem, NavItemBody, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Sheet, SheetContent, Skeleton, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Tag, cn } from '@mados/ui';
import type { TemplateCard, TemplateSource, TemplateType } from '@mados/shared/templates';
import { Building2, Eye, Heart, LayoutGrid, LayoutTemplate, List, Monitor, Search, Share2, Smartphone, Sparkles, Star, Tablet, X } from 'lucide-react';
import { useMemo, useState, type ReactNode } from 'react';
import { ApiProvider, useApi } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { PREVIEW_WIDTHS, TEMPLATE_KINDS, libraryTitle, typeNoun, typeWords, type PreviewDevice, type TemplateContext, type TemplateExtras, type TemplateSort } from './registry.ts';
import { useTemplateCards } from './use-cards.ts';

export interface TemplateAlso {
  type: TemplateType;
  category?: string;
}

export interface TemplateBrowserProps {
  type: TemplateType;
  category?: string | undefined;
  also?: TemplateAlso | undefined;
  categorise?: { of: (card: TemplateCard) => string | null; label: (category: string) => string } | undefined;
  art?: ((card: TemplateCard) => ReactNode) | undefined;
  sources?: readonly TemplateSource[] | undefined;
  subAccountId?: string | undefined;
  context?: TemplateContext | undefined;
  onChoose: (card: TemplateCard) => void;
  chooseLabel?: string | undefined;
  preview?: ((card: TemplateCard, device: PreviewDevice) => ReactNode) | undefined;
  previewDevices?: readonly PreviewDevice[] | undefined;
  testPrefix?: string | undefined;
  toolbar?: ReactNode;
  empty?: { title: string; description?: string } | undefined;
  emptyAction?: ReactNode;
}

type View = 'all' | 'favourites' | TemplateSource;
const SOURCE_VIEWS: readonly TemplateSource[] = ['saved', 'shared-item', 'built-in'];
const VIEW_ICONS = { all: LayoutTemplate, favourites: Star, saved: Building2, 'shared-item': Share2, 'built-in': Sparkles } as const;

const TINTS = ['bg-avatar-1-bg text-avatar-1-text', 'bg-avatar-2-bg text-avatar-2-text', 'bg-avatar-3-bg text-avatar-3-text', 'bg-avatar-4-bg text-avatar-4-text', 'bg-avatar-5-bg text-avatar-5-text', 'bg-avatar-6-bg text-avatar-6-text'] as const;
const tintOf = (key: string) => TINTS[[...key].reduce((sum, ch) => sum + ch.charCodeAt(0), 0) % TINTS.length] ?? TINTS[0];

export function TemplateLibrary({
  open,
  onClose,
  title,
  description,
  types,
  ...browser
}: TemplateBrowserProps & { open: boolean; onClose: () => void; title?: string; description?: string; types?: readonly TemplateType[] }) {
  const { t } = useApp();
  const [type, setType] = useState<TemplateType>(browser.type);
  const shown = types?.includes(type) ? type : browser.type;
  const prefix = browser.testPrefix ?? 'template';
  return (
    <Sheet open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <SheetContent
        title={title ?? libraryTitle(shown, t)}
        description={description}
        closeLabel={t('shell.close')}
        className="start-0 w-auto bg-surface md:start-2"
        data-testid={`${prefix}s`}
      >
        {open ? (
          <TemplateBrowser
            {...browser}
            type={shown}
            toolbar={
              types && types.length > 1 ? (
                <Select value={shown} onValueChange={(v) => setType(types.find((x) => x === v) ?? browser.type)}>
                  <SelectTrigger className="w-full sm:w-56" aria-label={t('templates.type')} data-testid={`${prefix}s-type`}>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {types.map((x) => (
                      <SelectItem key={x} value={x}>
                        {t(typeWords(x))}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              ) : (
                browser.toolbar
              )
            }
          />
        ) : null}
      </SheetContent>
    </Sheet>
  );
}

export function TemplateBrowser(props: TemplateBrowserProps) {
  return <TypeBrowser key={`${props.type} ${props.category ?? ''} ${props.subAccountId ?? ''} ${props.also?.type ?? ''}`} {...props} />;
}

const noExtras = (): TemplateExtras | null => null;

function TypeBrowser({ type, category, also, sources, categorise, art, subAccountId, context = {}, onChoose, chooseLabel, preview, previewDevices, testPrefix = 'template', toolbar, empty, emptyAction }: TemplateBrowserProps) {
  const { t, format } = useApp();
  const kind = TEMPLATE_KINDS[type];
  const own = useTemplateCards(type, { enabled: true, category, subAccountId });
  const other = useTemplateCards(also?.type ?? type, { enabled: also !== undefined, category: also?.category, subAccountId });
  const useExtras = kind.useExtras ?? noExtras;
  const extras = useExtras(subAccountId === undefined, context);
  const [view, setView] = useState<View>('all');
  const [categories, setCategories] = useState<string[]>([]);
  const [facets, setFacets] = useState<Record<string, string[]>>({});
  const [query, setQuery] = useState('');
  const [sortKey, setSortKey] = useState<string | null>(null);
  const [layout, setLayout] = useState<'grid' | 'list'>('grid');
  const [previewing, setPreviewing] = useState<TemplateCard | null>(null);
  const p = testPrefix;

  const loaded = own.cards !== undefined && (also === undefined || other.cards !== undefined);
  const all = useMemo(() => [...(own.cards ?? []), ...(also ? (other.cards ?? []) : [])].filter((card) => sources === undefined || sources.includes(card.source)), [own.cards, other.cards, also, sources]);
  const error = own.error ?? (also ? other.error : null);
  const sorts: readonly TemplateSort[] = extras?.sorts ?? [
    { key: 'newest', label: t('templates.sort.newest'), compare: (a, b) => (b.updatedAt ?? '').localeCompare(a.updatedAt ?? '') || a.name.localeCompare(b.name) },
    { key: 'name', label: t('templates.sort.name'), compare: (a, b) => a.name.localeCompare(b.name) },
  ];
  const sort = sorts.find((s) => s.key === sortKey) ?? sorts[0];
  const kindCategory = kind.category;
  const categoryOf = (card: TemplateCard) => (categorise ? categorise.of(card) : kindCategory ? kindCategory.of(card) : card.category);
  const categoryLabel = (name: string) => {
    if (categorise) return categorise.label(name);
    if (!kindCategory) return name;
    const key = kindCategory.words(name);
    const said = t(key);
    return said === key ? name.replace(/-/g, ' ') : said;
  };
  const say = (key: 'all' | 'search' | 'noMatch', fallback: MessageKey) => t(kind.words?.[key] ?? fallback);
  const emptyTitle = kind.words?.empty ? t(kind.words.empty) : t('templates.empty', { type: t(typeNoun(type)) });
  const categoryCounts = useMemo(() => {
    if (extras?.categories) return extras.categories;
    const counts = new Map<string, number>();
    for (const card of all) {
      const name = categorise ? categorise.of(card) : kindCategory ? kindCategory.of(card) : card.category;
      if (name !== null) counts.set(name, (counts.get(name) ?? 0) + 1);
    }
    return [...counts.entries()].sort((a, b) => a[0].localeCompare(b[0])).map(([name, count]) => ({ name, count }));
  }, [all, extras?.categories, categorise, kindCategory]);
  const isFavourite = (card: TemplateCard) => extras?.favourite?.is(card) ?? false;
  const views: View[] = ['all', ...(extras?.favourite ? (['favourites'] as const) : []), ...SOURCE_VIEWS.filter((s) => all.some((card) => card.source === s))];
  const countOf = (v: View) => (v === 'all' ? all.length : v === 'favourites' ? all.filter(isFavourite).length : all.filter((card) => card.source === v).length);
  const words = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  const shown = all
    .filter((card) => (view === 'all' ? true : view === 'favourites' ? isFavourite(card) : card.source === view))
    .filter((card) => {
      const name = categoryOf(card);
      return categories.length === 0 || (name !== null && categories.includes(name));
    })
    .filter((card) => Object.entries(facets).every(([key, values]) => values.length === 0 || values.includes(extras?.facetValue?.(card, key) ?? '')))
    .filter((card) => {
      if (words.length === 0) return true;
      const text = [card.name, card.description ?? '', categoryLabel(categoryOf(card) ?? ''), card.preview.kind === 'text' ? card.preview.text : ''].join(' ').toLowerCase();
      return words.every((word) => text.includes(word));
    })
    .sort(sort?.compare);
  const toggle = (now: readonly string[], value: string, on: boolean) => (on ? [...now, value] : now.filter((v) => v !== value));
  const previewable = (card: TemplateCard) => preview !== undefined || TEMPLATE_KINDS[card.type].Preview?.has(card) === true || card.preview.kind !== 'none';
  const choose = chooseLabel ?? t('templates.choose');
  const savedLine = (card: TemplateCard): string | null => {
    const by = card.saved?.by ?? null;
    const from = card.saved?.from ?? null;
    if (by !== null && from !== null) return t('templates.card.savedByFrom', { by, from });
    if (by !== null) return t('templates.card.savedBy', { by });
    return from !== null ? t('templates.card.savedFrom', { from }) : null;
  };
  const favouriteOf = (card: TemplateCard, id: string) =>
    extras?.favourite ? <FavouriteButton on={isFavourite(card)} name={card.name} onToggle={() => extras.favourite?.toggle(card)} testId={id} /> : null;

  if (previewing) {
    return (
      <TemplatePreview
        card={previewing}
        chooseLabel={chooseLabel ?? t('templates.preview.use')}
        onClose={() => setPreviewing(null)}
        onChoose={() => onChoose(previewing)}
        testPrefix={p}
        own={preview ? { devices: previewDevices ?? ['desktop'], body: (device) => preview(previewing, device) } : null}
        subAccountId={subAccountId}
      />
    );
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-4 md:flex-row">
      <aside className="flex w-full shrink-0 flex-col gap-4 md:w-56" aria-label={t('templates.filters')}>
        <div className="flex flex-col gap-0.5">
          {views.map((v) => (
            <NavItem key={v} asChild icon={VIEW_ICONS[v]} label={v === 'all' ? say('all', 'templates.view.all') : t(`templates.view.${v}`)} current={view === v} className="text-start">
              <button type="button" onClick={() => setView(v)} data-testid={`${p}s-view-${v === 'favourites' || v === 'all' ? v : `source-${v}`}`}>
                <NavItemBody icon={VIEW_ICONS[v]} label={v === 'all' ? say('all', 'templates.view.all') : t(`templates.view.${v}`)} count={countOf(v)} />
              </button>
            </NavItem>
          ))}
        </div>
        {categoryCounts.length > 1 ? (
          <fieldset className="flex flex-col gap-1 border-t border-border pt-3">
            <legend className="pb-1 text-body-strong text-text">{t('templates.categories')}</legend>
            {categoryCounts.map((c) => (
              <label key={c.name} className="flex min-h-control items-center gap-2 rounded-sm px-1 text-body text-text hover:bg-hover">
                <Checkbox checked={categories.includes(c.name)} onCheckedChange={(on) => setCategories((now) => toggle(now, c.name, on === true))} data-testid={`${p}s-category-${c.name}`} />
                <span className="min-w-0 flex-1 truncate">{categoryLabel(c.name)}</span>
                <span className="font-mono text-mono-small text-text-muted">{format.number(c.count)}</span>
              </label>
            ))}
          </fieldset>
        ) : null}
        {(extras?.facets ?? [])
          .filter((facet) => facet.options.length > 0)
          .map((facet) => (
            <fieldset key={facet.key} className="flex flex-col gap-1 border-t border-border pt-3">
              <legend className="pb-1 text-body-strong text-text">{facet.label}</legend>
              {facet.options.map((o) => (
                <label key={o.value} className="flex min-h-control items-center gap-2 rounded-sm px-1 text-body text-text hover:bg-hover">
                  <Checkbox
                    checked={(facets[facet.key] ?? []).includes(o.value)}
                    onCheckedChange={(on) => setFacets((now) => ({ ...now, [facet.key]: toggle(now[facet.key] ?? [], o.value, on === true) }))}
                    data-testid={`${p}s-${facet.key}-${o.value}`}
                  />
                  <span className="min-w-0 flex-1 truncate">{o.label}</span>
                  <span className="font-mono text-mono-small text-text-muted">{format.number(o.count)}</span>
                </label>
              ))}
            </fieldset>
          ))}
      </aside>
      <section className="@container flex min-w-0 flex-1 flex-col gap-4">
        {toolbar ? <div className="flex flex-wrap items-center gap-2">{toolbar}</div> : null}
        <div className="flex flex-wrap items-center gap-2">
          <div className="relative min-w-0 flex-1 basis-56">
            <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-text-muted" />
            <Input
              type="search"
              className="ps-8"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') e.preventDefault();
              }}
              placeholder={say('search', 'templates.search')}
              aria-label={say('search', 'templates.search')}
              data-testid={`${p}s-search`}
            />
          </div>
          <Select value={sort?.key ?? ''} onValueChange={setSortKey}>
            <SelectTrigger className="w-44" aria-label={t('templates.sort')} data-testid={`${p}s-sort`}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {sorts.map((s) => (
                <SelectItem key={s.key} value={s.key}>
                  {s.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <div className="flex items-center rounded-sm border border-border-strong shadow-xs" role="group" aria-label={t('templates.layout')}>
            {(['grid', 'list'] as const).map((l) => (
              <Button
                key={l}
                size="icon"
                variant="ghost"
                className={layout === l ? 'rounded-none bg-selected text-text-accent' : 'rounded-none'}
                aria-pressed={layout === l}
                aria-label={t(`templates.layout.${l}`)}
                onClick={() => setLayout(l)}
                data-testid={`${p}s-layout-${l}`}
              >
                <Icon icon={l === 'grid' ? LayoutGrid : List} size="sm" />
              </Button>
            ))}
          </div>
        </div>
        {error && !loaded ? (
          <Notice tone="danger" title={t('templates.readError')} description={error.message} />
        ) : !loaded ? (
          <div className="grid grid-cols-1 gap-4 @md:grid-cols-2 @2xl:grid-cols-3 @5xl:grid-cols-4" aria-busy="true">
            <Skeleton className="aspect-video h-auto w-full" />
            <Skeleton className="aspect-video h-auto w-full" />
            <Skeleton className="aspect-video h-auto w-full" />
          </div>
        ) : all.length === 0 ? (
          <EmptyState
            icon={kind.icon}
            title={empty?.title ?? emptyTitle}
            description={empty?.description}
            action={emptyAction}
            data-testid={`${p}s-empty`}
          />
        ) : shown.length === 0 ? (
          <EmptyState icon={Search} title={say('noMatch', 'templates.noMatch')} data-testid={`${p}s-no-match`} />
        ) : layout === 'grid' ? (
          <ul className="grid grid-cols-1 gap-4 @md:grid-cols-2 @2xl:grid-cols-3 @5xl:grid-cols-4" data-testid={`${p}s-grid`}>
            {shown.map((card) => (
              <li key={`${card.type} ${card.id}`} className="flex flex-col gap-2" data-testid={`${p}-${card.name}`}>
                <div className="group relative">
                  <button
                    type="button"
                    onClick={() => onChoose(card)}
                    className="relative block w-full overflow-hidden rounded-lg border border-border bg-surface transition-shadow hover:shadow-card focus-visible:shadow-focus"
                    aria-label={t('templates.chooseNamed', { action: choose, name: card.name })}
                    data-testid={`${p}-use-${card.name}`}
                  >
                    {art ? art(card) : extras?.art ? extras.art(card) : <KindArt card={card} label={categoryOf(card) === null ? null : categoryLabel(categoryOf(card) ?? '')} subAccountId={subAccountId} />}
                    <span className="pointer-events-none absolute inset-x-0 bottom-0 flex justify-center p-2 opacity-0 transition-opacity group-hover:opacity-100 group-focus-within:opacity-100" aria-hidden>
                      <span className="rounded-sm bg-primary px-3 py-1 text-control text-primary-text shadow-card">{choose}</span>
                    </span>
                  </button>
                  {previewable(card) ? (
                    <Button
                      size="sm"
                      className="absolute end-2 top-2 opacity-0 transition-opacity group-hover:opacity-100 focus-visible:opacity-100 group-focus-within:opacity-100"
                      onClick={() => setPreviewing(card)}
                      aria-label={t('templates.previewNamed', { name: card.name })}
                      data-testid={`${p}-preview-${card.name}`}
                    >
                      <Icon icon={Eye} size="sm" />
                      {t('templates.preview')}
                    </Button>
                  ) : null}
                </div>
                <div className="flex items-start justify-between gap-2">
                  <div className="flex min-w-0 flex-col gap-1">
                    <button type="button" tabIndex={-1} className="truncate text-start text-body-medium text-text hover:text-text-accent" onClick={() => onChoose(card)}>
                      {card.name}
                    </button>
                    <span className="flex min-w-0 items-center gap-2 text-small text-text-muted">
                      {categoryOf(card) ? <Tag className="shrink-0">{categoryLabel(categoryOf(card) ?? '')}</Tag> : null}
                      {extras?.meta ? extras.meta(card) : null}
                    </span>
                    {!extras?.meta && card.description ? <span className="line-clamp-2 text-small text-text-muted">{card.description}</span> : null}
                    {savedLine(card) ? (
                      <span className="truncate text-small text-text-muted" data-testid={`${p}-saved-${card.name}`}>
                        {savedLine(card)}
                      </span>
                    ) : null}
                  </div>
                  {favouriteOf(card, `${p}-favourite-${card.name}`)}
                </div>
              </li>
            ))}
          </ul>
        ) : (
          <Table aria-label={libraryTitle(type, t)} data-testid={`${p}s-list`}>
            <TableHeader>
              <TableRow>
                <TableHead>{t(kind.words?.column ?? 'templates.col.name')}</TableHead>
                <TableHead>{t('templates.col.category')}</TableHead>
                {extras?.columns ? (
                  extras.columns.map((c) => (
                    <TableHead key={c.key} className={c.end ? 'text-end' : undefined}>
                      {c.label}
                    </TableHead>
                  ))
                ) : (
                  <>
                    <TableHead>{t('templates.col.source')}</TableHead>
                    <TableHead>{t('templates.col.updated')}</TableHead>
                  </>
                )}
                <TableHead className="w-24">
                  <span className="sr-only">{t('templates.col.actions')}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {shown.map((card) => (
                <TableRow key={`${card.type} ${card.id}`} data-testid={`${p}-row-${card.name}`}>
                  <TableCell>
                    <button type="button" className="truncate text-start text-body-medium text-text hover:text-text-accent" onClick={() => onChoose(card)} data-testid={`${p}-row-use-${card.name}`}>
                      {card.name}
                    </button>
                  </TableCell>
                  <TableCell>{categoryOf(card) ? <Tag>{categoryLabel(categoryOf(card) ?? '')}</Tag> : '—'}</TableCell>
                  {extras?.columns ? (
                    extras.columns.map((c) => (
                      <TableCell key={c.key} className={c.end ? 'text-end' : undefined}>
                        {c.cell(card)}
                      </TableCell>
                    ))
                  ) : (
                    <>
                      <TableCell>
                        <span className="flex flex-col">
                          {t(`templates.source.${card.source}`)}
                          {savedLine(card) ? <span className="text-small text-text-muted">{savedLine(card)}</span> : null}
                        </span>
                      </TableCell>
                      <TableCell>{card.updatedAt ? format.date(new Date(card.updatedAt)) : '—'}</TableCell>
                    </>
                  )}
                  <TableCell className="text-end">
                    <span className="inline-flex items-center gap-1">
                      {previewable(card) ? (
                        <Button size="icon-sm" variant="ghost" onClick={() => setPreviewing(card)} aria-label={t('templates.previewNamed', { name: card.name })} data-testid={`${p}-row-preview-${card.name}`}>
                          <Icon icon={Eye} size="sm" />
                        </Button>
                      ) : null}
                      {favouriteOf(card, `${p}-row-favourite-${card.name}`)}
                    </span>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
      </section>
    </div>
  );
}

function KindArt({ card, label, subAccountId }: { card: TemplateCard; label: string | null; subAccountId: string | undefined }) {
  const api = useApi();
  const fallback = <CardArt card={card} label={label} />;
  const Thumb = TEMPLATE_KINDS[card.type].Thumb;
  if (!Thumb?.has(card)) return fallback;
  if (subAccountId === undefined) return <Thumb.Body card={card} fallback={fallback} />;
  return (
    <ApiProvider session={api.session} subAccountId={subAccountId}>
      <Thumb.Body card={card} fallback={fallback} />
    </ApiProvider>
  );
}

export function CardArt({ card, label }: { card: TemplateCard; label?: string | null }) {
  const { t } = useApp();
  const kind = TEMPLATE_KINDS[card.type];
  if (card.preview.kind === 'image') return <img src={card.preview.url} alt="" className="aspect-video w-full bg-surface-subtle object-cover object-top" />;
  if (card.preview.kind === 'frame')
    return (
      <span className="block aspect-video w-full overflow-hidden bg-surface-subtle">
        <iframe src={card.preview.url} title={card.name} tabIndex={-1} className="pointer-events-none size-full border-0 bg-surface" sandbox="allow-same-origin" loading="lazy" />
      </span>
    );
  if (card.preview.kind === 'text')
    return (
      <span className="flex aspect-video w-full flex-col gap-2 overflow-hidden bg-surface-subtle p-4 text-start">
        <Icon icon={kind.icon} size="sm" className="shrink-0 text-text-muted" />
        <span className="line-clamp-5 text-small whitespace-pre-line text-text-secondary">{card.preview.text}</span>
      </span>
    );
  return (
    <span className={cn('flex aspect-video w-full flex-col items-start justify-end gap-2 p-4 text-start', tintOf(label ?? card.category ?? card.type))}>
      <Icon icon={kind.icon} size="md" />
      <span className="truncate text-caption-medium">{label ?? card.category ?? t(typeWords(card.type))}</span>
    </span>
  );
}

const DEVICE_ICONS = { desktop: Monitor, tablet: Tablet, phone: Smartphone } as const;
const PAGE_DEVICES: readonly PreviewDevice[] = ['desktop', 'tablet', 'phone'];

function TemplatePreview({
  card,
  own,
  subAccountId,
  chooseLabel,
  onClose,
  onChoose,
  testPrefix,
}: {
  card: TemplateCard;
  own: { devices: readonly PreviewDevice[]; body: (device: PreviewDevice) => ReactNode } | null;
  subAccountId: string | undefined;
  chooseLabel: string;
  onClose: () => void;
  onChoose: () => void;
  testPrefix: string;
}) {
  const { t } = useApp();
  const api = useApi();
  const [device, setDevice] = useState<PreviewDevice>('desktop');
  const typed = TEMPLATE_KINDS[card.type].Preview;
  const ofType = own === null && typed?.has(card) === true ? typed : null;
  const frame = own === null && ofType === null && card.preview.kind === 'frame' ? card.preview.url : null;
  const devices = own ? own.devices : ofType ? ofType.devices : frame ? PAGE_DEVICES : [];
  const shown = devices.includes(device) ? device : (devices[0] ?? 'desktop');
  const typedBody = ofType ? (
    subAccountId === undefined ? (
      <ofType.Body card={card} device={shown} />
    ) : (
      <ApiProvider session={api.session} subAccountId={subAccountId}>
        <ofType.Body card={card} device={shown} />
      </ApiProvider>
    )
  ) : null;
  return (
    <div className="flex min-h-0 flex-1 flex-col gap-4" data-testid={`${testPrefix}-preview`} data-device={devices.length > 0 ? shown : undefined}>
      <div className="flex flex-wrap items-center gap-2">
        <span className="min-w-0 flex-1 basis-48 truncate text-heading text-text" data-testid={`${testPrefix}-preview-title`}>
          {card.name}
        </span>
        {devices.length > 1 ? (
          <div className="flex items-center rounded-sm border border-border-strong shadow-xs" role="group" aria-label={t('templates.preview.device')}>
            {devices.map((d) => (
              <Button
                key={d}
                size="icon"
                variant="ghost"
                className={shown === d ? 'rounded-none bg-selected text-text-accent' : 'rounded-none'}
                aria-pressed={shown === d}
                aria-label={t(`templates.preview.${d}`)}
                onClick={() => setDevice(d)}
                data-testid={`${testPrefix}-preview-${d}`}
              >
                <Icon icon={DEVICE_ICONS[d]} size="sm" />
              </Button>
            ))}
          </div>
        ) : null}
        <Button variant="primary" onClick={onChoose} data-testid={`${testPrefix}-preview-choose`}>
          {chooseLabel}
        </Button>
        <Button variant="ghost" onClick={onClose} data-testid={`${testPrefix}-preview-close`}>
          <Icon icon={X} size="sm" />
          {t('templates.preview.close')}
        </Button>
      </div>
      {card.description ? <p className="text-body text-text-muted">{card.description}</p> : null}
      <div className="flex min-h-0 flex-1 justify-center overflow-auto rounded-lg bg-surface-subtle p-4">
        {own ? (
          own.body(shown)
        ) : typedBody ? (
          typedBody
        ) : frame ? (
          <iframe src={frame} title={card.name} className={cn('h-full min-h-96 rounded-md border border-border bg-surface', PREVIEW_WIDTHS[shown])} sandbox="allow-same-origin allow-scripts" />
        ) : card.preview.kind === 'image' ? (
          <img src={card.preview.url} alt={card.name} className="h-auto max-w-full self-start rounded-md" />
        ) : card.preview.kind === 'text' ? (
          <p className="w-full max-w-2xl self-start rounded-md bg-surface p-6 text-body whitespace-pre-line text-text">{card.preview.text}</p>
        ) : (
          <EmptyState icon={TEMPLATE_KINDS[card.type].icon} title={card.name} description={t('templates.preview.none')} />
        )}
      </div>
    </div>
  );
}

function FavouriteButton({ on, name, onToggle, testId }: { on: boolean; name: string; onToggle: () => void; testId: string }) {
  const { t } = useApp();
  return (
    <Button size="icon-sm" variant="ghost" aria-pressed={on} aria-label={t(on ? 'templates.unfavourite' : 'templates.favourite', { name })} onClick={onToggle} data-testid={testId}>
      <Icon icon={Heart} size="sm" className={on ? 'fill-current text-danger' : undefined} />
    </Button>
  );
}
