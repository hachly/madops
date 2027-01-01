// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Popover, PopoverContent, PopoverTrigger, cn } from '@mados/ui';
import { EditorContent, useEditor, useEditorState, type Editor } from '@tiptap/react';
import ImageExtension from '@tiptap/extension-image';
import StarterKit from '@tiptap/starter-kit';
import { Bold, Heading2, Heading3, Image, Italic, Link2, List, ListOrdered, Quote, Redo2, Undo2, type LucideIcon } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { MediaPicker } from '../../money/media-picker.tsx';
import { LinkField } from '../../shared/link-field.tsx';

const PROSE =
  'text-body text-text outline-none [&_a]:text-text-accent [&_a]:underline [&_blockquote]:border-s-2 [&_blockquote]:border-border-strong [&_blockquote]:ps-3 [&_blockquote]:text-text-secondary [&_h2]:mt-4 [&_h2]:text-title-md [&_h3]:mt-3 [&_h3]:text-title-sm [&_img]:max-w-full [&_img]:rounded-md [&_li]:ms-5 [&_ol]:list-decimal [&_p]:my-2 [&_ul]:list-disc';
const CONTENT = `min-h-64 rounded-b-md px-4 py-3 ${PROSE}`;

const extensions = () => [StarterKit.configure({ heading: { levels: [2, 3] }, link: { openOnClick: false } }), ImageExtension];

export function RichTextView({ html, label, className }: { html: string; label: string; className?: string }) {
  const editor = useEditor(
    {
      extensions: extensions(),
      content: html,
      editable: false,
      editorProps: { attributes: { class: cn(PROSE, className), 'aria-label': label, 'data-testid': 'rich-text-view' } },
      immediatelyRender: true,
    },
    [html, label, className],
  );
  return <EditorContent editor={editor} />;
}

function ToolButton({ editor, word, icon, active, run }: { editor: Editor; word: MessageKey; icon: LucideIcon; active: boolean; run: (editor: Editor) => void }) {
  const { t } = useApp();
  return (
    <Button size="icon-sm" variant={active ? 'secondary' : 'ghost'} aria-label={t(word)} aria-pressed={active} onClick={() => run(editor)}>
      <Icon icon={icon} size="sm" />
    </Button>
  );
}

export function LinkButton({ editor, active }: { editor: Editor; active: boolean }) {
  const { t } = useApp();
  const [open, setOpen] = useState(false);
  const [href, setHref] = useState('');
  const apply = () => {
    const url = href.trim();
    const chain = editor.chain().focus().extendMarkRange('link');
    if (url) chain.setLink({ href: url }).run();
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
        <Button size="icon-sm" variant={active ? 'secondary' : 'ghost'} aria-label={t('helpdesk.editor.link')} title={t('helpdesk.editor.link')}>
          <Icon icon={Link2} size="sm" />
        </Button>
      </PopoverTrigger>
      <PopoverContent className="flex gap-2" aria-label={t('helpdesk.editor.link')}>
        <LinkField label={t('helpdesk.editor.linkAddress')} value={href} onChange={setHref} />
        <Button size="sm" variant="primary" onClick={apply}>
          {t('helpdesk.editor.linkApply')}
        </Button>
      </PopoverContent>
    </Popover>
  );
}

export function RichText({
  value,
  onChange,
  label,
  className,
  editorRef,
}: {
  value: string;
  onChange: (html: string) => void;
  label: string;
  className?: string;
  editorRef?: { current: Editor | null };
}) {
  const { t } = useApp();
  const [picking, setPicking] = useState(false);
  const editor = useEditor({
    extensions: extensions(),
    content: value,
    editorProps: { attributes: { class: CONTENT, 'aria-label': label, 'aria-multiline': 'true', role: 'textbox', 'data-testid': 'rich-text' } },
    onUpdate: ({ editor: e }) => onChange(e.getHTML()),
    immediatelyRender: true,
  });
  if (editorRef) editorRef.current = editor;
  useEffect(() => {
    if (editor && value !== editor.getHTML()) editor.commands.setContent(value, { emitUpdate: false });
  }, [editor, value]);
  const state = useEditorState({
    editor,
    selector: ({ editor: e }) =>
      e
        ? {
            bold: e.isActive('bold'),
            italic: e.isActive('italic'),
            h2: e.isActive('heading', { level: 2 }),
            h3: e.isActive('heading', { level: 3 }),
            bullet: e.isActive('bulletList'),
            ordered: e.isActive('orderedList'),
            quote: e.isActive('blockquote'),
          }
        : null,
  });
  if (!editor || !state) return null;
  return (
    <div className={cn('flex flex-col rounded-md border border-border-control bg-surface', className)}>
      <div role="toolbar" aria-label={t('helpdesk.editor.toolbar')} className="flex flex-wrap items-center gap-0.5 border-b border-border px-2 py-1">
        <ToolButton editor={editor} word="helpdesk.editor.h2" icon={Heading2} active={state.h2} run={(e) => e.chain().focus().toggleHeading({ level: 2 }).run()} />
        <ToolButton editor={editor} word="helpdesk.editor.h3" icon={Heading3} active={state.h3} run={(e) => e.chain().focus().toggleHeading({ level: 3 }).run()} />
        <ToolButton editor={editor} word="helpdesk.editor.bold" icon={Bold} active={state.bold} run={(e) => e.chain().focus().toggleBold().run()} />
        <ToolButton editor={editor} word="helpdesk.editor.italic" icon={Italic} active={state.italic} run={(e) => e.chain().focus().toggleItalic().run()} />
        <ToolButton editor={editor} word="helpdesk.editor.bullets" icon={List} active={state.bullet} run={(e) => e.chain().focus().toggleBulletList().run()} />
        <ToolButton editor={editor} word="helpdesk.editor.numbers" icon={ListOrdered} active={state.ordered} run={(e) => e.chain().focus().toggleOrderedList().run()} />
        <ToolButton editor={editor} word="helpdesk.editor.quote" icon={Quote} active={state.quote} run={(e) => e.chain().focus().toggleBlockquote().run()} />
        <LinkButton editor={editor} active={editor.isActive('link')} />
        <Button size="icon-sm" variant="ghost" aria-label={t('helpdesk.editor.image')} onClick={() => setPicking(true)}>
          <Icon icon={Image} size="sm" />
        </Button>
        <span className="mx-1 h-5 w-px bg-border" />
        <ToolButton editor={editor} word="helpdesk.editor.undo" icon={Undo2} active={false} run={(e) => e.chain().focus().undo().run()} />
        <ToolButton editor={editor} word="helpdesk.editor.redo" icon={Redo2} active={false} run={(e) => e.chain().focus().redo().run()} />
      </div>
      <EditorContent editor={editor} />
      <MediaPicker
        open={picking}
        onOpenChange={setPicking}
        accept="image/*"
        onPick={(files) => {
          let chain = editor.chain().focus();
          for (const file of files) chain = chain.setImage({ src: file.url, alt: file.name });
          chain.run();
        }}
      />
    </div>
  );
}
