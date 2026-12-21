// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Avatar, Button, Icon, cn } from '@mados/ui';
import { Image as ImageIcon } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../../api/api-context.tsx';
import { useApp } from '../../../app-context.tsx';
import { hostOf, modelOf, type CreativeInput } from './editor-model.ts';
import { Segmented, useWord } from './editor-parts.tsx';

export interface AdPreviewProps {
  creativeFor: (placement: string) => CreativeInput | undefined;
  placements: readonly string[];
  pageName: string;
  compact?: boolean;
}

function useFilled(): (words: string) => string {
  const values = useToolQuery('custom-values.list', {}).data?.customValues ?? [];
  return (words) => words.replace(/\{\{\s*custom_values\.([\w-]+)\s*\}\}/g, (whole, id: string) => values.find((v) => v.id === id)?.value ?? whole);
}

const tall = (placement: string) => placement === 'stories' || placement === 'story' || placement === 'reels';

export function AdPreview({ creativeFor, placements, pageName, compact = false }: AdPreviewProps) {
  const { t } = useApp();
  const word = useWord();
  const [tab, setTab] = useState<string>(placements[0] ?? 'feed');
  const current = placements.includes(tab) ? tab : (placements[0] ?? 'feed');
  const creative = creativeFor(current);
  return (
    <section className="flex flex-col gap-3 rounded-lg border border-border bg-surface p-3" aria-label={t('ads.editor.preview')} data-testid="ads-editor-preview">
      <div className="flex items-center justify-between gap-2">
        <h3 className="text-heading text-text">{t('ads.editor.preview')}</h3>
      </div>
      {placements.length > 1 ? <Segmented value={current} options={placements.map((p) => ({ value: p, label: word('ads.editor.placement', p) }))} onChange={setTab} label={t('ads.editor.previewPlacement')} testId="ads-editor-preview-tab" /> : null}
      {tall(current) ? <TallMock creative={creative} pageName={pageName} /> : <FeedMock creative={creative} pageName={pageName} compact={compact} />}
    </section>
  );
}

function Picture({ url, className }: { url: string | null; className?: string }) {
  return url ? (
    <img src={url} alt="" className={cn('w-full bg-chip object-cover', className)} />
  ) : (
    <span className={cn('flex w-full items-center justify-center bg-chip text-text-muted', className)}>
      <Icon icon={ImageIcon} className="size-8" />
    </span>
  );
}

function FeedMock({ creative, pageName, compact }: { creative: CreativeInput | undefined; pageName: string; compact: boolean }) {
  const { t } = useApp();
  const word = useWord();
  const [open, setOpen] = useState(false);
  const fill = useFilled();
  const m = modelOf(creative);
  const text = fill(m.texts.find((x) => x.trim() !== '') ?? '');
  const headline = fill(m.headlines.find((x) => x.trim() !== '') ?? '');
  const description = fill(m.descriptions.find((x) => x.trim() !== '') ?? '');
  const long = text.length > 125;
  const host = hostOf(m.link);
  return (
    <article className="overflow-hidden rounded-md border border-border bg-surface" data-testid="ads-editor-preview-feed">
      <header className="flex items-center gap-2 p-3">
        <Avatar name={pageName} size={32} />
        <span className="flex min-w-0 flex-col">
          <span className="truncate text-body-medium text-text">{pageName}</span>
          <span className="text-caption text-text-muted">{t('ads.editor.sponsored')}</span>
        </span>
      </header>
      {text ? (
        <div className="px-3 pb-3 text-body text-text">
          <p className={cn('whitespace-pre-line wrap-anywhere', !open && long && 'line-clamp-3')}>{text}</p>
          {long ? (
            <button type="button" className="text-body-medium text-text-secondary hover:text-text" onClick={() => setOpen((o) => !o)} data-testid="ads-editor-preview-more">
              {open ? t('ads.editor.showLess') : t('ads.editor.showMore')}
            </button>
          ) : null}
        </div>
      ) : (
        <div className="flex flex-col gap-1.5 px-3 pb-3">
          <span className="h-2 w-3/4 rounded-full bg-chip" />
          <span className="h-2 w-1/2 rounded-full bg-chip" />
        </div>
      )}
      {m.carousel ? (
        <div className="flex gap-2 overflow-x-auto px-3 pb-3" data-testid="ads-editor-preview-cards">
          {m.cards.map((card, i) => (
            <div key={i} className={cn('flex shrink-0 flex-col overflow-hidden rounded-md border border-border', compact ? 'w-40' : 'w-48')}>
              <Picture url={card.mediaUrl} className="aspect-square" />
              <div className="flex items-end gap-2 p-2">
                <span className="flex min-w-0 flex-1 flex-col">
                  <span className="truncate text-small-medium text-text">{fill(card.headline)}</span>
                  {card.description ? <span className="truncate text-caption text-text-muted">{fill(card.description)}</span> : null}
                </span>
              </div>
            </div>
          ))}
        </div>
      ) : (
        <Picture url={m.mediaUrl} className="aspect-square" />
      )}
      {m.carousel ? null : (
        <footer className="flex items-center gap-3 border-t border-border bg-surface-subtle p-3">
          <span className="flex min-w-0 flex-1 flex-col">
            {host ? <span className="truncate text-caption text-text-muted">{host}</span> : null}
            {headline ? <span className="truncate text-body-medium text-text">{headline}</span> : <span className="my-1 h-2 w-2/3 rounded-full bg-chip" />}
            {description ? <span className="truncate text-small text-text-secondary">{description}</span> : null}
          </span>
          {m.callToAction ? (
            <Button size="sm" tabIndex={-1} className="pointer-events-none">
              {word('ads.editor.cta', m.callToAction)}
            </Button>
          ) : null}
        </footer>
      )}
    </article>
  );
}

function TallMock({ creative, pageName }: { creative: CreativeInput | undefined; pageName: string }) {
  const word = useWord();
  const { t } = useApp();
  const fill = useFilled();
  const m = modelOf(creative);
  const picture = m.carousel ? (m.cards[0]?.mediaUrl ?? null) : m.mediaUrl;
  const text = fill(m.texts.find((x) => x.trim() !== '') ?? '');
  return (
    <article className="light relative mx-auto aspect-9/16 w-full max-w-64 overflow-hidden rounded-lg border border-border bg-text" data-testid="ads-editor-preview-tall">
      <Picture url={picture} className="absolute inset-0 h-full" />
      <div className="absolute inset-x-0 top-0 flex items-center gap-2 bg-text/40 p-2">
        <Avatar name={pageName} size={22} />
        <span className="flex min-w-0 flex-col">
          <span className="truncate text-small-medium text-surface">{pageName}</span>
          <span className="text-caption text-surface">{t('ads.editor.sponsored')}</span>
        </span>
      </div>
      <div className="absolute inset-x-0 bottom-0 flex flex-col gap-2 bg-text/50 p-3">
        {text ? <p className="line-clamp-2 text-small text-surface">{text}</p> : null}
        <span className="inline-flex h-control items-center justify-center rounded-full bg-surface px-3 text-control text-text">{m.callToAction ? word('ads.editor.cta', m.callToAction) : t('ads.editor.swipe')}</span>
      </div>
    </article>
  );
}
