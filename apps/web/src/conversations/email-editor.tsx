// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Suspense, useState, type ComponentProps } from 'react';
import { preloadable } from '../routes/intent.ts';
import { prepareEmailField, type EmailField } from '../shared/email-editor/email-field.tsx';
import type { EmailChange, Way } from '../shared/email-editor/email-ways.tsx';
import type { EmailEditorHandle } from './rich-email.tsx';

export type { EmailEditorHandle };

export const htmlToSend = (editor: EmailEditorHandle | null) => (editor && !editor.isEmpty && editor.can().undo() ? editor.getHTML() : '');

export const addresses = (line: string | null): string[] =>
  (line ?? '').split(/[,;\n]+/).flatMap((part) => {
    const named = /<([^<>]+)>/.exec(part);
    return named?.[1] ? [named[1].trim()] : part.split(/\s+/);
  }).filter(Boolean);

const { View: Body, prepare } = preloadable(async () => (await import('./rich-email.tsx')).EmailEditor);

export const prepareEmail = () => {
  prepare();
  prepareEmailField();
};
export const prepareEmailCore = () => import('@tiptap/react').then(({ EditorContent }) => EditorContent);

export function EmailEditor(props: ComponentProps<typeof Body>) {
  return (
    <Suspense fallback={<div className="min-h-16" aria-busy />}>
      <Body {...props} />
    </Suspense>
  );
}

export const escapeText = (text: string) => text.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
export const paragraphsOf = (text: string) => text.split('\n').map((line) => `<p>${escapeText(line)}</p>`).join('');

export type Made = { html: string } | { emailTemplateId: string };

export function useMadeEmail(on: boolean, editor: EmailEditorHandle | null, body: string, setSubject: (subject: string) => void, start: Made | null = null) {
  const [kept, setMade] = useState(start);
  const [way, setWay] = useState<Way | null>(start && 'html' in start ? 'html' : null);
  const made = on ? kept : null;
  const clear = () => {
    setMade(null);
    setWay(null);
  };
  const html = made && 'html' in made ? made.html : '';
  const templateId = made && 'emailTemplateId' in made ? made.emailTemplateId : '';
  const open = (next: Way | null) => {
    setWay(next);
    if (next === 'write') {
      if (html && html !== editor?.getHTML()) editor?.commands.setContent(html, { emitUpdate: true });
      setMade(null);
    } else if (next === 'html' && !html && editor && !editor.isEmpty) setMade({ html: editor.getHTML() });
  };
  const onChange = (change: EmailChange) => {
    if ('html' in change || 'body' in change) editor?.commands.setContent(change.html ?? paragraphsOf(change.body ?? ''), { emitUpdate: true });
    setMade(change.emailTemplateId ? { emailTemplateId: change.emailTemplateId } : change.html ? { html: change.html } : null);
    if (change.html) setWay('html');
    if (change.subject) setSubject(change.subject);
  };
  return {
    made,
    clear,
    choosing: on && way === 'template' && templateId === '',
    byHand: !on || way === 'write' || (way === null && made === null),
    value: { body, html, previewText: '', emailTemplateId: templateId },
    field: { onChange, picked: [way, open] } satisfies Partial<ComponentProps<typeof EmailField>>,
  };
}
