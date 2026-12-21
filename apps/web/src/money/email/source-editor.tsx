// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Textarea } from '@mados/ui';
import { LayoutTemplate } from 'lucide-react';
import { useRef } from 'react';
import { useApp } from '../../app-context.tsx';
import { MergeFieldPicker } from '../../shared/merge-fields.tsx';
import type { Block } from './email-document.ts';
import { SnippetPicker } from './text-pickers.tsx';

export type SourceMode = 'plain' | 'code';

export function sourceModeOf(blocks: readonly Block[]): SourceMode | null {
  const only = blocks.length === 1 ? blocks[0] : undefined;
  if (only?.type === 'text' && only.props?.['plain'] === true) return 'plain';
  if (only?.type === 'html' && only.props?.['code'] === true) return 'code';
  return null;
}

export function sourceStart(mode: SourceMode, greeting: string): Block[] {
  return mode === 'plain'
    ? [{ type: 'text', props: { text: `${greeting}\n\n`, marks: true, plain: true } }]
    : [{ type: 'html', props: { html: `<p style="margin:0 0 16px;font-size:16px;line-height:1.5">${greeting}</p>\n`, code: true } }];
}

const str = (value: unknown): string => (typeof value === 'string' ? value : '');

export function SourceEditor({ mode, block, onChange, onDesign }: { mode: SourceMode; block: Block; onChange: (props: Record<string, unknown>) => void; onDesign: () => void }) {
  const { t } = useApp();
  const field = useRef<HTMLTextAreaElement | null>(null);
  const prop = mode === 'plain' ? 'text' : 'html';
  const value = str(block.props?.[prop]);
  const insert = (words: string) => {
    const el = field.current;
    const at = el ? [el.selectionStart, el.selectionEnd] : [value.length, value.length];
    const next = `${value.slice(0, at[0])}${words}${value.slice(at[1])}`;
    onChange({ ...block.props, [prop]: next });
    window.setTimeout(() => {
      if (!el) return;
      el.focus();
      el.setSelectionRange((at[0] ?? 0) + words.length, (at[0] ?? 0) + words.length);
    }, 0);
  };
  return (
    <div className="flex min-h-0 flex-1 flex-col gap-3 p-6 max-sm:p-2" data-testid={`source-editor-${mode}`}>
      <div className="flex flex-wrap items-center gap-2">
        <h2 className="text-body-medium">{t(`money.email.source.${mode}`)}</h2>
        <span className="flex-1" />
        <MergeFieldPicker for="email" onPick={insert} />
        <SnippetPicker onPick={insert} />
        <Button size="sm" variant="ghost" onClick={onDesign} data-testid="source-to-design">
          <Icon icon={LayoutTemplate} size="sm" />
          {t('money.email.source.toDesign')}
        </Button>
      </div>
      <p className="text-small text-text-muted">{t(`money.email.source.${mode}Help`)}</p>
      <div className={mode === 'code' ? 'grid min-h-0 flex-1 grid-cols-2 gap-3 max-lg:grid-cols-1' : 'flex min-h-0 flex-1 flex-col'}>
        <Textarea
          ref={field}
          aria-label={t(`money.email.source.${mode}`)}
          className={mode === 'code' ? 'min-h-96 flex-1 font-mono text-mono' : 'min-h-96 flex-1'}
          spellCheck={mode === 'plain'}
          value={value}
          onChange={(e) => onChange({ ...block.props, [prop]: e.target.value })}
          data-testid={mode === 'plain' ? 'plain-text' : 'code-html'}
        />
        {mode === 'code' ? (
          <iframe title={t('money.email.source.codePreview')} sandbox="" srcDoc={value} className="min-h-96 w-full rounded-md border border-border bg-surface" data-testid="code-preview" />
        ) : null}
      </div>
    </div>
  );
}
