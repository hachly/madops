// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Textarea } from '@mados/ui';
import { useId, type ReactNode } from 'react';
import { useApp } from '../../app-context.tsx';
import { caretAfter, MergeFieldPicker, textBox, withMergeFieldAt } from '../merge-fields.tsx';
import { textareaAdapter, WriteWithAi } from '../write-with-ai.tsx';

export function HtmlPreview({ html, className }: { html: string; className: string }) {
  const { t } = useApp();
  return <iframe title={t('shared.email.preview')} sandbox="" referrerPolicy="no-referrer" srcDoc={html} className={`w-full rounded-md border border-border bg-surface ${className}`} data-testid="email-html-preview" />;
}

export function HtmlCode({ html: given, readOnly = false, onChange, tools }: { html: string; readOnly?: boolean; onChange: (html: string, soon: boolean) => void; tools?: (insert: (words: string) => void) => ReactNode }) {
  const { t } = useApp();
  const html = given.replace(/\r\n?/g, '\n');
  const id = useId();
  const box = () => {
    const field = textBox(id);
    return field instanceof HTMLTextAreaElement ? field : null;
  };
  const insert = (words: string) => {
    const next = withMergeFieldAt(html, words, box());
    onChange(next.text, false);
    caretAfter(box(), next.caret);
  };
  return (
    <>
      {readOnly ? null : (
        <div className="flex flex-wrap items-center gap-1">
          <MergeFieldPicker for="email" onPick={insert} />
          {tools?.(insert)}
          <WriteWithAi adapter={textareaAdapter(box, () => html, (next) => onChange(next, false))} place={{ kind: 'email-html' }} testId="email-html-ai" example={t('shared.email.aiHtml')} />
        </div>
      )}
      <div className="grid gap-3 lg:grid-cols-2">
        <Textarea
          id={id}
          aria-label={t('shared.email.html.code')}
          className="h-80 font-mono text-mono-small lg:h-160"
          spellCheck={false}
          value={html}
          readOnly={readOnly}
          placeholder={t('shared.email.html.placeholder')}
          onChange={(e) => onChange(e.target.value, true)}
          data-testid="email-html"
        />
        <HtmlPreview html={html} className="h-96 lg:h-160" />
      </div>
    </>
  );
}
