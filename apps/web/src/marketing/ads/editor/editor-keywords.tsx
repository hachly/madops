// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Input, Tag } from '@mados/ui';
import { useState } from 'react';
import { useApp } from '../../../app-context.tsx';
import type { Targeting } from './editor-model.ts';
import { Field } from './editor-parts.tsx';

type Entry = NonNullable<Targeting['keywords']>[number];
type Word = Exclude<Entry, string>;

function parse(typed: string, exclusions: boolean): Word {
  const trimmed = typed.trim();
  const negative = trimmed.startsWith('-');
  const word = negative ? trimmed.slice(1).trim() : trimmed;
  const phrase = word.length >= 2 && word.startsWith('"') && word.endsWith('"');
  const exact = word.startsWith('[') && word.endsWith(']');
  return { text: phrase || exact ? word.slice(1, -1).trim() : word, matchType: phrase ? 'phrase' : exact ? 'exact' : 'broad', negative: exclusions || negative };
}

export const keywordText = (k: Entry) => label(typeof k === 'string' ? { text: k, matchType: 'broad', negative: false } : k);

function label(word: Pick<Word, 'text' | 'matchType' | 'negative'>) {
  const text = word.matchType === 'exact' ? `[${word.text}]` : word.matchType === 'phrase' ? `"${word.text}"` : word.text;
  return word.negative ? `-${text}` : text;
}

export function Keywords({ keywords, disabled, exclusions = false, onChange }: { keywords: Entry[]; disabled: boolean; exclusions?: boolean; onChange: (words: Word[]) => void }) {
  const { t } = useApp();
  const [typed, setTyped] = useState('');
  const words = keywords.map((k): Word => typeof k === 'string' ? { text: k, matchType: 'broad', negative: false } : { ...k, negative: exclusions || k.negative === true });
  const next = parse(typed, exclusions);
  const key = (w: Word) => JSON.stringify([w.text.toLowerCase(), w.matchType, w.negative]);
  const canAdd = !disabled && next.text.length > 0 && next.text.length <= 80 && !words.some((w) => key(w) === key(next));
  return (
    <Field id="ads-editor-keywords" label={t(exclusions ? 'ads.editor.negativeKeywords' : 'ads.editor.keywords')} help={t(exclusions ? 'ads.editor.negativeKeywordsHint' : 'ads.editor.keywordsHint')} testId="ads-editor-keywords">
      <form
        className="flex max-w-100 gap-2"
        onSubmit={(e) => {
          e.preventDefault();
          if (!canAdd) return;
          onChange([...words, next]);
          setTyped('');
        }}
      >
        <Input id="ads-editor-keywords" value={typed} disabled={disabled} onChange={(e) => setTyped(e.target.value)} data-testid="ads-editor-keyword-input" />
        <Button type="submit" disabled={!canAdd} data-testid="ads-editor-keyword-add">
          {t('ads.editor.addKeyword')}
        </Button>
      </form>
      <div className="flex flex-wrap gap-1.5">
        {words.map((w) => (
          <Tag key={key(w)} {...(disabled ? {} : { removeLabel: t('ads.editor.removeNamed', { name: label(w) }), onRemove: () => onChange(words.filter((x) => x !== w)) })}>
            {label(w)}
          </Tag>
        ))}
      </div>
    </Field>
  );
}
