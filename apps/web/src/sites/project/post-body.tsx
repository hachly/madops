// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, cn, Icon, Input, Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger } from '@mados/ui';
import { ArrowDown, ArrowUp, ImagePlus, MoreHorizontal, Plus, Trash2 } from 'lucide-react';
import { useRef, useState } from 'react';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { MediaPicker } from '../../money/media-picker.tsx';
import { takenBack, type BlockWords } from '../../shared/replace-undo.ts';
import { WriteWithAi, type WriteAdapter } from '../../shared/write-with-ai.tsx';
import type { SiteNode } from '../types.ts';
import { LinkField } from '../../shared/link-field.tsx';

const WRAPPERS: ReadonlySet<string> = new Set(['section', 'container']);

export const WRITABLE = ['heading', 'text', 'image', 'video', 'button', 'divider', 'html'] as const;
type Writable = (typeof WRITABLE)[number];

export interface BodyBlock {
  key: string;
  group: number;
  node: SiteNode;
}

export interface BodyDraft {
  blocks: BodyBlock[];
  wrappers: (Omit<SiteNode, 'children'> | null)[];
}

let made = 0;
const keyOf = () => `b${(made++).toString(36)}`;

export function draftOf(body: readonly SiteNode[]): BodyDraft {
  const blocks: BodyBlock[] = [];
  const wrappers: BodyDraft['wrappers'] = [];
  for (const node of body) {
    const group = wrappers.length;
    if (WRAPPERS.has(node.type)) {
      const { children, ...wrapper } = node;
      wrappers.push(wrapper);
      for (const child of children ?? []) blocks.push({ key: keyOf(), group, node: child });
    } else {
      wrappers.push(null);
      blocks.push({ key: keyOf(), group, node });
    }
  }
  return { blocks, wrappers };
}

export function bodyOf(draft: BodyDraft): SiteNode[] {
  const out: SiteNode[] = [];
  const used = new Set<number>();
  let run: { group: number; nodes: SiteNode[] } | null = null;
  const close = () => {
    if (!run) return;
    const wrapper = draft.wrappers[run.group] ?? null;
    if (wrapper === null) for (const node of run.nodes) out.push(node);
    else {
      const again = used.has(run.group);
      const props = again && wrapper.props ? Object.fromEntries(Object.entries(wrapper.props).filter(([k]) => k !== 'id')) : wrapper.props;
      out.push({ type: wrapper.type, ...(props ? { props } : {}), children: run.nodes });
    }
    used.add(run.group);
    run = null;
  };
  for (const block of draft.blocks) {
    if (run && run.group !== block.group) close();
    if (!run) run = { group: block.group, nodes: [] };
    run.nodes.push(block.node);
  }
  close();
  return out;
}

function starter(type: Writable): SiteNode {
  switch (type) {
    case 'heading':
      return { type, props: { text: '', level: 2 } };
    case 'image':
      return { type, props: { src: '' } };
    case 'video':
      return { type, props: { src: '' } };
    case 'button':
      return { type, props: { text: '', href: '' } };
    case 'divider':
      return { type };
    case 'html':
      return { type, props: { html: '' } };
    default:
      return { type: 'text', props: { text: '' } };
  }
}

const str = (value: unknown) => (typeof value === 'string' ? value : '');

