// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon } from '@mados/ui';
import { Bold, Heading2, Italic, Link2, List, ListOrdered } from 'lucide-react';
import { useApp } from '../app-context.tsx';

const START = /^(?:#{1,3}|[*-]|\d+[.)])\s+/;

export function MarkdownTools({ field, onChange }: { field: () => HTMLTextAreaElement | null; onChange: (text: string) => void }) {
  const { t } = useApp();
  const change = (make: (text: string, start: number, end: number) => [text: string, start: number, end: number]) => () => {
    const el = field();
    if (!el) return;
    const [text, start, end] = make(el.value, el.selectionStart, el.selectionEnd);
    onChange(text);
    window.requestAnimationFrame(() => {
      el.focus();
      el.setSelectionRange(start, end);
    });
  };
  const around = (mark: string) =>
    change((text, start, end) => [`${text.slice(0, start)}${mark}${text.slice(start, end)}${mark}${text.slice(end)}`, start + mark.length, end + mark.length]);
  const before = (mark: (i: number) => string) =>
    change((text, start, end) => {
      const from = text.lastIndexOf('\n', start - 1) + 1;
      const next = text.indexOf('\n', end);
      const to = next < 0 ? text.length : next;
      const lines = text.slice(from, to).split('\n');
      const marked = lines.every((line, i) => line.startsWith(mark(i)));
      const out = lines.map((line, i) => `${marked ? '' : mark(i)}${line.replace(START, '')}`).join('\n');
      return [`${text.slice(0, from)}${out}${text.slice(to)}`, from + out.length, from + out.length];
    });
  const link = change((text, start, end) => {
    const label = text.slice(start, end) || t('helpdesk.editor.link');
    const at = start + label.length + 3;
    return [`${text.slice(0, start)}[${label}](https://)${text.slice(end)}`, at, at + 8];
  });
  const tools = [
    ['helpdesk.editor.h2', Heading2, before(() => '## ')],
    ['helpdesk.editor.bold', Bold, around('**')],
    ['helpdesk.editor.italic', Italic, around('*')],
    ['helpdesk.editor.bullets', List, before(() => '- ')],
    ['helpdesk.editor.numbers', ListOrdered, before((i) => `${i + 1}. `)],
    ['helpdesk.editor.link', Link2, link],
  ] as const;
  return (
    <div className="flex flex-wrap gap-0.5" role="toolbar" aria-label={t('helpdesk.editor.toolbar')}>
      {tools.map(([word, icon, run]) => (
        <Button key={word} size="icon-sm" variant="ghost" aria-label={t(word)} onClick={run} data-testid={word.replace('helpdesk.editor.', 'text-tool-')}>
          <Icon icon={icon} size="sm" />
        </Button>
      ))}
    </div>
  );
}
