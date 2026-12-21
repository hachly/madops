// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { cn, Icon, Tabs, TabsContent, TabsList, TabsTrigger } from '@mados/ui';
import { BadgeCheck, CircleHelp, Code, Columns2, Columns3, Columns4, Heading, Image, Minus, MoveVertical, PanelBottom, RectangleHorizontal, Share2, ShoppingBag, Square, Star, Type, Video, type LucideIcon } from 'lucide-react';
import type { ReactNode } from 'react';
import { useApp } from '../../app-context.tsx';
import type { Dragged } from './canvas.tsx';
import { LAYOUT_TYPES, layoutBlock, newBlock, type Block, type ComponentSpec } from './email-document.ts';

const ICONS: Readonly<Record<string, LucideIcon>> = {
  heading: Heading,
  text: Type,
  image: Image,
  button: RectangleHorizontal,
  divider: Minus,
  spacer: MoveVertical,
  social: Share2,
  footer: PanelBottom,
  html: Code,
  logo: BadgeCheck,
  'video-link': Video,
  products: ShoppingBag,
  review: Star,
  faq: CircleHelp,
};
const LAYOUT_ICONS: readonly LucideIcon[] = [Square, Columns2, Columns3, Columns4];

export interface ElementsPanelProps {
  specs: ComponentSpec[];
  label: (type: string) => string;
  starterProps: (type: string) => Record<string, unknown>;
  onAdd: (blocks: Block[]) => void;
  onDrag: (dragged: Dragged | null) => void;
  saved?: ReactNode;
}

export function ElementsPanel({ specs, label, starterProps, onAdd, onDrag, saved }: ElementsPanelProps) {
  const { t } = useApp();
  const blocks = specs.filter((s) => !LAYOUT_TYPES.has(s.type));
  const tile = (key: string, icon: LucideIcon, name: string, make: () => Block[], type: string) => (
    <button
      key={key}
      type="button"
      draggable
      className={cn('flex h-20 flex-col items-center justify-center gap-1.5 rounded-md border border-border bg-surface px-1 text-center text-caption text-text-secondary transition-colors', 'cursor-grab hover:border-accent hover:text-text active:cursor-grabbing focus-visible:outline-2 focus-visible:outline-focus')}
      onClick={() => onAdd(make())}
      onDragStart={(e) => {
        e.dataTransfer.setData('text/plain', name);
        e.dataTransfer.effectAllowed = 'copy';
        onDrag({ kind: 'new', type, blocks: make() });
      }}
      onDragEnd={() => onDrag(null)}
      aria-label={t('money.email.canvas.addTile', { block: name })}
      data-testid={`tile-${key}`}
    >
      <Icon icon={icon} size="md" />
      <span className="line-clamp-2">{name}</span>
    </button>
  );
  const elements = (
    <div className="flex flex-col gap-4 p-3">
      <section className="flex flex-col gap-2" aria-labelledby="email-tiles-layouts">
        <h3 id="email-tiles-layouts" className="text-caption-medium text-text-muted">
          {t('money.email.canvas.layouts')}
        </h3>
        <div className="grid grid-cols-2 gap-2">
          {LAYOUT_ICONS.map((icon, i) => tile(`layout-${i + 1}`, icon, t('money.email.canvas.columns', { count: i + 1 }), () => [layoutBlock(i + 1)], 'section'))}
        </div>
      </section>
      <section className="flex flex-col gap-2" aria-labelledby="email-tiles-blocks">
        <h3 id="email-tiles-blocks" className="text-caption-medium text-text-muted">
          {t('money.email.canvas.elements')}
        </h3>
        <div className="grid grid-cols-3 gap-2">{blocks.map((spec) => tile(spec.type, ICONS[spec.type] ?? Square, label(spec.type), () => [newBlock(spec, starterProps)], spec.type))}</div>
      </section>
    </div>
  );
  if (!saved) return <div data-testid="elements-panel">{elements}</div>;
  return (
    <Tabs defaultValue="elements" className="flex flex-col" data-testid="elements-panel">
      <TabsList className="mx-3 mt-3" aria-label={t('money.email.canvas.panel')}>
        <TabsTrigger value="elements" data-testid="elements-tab">
          {t('money.email.canvas.elements')}
        </TabsTrigger>
        <TabsTrigger value="saved" data-testid="saved-tab">
          {t('money.email.canvas.saved')}
        </TabsTrigger>
      </TabsList>
      <TabsContent value="elements">{elements}</TabsContent>
      <TabsContent value="saved">{saved}</TabsContent>
    </Tabs>
  );
}
