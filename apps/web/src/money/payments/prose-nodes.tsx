// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { cn, Icon } from '@mados/ui';
import { Extension, Node, mergeAttributes, NodeViewWrapper, ReactNodeViewRenderer, type NodeViewProps } from '@tiptap/react';
import { Plugin, PluginKey } from '@tiptap/pm/state';
import { Decoration, DecorationSet } from '@tiptap/pm/view';
import { Braces, Calendar, CheckSquare, ChevronDown, PenLine, Signature, Type, type LucideIcon } from 'lucide-react';
import { createContext, useContext } from 'react';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { fillableOf, mergeLabel, roleColour, type FillKind } from './prose.ts';

export interface EditorWorld {
  roles: readonly string[];
  items: readonly { description: string; quantity: number }[];
  labels: ReadonlyMap<string, string>;
}
export const EditorWorldContext = createContext<EditorWorld>({ roles: [], items: [], labels: new Map() });

function MergeFieldChip({ node, selected }: NodeViewProps) {
  const world = useContext(EditorWorldContext);
  const path = typeof node.attrs['path'] === 'string' ? node.attrs['path'] : '';
  return (
    <NodeViewWrapper as="span" data-testid="merge-chip" data-path={path} title={`{{${path}}}`} className={cn('mx-0.5 inline-flex items-center gap-0.5 rounded-sm bg-accent-soft px-1 align-baseline text-small text-text-accent', selected && 'ring-2 ring-focus')}>
      <Icon icon={Braces} size="sm" />
      {world.labels.get(path) ?? mergeLabel(path)}
    </NodeViewWrapper>
  );
}

export const MergeFieldNode = Node.create({
  name: 'mergeField',
  group: 'inline',
  inline: true,
  atom: true,
  selectable: true,
  draggable: true,
  addAttributes() {
    return { path: { default: '' }, fallback: { default: null } };
  },
  parseHTML() {
    return [{ tag: 'span[data-merge-field-chip]' }];
  },
  renderHTML({ HTMLAttributes }) {
    return ['span', mergeAttributes(HTMLAttributes, { 'data-merge-field-chip': '' })];
  },
  addNodeView() {
    return ReactNodeViewRenderer(MergeFieldChip);
  },
});

export const KIND_ICONS: Readonly<Record<FillKind, LucideIcon>> = { signature: Signature, initials: PenLine, date: Calendar, text: Type, checkbox: CheckSquare, dropdown: ChevronDown };

function FillableChip({ node, selected }: NodeViewProps) {
  const { t } = useApp();
  const world = useContext(EditorWorldContext);
  const f = fillableOf(node.attrs);
  const name = f.label.trim() || t(`money.docEditor.kind.${f.kind}` as MessageKey);
  return (
    <NodeViewWrapper
      as="span"
      data-drag-handle=""
      data-testid="fillable-chip"
      data-kind={f.kind}
      data-role={f.role}
      className={cn(
        'mx-0.5 inline-flex cursor-grab items-center gap-1 rounded-sm px-1.5 align-baseline text-small font-medium',
        f.kind === 'signature' ? 'min-w-40 py-1.5' : 'py-0.5',
        roleColour(world.roles, f.role),
        selected && 'ring-2 ring-focus',
      )}
    >
      <Icon icon={KIND_ICONS[f.kind]} size="sm" />
      <span>{name}</span>
      <span className="opacity-70">· {f.role}</span>
      {f.required ? <span aria-label={t('money.docEditor.required')}>*</span> : null}
    </NodeViewWrapper>
  );
}

export const FillableNode = Node.create({
  name: 'fillable',
  group: 'inline',
  inline: true,
  atom: true,
  selectable: true,
  draggable: true,
  addAttributes() {
    return {
      id: { default: null },
      kind: { default: 'text' },
      role: { default: 'Client' },
      required: { default: true },
      label: { default: '' },
      options: { default: [] },
    };
  },
  parseHTML() {
    return [{ tag: 'span[data-fillable]' }];
  },
  renderHTML({ HTMLAttributes }) {
    return ['span', mergeAttributes(HTMLAttributes, { 'data-fillable': '' })];
  },
  addNodeView() {
    return ReactNodeViewRenderer(FillableChip);
  },
});