const WORDS: ReadonlySet<string> = new Set(['heading', 'text']);
const plainOf = (node: SiteNode): string => {
  const text = str(node.props?.['text']).trim();
  if (text === '' || node.type !== 'heading') return text;
  return `${'#'.repeat(Math.min(4, Math.max(2, Number(node.props?.['level'] ?? 2))))} ${text}`;
};
const textBlocks = (text: string): SiteNode[] =>
  text
    .split(/\n\s*\n/)
    .map((p) => p.trim())
    .filter((p) => p !== '')
    .map((p) => {
      const heading = /^(#{1,6})\s+(.+)$/.exec(p);
      if (heading && !p.includes('\n')) return { type: 'heading', props: { text: (heading[2] ?? '').trim(), level: Math.min(4, Math.max(2, (heading[1] ?? '').length)) } };
      return { type: 'text', props: { text: p } };
    });

const BLOCKS: BlockWords<BodyBlock> = {
  same: (a, b) => a.key === b.key && JSON.stringify(a.node) === JSON.stringify(b.node),
  words: ({ node }) => (WORDS.has(node.type) ? str(node.props?.['text']) : null),
  cut: (block, from, to) => ({ ...block, node: { ...block.node, props: { ...block.node.props, text: str(block.node.props?.['text']).slice(from, to).trim() } } }),
};

export function PostBody({ draft, onChange }: { draft: BodyDraft; onChange: (draft: BodyDraft) => void }) {
  const { t } = useApp();
  const { blocks } = draft;
  const set = (next: BodyBlock[], wrappers = draft.wrappers) => onChange({ blocks: next, wrappers });
  const [focus, setFocus] = useState<string | null>(null);
  const list = useRef<HTMLOListElement>(null);
  const added = useRef<string | null>(null);
  const write = (e: Event) => {
    if (added.current === null) return;
    e.preventDefault();
    list.current?.querySelector<HTMLElement>(`[data-block="${added.current}"] :is(textarea, input)`)?.focus();
    added.current = null;
  };

  const place = (after: number, nodes: readonly SiteNode[]): BodyBlock[] => {
    const before = blocks[after];
    const last = blocks.at(-1);
    let wrappers = draft.wrappers;
    let group: number;
    if (before) group = before.group;
    else if (last) group = last.group;
    else {
      group = wrappers.length;
      wrappers = [...wrappers, { type: 'section' }];
    }
    const added = nodes.map((node): BodyBlock => ({ key: keyOf(), group, node }));
    const at = before ? after + 1 : blocks.length;
    set([...blocks.slice(0, at), ...added, ...blocks.slice(at)], wrappers);
    return added;
  };
  const insert = (after: number, type: Writable) => {
    const [block] = place(after, [starter(type)]);
    if (!block) return;
    setFocus(block.key);
    added.current = block.key;
  };
  const writer: WriteAdapter = {
    read: () =>
      blocks
        .filter((b) => WORDS.has(b.node.type))
        .map((b) => plainOf(b.node))
        .filter((text) => text !== '')
        .join('\n\n'),
    insert: (text) => {
      place(blocks.length - 1, textBlocks(text));
    },
    replace: (text) => {
      const first = blocks.findIndex((b) => WORDS.has(b.node.type));
      const at = blocks[first];
      if (!at) {
        place(blocks.length - 1, textBlocks(text));
        return null;
      }
      const added = textBlocks(text).map((node): BodyBlock => ({ key: keyOf(), group: at.group, node }));
      const next = blocks.flatMap((b, i) => (i === first ? added : WORDS.has(b.node.type) ? [] : [b]));
      set(next);
      return { before: blocks, after: next };
    },
    undo: ({ before, after }) => set(takenBack(before as BodyBlock[], after as BodyBlock[], blocks, BLOCKS)),
  };
  const move = (i: number, by: -1 | 1) => {
    const j = i + by;
    const moving = blocks[i];
    const other = blocks[j];
    if (!moving || !other) return;
    const next = [...blocks];
    next[j] = moving;
    next[i] = other;
    const neighbour = next[j - 1] ?? other;
    next[j] = { ...moving, group: neighbour.group };
    set(next);
  };
  const remove = (i: number) => set(blocks.filter((_, k) => k !== i));
  const change = (i: number, props: Record<string, unknown>) => set(blocks.map((b, k) => (k === i ? { ...b, node: { ...b.node, props } } : b)));

  const addMenu = (after: number, label: string, testId: string, variant: 'ghost' | 'secondary' = 'ghost') => (
    <Menu>
      <MenuTrigger asChild>
        <Button size="sm" variant={variant} className="self-start" data-testid={testId}>
          <Icon icon={Plus} size="sm" />
          {label}
        </Button>
      </MenuTrigger>
      <MenuContent align="start" onCloseAutoFocus={write}>
        {WRITABLE.map((type) => (
          <MenuItem key={type} onSelect={() => insert(after, type)} data-testid={`post-add-${type}`}>
            {t(`sites.postBody.type.${type}` as MessageKey)}
          </MenuItem>
        ))}
      </MenuContent>
    </Menu>
  );

  return (
    <div className="flex flex-col gap-1" data-testid="post-body">
      <ol ref={list} className="flex flex-col gap-1">
        {blocks.map((block, i) => (
          <li key={block.key} className="group relative flex items-start gap-1 rounded-md" data-testid="post-block" data-block={block.key} data-block-type={block.node.type}>
            <div className="min-w-0 flex-1">
              <BlockEditor node={block.node} autoFocus={focus === block.key} onChange={(props) => change(i, props)} />
            </div>
            <div className="flex shrink-0 items-center opacity-100 transition-opacity md:opacity-0 md:group-focus-within:opacity-100 md:group-hover:opacity-100">
              <Menu>
                <MenuTrigger asChild>
                  <Button size="icon-sm" variant="ghost" aria-label={t('sites.postBody.blockActions', { n: i + 1 })} data-testid="post-block-actions">
                    <Icon icon={MoreHorizontal} size="sm" />
                  </Button>
                </MenuTrigger>
                <MenuContent align="end" onCloseAutoFocus={write}>
                  {block.node.type === 'heading'
                    ? ([2, 3, 4] as const).map((level) => (
                        <MenuItem key={level} disabled={Number(block.node.props?.['level'] ?? 1) === level} onSelect={() => change(i, { ...(block.node.props ?? {}), level })}>
                          {t('sites.postBody.level', { level })}
                        </MenuItem>
                      ))
                    : null}
                  {block.node.type === 'heading' ? <MenuSeparator /> : null}
                  <MenuItem disabled={i === 0} onSelect={() => move(i, -1)} data-testid="post-block-up">
                    <Icon icon={ArrowUp} size="sm" />
                    {t('sites.postBody.moveUp')}
                  </MenuItem>
                  <MenuItem disabled={i === blocks.length - 1} onSelect={() => move(i, 1)} data-testid="post-block-down">
                    <Icon icon={ArrowDown} size="sm" />
                    {t('sites.postBody.moveDown')}
                  </MenuItem>
                  <MenuSeparator />
                  {WRITABLE.map((type) => (
                    <MenuItem key={type} onSelect={() => insert(i, type)}>
                      <Icon icon={Plus} size="sm" />
                      {t('sites.postBody.addBelow', { type: t(`sites.postBody.type.${type}` as MessageKey) })}
                    </MenuItem>
                  ))}
                  <MenuSeparator />
                  <MenuItem className="text-danger" onSelect={() => remove(i)} data-testid="post-block-delete">
                    <Icon icon={Trash2} size="sm" />
                    {t('sites.postBody.remove')}
                  </MenuItem>
                </MenuContent>
              </Menu>
            </div>
          </li>
        ))}
      </ol>
      <div className="flex flex-wrap items-center gap-1">
        {addMenu(blocks.length - 1, t('sites.postBody.add'), 'post-add', blocks.length === 0 ? 'secondary' : 'ghost')}
        <WriteWithAi adapter={writer} example={t('sites.postBody.writeAiExample')} place={{ kind: 'blog-post' }} testId="post-write-ai" />
      </div>
    </div>
  );
}

const INLINE = 'w-full resize-none rounded-md border border-transparent bg-transparent px-2 py-1 text-text field-sizing-content hover:border-border focus:border-border-strong focus:bg-surface';

function BlockEditor({ node, autoFocus, onChange }: { node: SiteNode; autoFocus: boolean; onChange: (props: Record<string, unknown>) => void }) {
  const { t } = useApp();
  const [picking, setPicking] = useState(false);
  const props = node.props ?? {};
  const put = (name: string, value: string) => {
    const next = { ...props };
    if (value === '') delete next[name];
    else next[name] = value;
    onChange(next);
  };
  switch (node.type) {
    case 'heading': {
      const level = Number(props['level'] ?? 1);
      return (
        <textarea
          rows={1}
          autoFocus={autoFocus}
          aria-label={t('sites.postBody.level', { level })}
          placeholder={t('sites.postBody.headingHint')}
          className={cn(INLINE, level <= 2 ? 'text-title-lg' : level === 3 ? 'text-title-md' : 'text-title-sm')}
          value={str(props['text'])}
          onChange={(e) => onChange({ ...props, text: e.target.value.replace(/\n/g, ' ') })}
          data-testid="post-block-heading"
        />
      );
    }
    case 'text':
      return (
        <textarea
          rows={2}
          autoFocus={autoFocus}
          aria-label={t('sites.postBody.type.text')}
          placeholder={t('sites.postBody.textHint')}
          className={cn(INLINE, 'min-h-control text-body')}
          value={str(props['text'])}
          onChange={(e) => onChange({ ...props, text: e.target.value })}
          data-testid="post-block-text"
        />
      );
    case 'image': {
      const src = str(props['src']);
      return (
        <div className="flex flex-col gap-2 rounded-md border border-border p-2">
          {src ? <img src={src} alt={str(props['alt'])} className="max-h-80 w-full rounded-md bg-surface-subtle object-contain" /> : null}
          <div className="flex items-center gap-2">
            <Input type="url" autoFocus={autoFocus} aria-label={t('sites.postBody.imageAddress')} placeholder={t('sites.postBody.imageAddress')} value={src} onChange={(e) => put('src', e.target.value.trim())} data-testid="post-block-image" />
            <Button size="icon-sm" aria-label={t('sites.postBody.chooseImage')} onClick={() => setPicking(true)}>
              <Icon icon={ImagePlus} size="sm" />
            </Button>
          </div>
          <Input aria-label={t('sites.postBody.alt')} placeholder={t('sites.postBody.alt')} value={str(props['alt'])} onChange={(e) => put('alt', e.target.value)} />
          <MediaPicker
            open={picking}
            onOpenChange={setPicking}
            accept="image/*"
            onPick={(files) => {
              const file = files[0];
              if (file) put('src', file.url);
              setPicking(false);
            }}
          />
        </div>
      );
    }
    case 'video':
      return (
        <div className="flex flex-col gap-2 rounded-md border border-border p-2">
          <Input type="url" autoFocus={autoFocus} aria-label={t('sites.postBody.videoAddress')} placeholder={t('sites.postBody.videoHint')} value={str(props['src'])} onChange={(e) => put('src', e.target.value.trim())} data-testid="post-block-video" />
          <Input aria-label={t('sites.postBody.videoTitle')} placeholder={t('sites.postBody.videoTitle')} value={str(props['title'])} onChange={(e) => put('title', e.target.value)} />
        </div>
      );
    case 'button':
      return (
        <div className="flex flex-col gap-2 rounded-md border border-border p-2 sm:flex-row">
          <Input autoFocus={autoFocus} aria-label={t('sites.postBody.buttonText')} placeholder={t('sites.postBody.buttonText')} value={str(props['text'])} onChange={(e) => put('text', e.target.value)} data-testid="post-block-button" />
          <LinkField label={t('sites.postBody.buttonLink')} value={str(props['href'])} onChange={(url) => put('href', url.trim())} />
        </div>
      );
    case 'divider':
      return (
        <div className="px-2 py-3" role="separator" aria-label={t('sites.postBody.type.divider')}>
          <hr className="border-border-strong" />
        </div>
      );
    case 'html':
      return (
        <textarea
          rows={4}
          autoFocus={autoFocus}
          aria-label={t('sites.postBody.type.html')}
          placeholder={t('sites.postBody.htmlHint')}
          className="w-full resize-y rounded-md border border-border-strong bg-surface px-2.5 py-2 font-mono text-mono text-text field-sizing-content"
          value={str(props['html'])}
          onChange={(e) => onChange({ ...props, html: e.target.value })}
          data-testid="post-block-html"
        />
      );
    default:
      return <KeptBlock node={node} />;
  }
}

const KEPT: ReadonlySet<string> = new Set(['spacer', 'form', 'columns', 'column', 'section', 'container', 'menu', 'countdown', 'posts', 'products', 'block', 'popup']);

function KeptBlock({ node }: { node: SiteNode }) {
  const { t } = useApp();
  const name = node.type.startsWith('custom/') ? node.type.slice('custom/'.length) : KEPT.has(node.type) ? t(`sites.postBody.kept.${node.type}` as MessageKey) : node.type;
  return (
    <div className="flex items-center gap-2 rounded-md border border-dashed border-border-strong px-3 py-2 text-small text-text-muted" data-testid="post-block-kept">
      <span className="text-body-medium text-text">{name}</span>
    </div>
  );
}
