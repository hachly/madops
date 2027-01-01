// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Input, Popover, PopoverContent, PopoverTrigger, cn } from '@mados/ui';
import { Editor, EditorContent, Mark, useEditor, useEditorState } from '@tiptap/react';
import StarterKit from '@tiptap/starter-kit';
import { Baseline, Bold, Italic, Link2, List, ListOrdered, Quote, RemoveFormatting, Strikethrough, Underline, type LucideIcon } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';

const PROSE =
  'min-h-16 contain-paint px-3 py-2 text-message text-text outline-none [&_a]:text-text-accent [&_a]:underline [&_blockquote]:border-s-2 [&_blockquote]:border-border-strong [&_blockquote]:ps-3 [&_blockquote]:text-text-secondary [&_li]:ms-5 [&_ol]:list-decimal [&_p]:my-0.5 [&_ul]:list-disc';

export type EmailEditorHandle = Editor;

const TextColour = Mark.create({
  name: 'textColour',
  addAttributes: () => ({ colour: { parseHTML: (el: HTMLElement) => el.dataset['colour'], renderHTML: ({ colour }: { colour?: string }) => ({ 'data-colour': colour, style: `color: ${colour ?? ''}` }) } }),
  parseHTML: () => [{ tag: 'span[data-colour]', getAttrs: (el) => (/^#[0-9a-f]{6}$/i.test(el.dataset['colour'] ?? '') ? null : false) }],
  renderHTML: ({ HTMLAttributes }) => ['span', HTMLAttributes, 0],
});

const EXTENSIONS = [StarterKit.configure({ heading: false, codeBlock: false, horizontalRule: false, link: { openOnClick: false, autolink: true } }), TextColour];

export const linesHtml = (text: string): string =>
  text
    .split('\n')
    .map((line) => `<p>${line.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')}</p>`)
    .join('');

export function asWritten(html: string): string {
  const editor = new Editor({ extensions: EXTENSIONS, content: html });
  const out = editor.getHTML();
  editor.destroy();
  return out;
}

export function textOf(editor: Editor): string {
  const lines: string[] = [];
  type Doc = Editor['state']['doc'];
  const walk = (node: Doc, first: string, rest: string) => {
    let lead = first;
    node.forEach((child) => {
      const name = child.type.name;
      if (child.isTextblock) lines.push(`${lead}${child.textBetween(0, child.content.size, null, '\n')}`);
      else if (name === 'bulletList' || name === 'orderedList') {
        const start = Number(child.attrs['start'] ?? 1);
        child.forEach((item, _offset, i) => {
          const marker = name === 'bulletList' ? '- ' : `${String(start + i)}. `;
          walk(item, `${rest}${marker}`, `${rest}${' '.repeat(marker.length)}`);
        });
      } else if (name === 'blockquote') walk(child, `${lead}> `, `${rest}> `);
      else walk(child, lead, rest);
      lead = rest;
    });
  };
  walk(editor.state.doc, '', '');
  return lines.join('\n');
}

export function EmailEditor({
  initialText,
  label,
  placeholder,
  onChange,
  onSend,
  onReady,
  toolbar,
  initialHtml,
  readOnly = false,
  testId = 'composer-body',
}: {
  testId?: string;
  initialHtml?: string;
  readOnly?: boolean;
  toolbar: { position: 'top' | 'bottom'; className: string };
  initialText: string;
  label: string;
  placeholder: string;
  onChange: (text: string) => void;
  onSend: () => void;
  onReady: (editor: EmailEditorHandle | null) => void;
}) {
  const latest = useRef({ onChange, onSend });
  latest.current = { onChange, onSend };
  const editor = useEditor({
    extensions: EXTENSIONS,
    editable: !readOnly,
    content: initialHtml ?? linesHtml(initialText),
    editorProps: {
      attributes: { class: PROSE, 'aria-label': label, 'aria-multiline': 'true', role: 'textbox', 'data-testid': testId, 'data-editor': 'email' },
      handleKeyDown: (_view, event) => {
        if (event.key === 'Enter' && (event.metaKey || event.ctrlKey)) {
          event.preventDefault();
          latest.current.onSend();
          return true;
        }
        return false;
      },
    },
    onUpdate: ({ editor: e }) => latest.current.onChange(e.isEmpty ? '' : textOf(e)),
    immediatelyRender: true,
  });
  useEffect(() => {
    onReady(editor);
    return () => onReady(null);
  }, [editor, onReady]);
  const empty = useEditorState({ editor, selector: ({ editor: e }) => e?.isEmpty ?? true });
  const tools = editor && !readOnly ? <EmailToolbar editor={editor} className={toolbar.className} /> : null;
  return (
    <>
      {toolbar.position === 'top' ? tools : null}
      <div className="relative">
        {empty ? (
          <span aria-hidden className="pointer-events-none absolute start-3 top-2 text-message text-text-muted">
            {placeholder}
          </span>
        ) : null}
        <EditorContent editor={editor} />
      </div>
      {toolbar.position === 'bottom' ? tools : null}
    </>
  );
}

function ToolButton({ word, icon, active, run }: { word: MessageKey; icon: LucideIcon; active: boolean; run: () => void }) {
  const { t } = useApp();
  return (
    <Button size="icon-sm" variant={active ? 'secondary' : 'ghost'} className="pointer-coarse:size-control" aria-label={t(word)} title={t(word)} aria-pressed={active} onMouseDown={(e) => e.preventDefault()} onClick={run} data-testid={`format-${word.split('.').pop() ?? ''}`}>
      <Icon icon={icon} size="sm" />
    </Button>
  );
}

function LinkButton({ editor }: { editor: Editor }) {
  const { t } = useApp();
  const [open, setOpen] = useState(false);
  const [href, setHref] = useState('');
  const apply = () => {
    const url = href.trim();
    const chain = editor.chain().focus().extendMarkRange('link');
    if (url) chain.setLink({ href: /^([a-z][a-z0-9+.-]*:|\{\{)/i.test(url) ? url : `https://${url}` }).run();
    else chain.unsetLink().run();
    setOpen(false);
  };
  return (
    <Popover
      open={open}
      onOpenChange={(next) => {
        setOpen(next);
        if (next) setHref(String(editor.getAttributes('link')['href'] ?? ''));
      }}
    >
      <PopoverTrigger asChild>
        <Button size="icon-sm" variant={editor.isActive('link') ? 'secondary' : 'ghost'} className="pointer-coarse:size-control" aria-label={t('conversations.format.link')} title={t('conversations.format.link')} data-testid="format-link">
          <Icon icon={Link2} size="sm" />
        </Button>
      </PopoverTrigger>
      <PopoverContent align="start" className="flex gap-2" aria-label={t('conversations.format.link')}>
        <Input
          type="url"
          autoFocus
          aria-label={t('conversations.format.linkAddress')}
          placeholder={t('conversations.format.linkAddress')}
          value={href}
          onChange={(e) => setHref(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter') {
              e.preventDefault();
              apply();
            }
          }}
          data-testid="format-link-address"
        />
        <Button size="sm" variant="primary" onClick={apply} data-testid="format-link-apply">
          {t('conversations.format.linkApply')}
        </Button>
      </PopoverContent>
    </Popover>
  );
}

function ColourButton({ editor }: { editor: Editor }) {
  const { t } = useApp();
  const colour = useEditorState({ editor, selector: ({ editor: e }) => String(e.getAttributes('textColour')['colour'] ?? '') });
  return (
    <span className="relative inline-flex size-control-sm items-center justify-center rounded-md text-text-secondary focus-within:outline-2 focus-within:outline-focus hover:bg-hover pointer-coarse:size-control" title={t('conversations.format.colour')}>
      <Icon icon={Baseline} size="sm" {...(colour ? { style: { color: colour } } : {})} />
      <input
        type="color"
        aria-label={t('conversations.format.colour')}
        value={colour}
        onChange={(e) => editor.chain().setMark('textColour', { colour: e.target.value }).run()}
        className="absolute inset-0 size-full cursor-pointer opacity-0"
        data-testid="format-colour"
      />
    </span>
  );
}

function EmailToolbar({ editor, className }: { editor: Editor; className?: string }) {
  const { t } = useApp();
  const state = useEditorState({
    editor,
    selector: ({ editor: e }) => ({
      bold: e.isActive('bold'),
      italic: e.isActive('italic'),
      underline: e.isActive('underline'),
      strike: e.isActive('strike'),
      bullets: e.isActive('bulletList'),
      numbers: e.isActive('orderedList'),
      quote: e.isActive('blockquote'),
    }),
  });
  return (
    <div role="toolbar" aria-label={t('conversations.format.toolbar')} className={cn('flex flex-wrap items-center gap-0.5', className)} data-testid="email-toolbar">
      <ToolButton word="conversations.format.bold" icon={Bold} active={state.bold} run={() => editor.chain().focus().toggleBold().run()} />
      <ToolButton word="conversations.format.italic" icon={Italic} active={state.italic} run={() => editor.chain().focus().toggleItalic().run()} />
      <ToolButton word="conversations.format.underline" icon={Underline} active={state.underline} run={() => editor.chain().focus().toggleUnderline().run()} />
      <ToolButton word="conversations.format.strike" icon={Strikethrough} active={state.strike} run={() => editor.chain().focus().toggleStrike().run()} />
      <ToolButton word="conversations.format.bullets" icon={List} active={state.bullets} run={() => editor.chain().focus().toggleBulletList().run()} />
      <ToolButton word="conversations.format.numbers" icon={ListOrdered} active={state.numbers} run={() => editor.chain().focus().toggleOrderedList().run()} />
      <ToolButton word="conversations.format.quote" icon={Quote} active={state.quote} run={() => editor.chain().focus().toggleBlockquote().run()} />
      <LinkButton editor={editor} />
      <ColourButton editor={editor} />
      <ToolButton word="conversations.format.clear" icon={RemoveFormatting} active={false} run={() => editor.chain().focus().unsetAllMarks().clearNodes().run()} />
    </div>
  );
}