function PageBreakView({ selected }: NodeViewProps) {
  const { t } = useApp();
  return (
    <NodeViewWrapper data-testid="page-break" className={cn('my-4 flex items-center gap-2 text-caption text-text-muted', selected && 'text-text-accent')}>
      <span className="h-px flex-1 border-t border-dashed border-border-strong" />
      {t('money.docEditor.pageBreak')}
      <span className="h-px flex-1 border-t border-dashed border-border-strong" />
    </NodeViewWrapper>
  );
}

export const PageBreakNode = Node.create({
  name: 'pageBreak',
  group: 'block',
  atom: true,
  selectable: true,
  draggable: true,
  parseHTML() {
    return [{ tag: 'div[data-page-break]' }];
  },
  renderHTML({ HTMLAttributes }) {
    return ['div', mergeAttributes(HTMLAttributes, { 'data-page-break': '' })];
  },
  addNodeView() {
    return ReactNodeViewRenderer(PageBreakView);
  },
});

function LineItemsView({ selected }: NodeViewProps) {
  const { t } = useApp();
  const world = useContext(EditorWorldContext);
  return (
    <NodeViewWrapper data-testid="line-items" className={cn('my-3 rounded-sm border border-border', selected && 'ring-2 ring-focus')}>
      <div className="flex justify-between gap-2 border-b border-border bg-surface-subtle px-3 py-1.5 text-small font-medium text-text-secondary">
        <span>{t('money.docEditor.item')}</span>
        <span>{t('money.docEditor.qty')}</span>
      </div>
      {world.items.length === 0 ? (
        <p className="px-3 py-2 text-small text-text-muted">{t('money.docEditor.noItems')}</p>
      ) : (
        world.items.map((item, i) => (
          <div key={i} className="flex justify-between gap-2 px-3 py-1.5 text-small">
            <span>{item.description || t('money.docEditor.item')}</span>
            <span className="tabular-nums">{item.quantity}</span>
          </div>
        ))
      )}
    </NodeViewWrapper>
  );
}

export const LineItemsNode = Node.create({
  name: 'lineItems',
  group: 'block',
  atom: true,
  selectable: true,
  draggable: true,
  parseHTML() {
    return [{ tag: 'div[data-line-items]' }];
  },
  renderHTML({ HTMLAttributes }) {
    return ['div', mergeAttributes(HTMLAttributes, { 'data-line-items': '' })];
  },
  addNodeView() {
    return ReactNodeViewRenderer(LineItemsView);
  },
});

function TotalsView({ selected }: NodeViewProps) {
  const { t } = useApp();
  return (
    <NodeViewWrapper data-testid="totals" className={cn('my-2 ms-auto flex w-56 flex-col gap-1 rounded-sm border border-border px-3 py-2 text-small', selected && 'ring-2 ring-focus')}>
      <span className="flex justify-between text-text-secondary">
        {t('money.docEditor.subtotal')} <span>…</span>
      </span>
      <span className="flex justify-between font-medium">
        {t('money.docEditor.total')} <span>…</span>
      </span>
    </NodeViewWrapper>
  );
}

export const TotalsNode = Node.create({
  name: 'totals',
  group: 'block',
  atom: true,
  selectable: true,
  draggable: true,
  parseHTML() {
    return [{ tag: 'div[data-totals]' }];
  },
  renderHTML({ HTMLAttributes }) {
    return ['div', mergeAttributes(HTMLAttributes, { 'data-totals': '' })];
  },
  addNodeView() {
    return ReactNodeViewRenderer(TotalsView);
  },
});

const MERGE = /\{\{[^{}]+\}\}/g;

export const MergeChips = Extension.create({
  name: 'mergeChips',
  addProseMirrorPlugins() {
    return [
      new Plugin({
        key: new PluginKey('mergeChips'),
        props: {
          decorations(state) {
            const found: Decoration[] = [];
            state.doc.descendants((node, pos) => {
              if (!node.isText || !node.text) return;
              for (const m of node.text.matchAll(MERGE)) {
                const from = pos + (m.index ?? 0);
                found.push(Decoration.inline(from, from + m[0].length, { class: 'rounded-sm bg-chip px-0.5 font-mono text-mono-meta text-text-accent', 'data-merge-field': '' }));
              }
            });
            return DecorationSet.create(state.doc, found);
          },
        },
      }),
    ];
  },
});
