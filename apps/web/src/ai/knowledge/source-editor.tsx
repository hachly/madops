// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Input, Skeleton, Textarea } from '@mados/ui';
import { useEffect, useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useAct } from '../../money/common.tsx';
import { Field, Refusal } from '../common.tsx';

export function SourceEditor({ sourceId, onDone, onDirty }: { sourceId: string; onDone: () => void; onDirty: (dirty: boolean) => void }) {
  const { t } = useApp();
  const act = useAct();
  const read = useToolQuery('knowledge-bases.sources.get', { sourceId });
  const [edits, setEdits] = useState<{ title?: string; words?: string }>({});
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const source = read.data;
  const qa = source?.kind === 'qa';
  const saved = qa ? { title: source.question ?? '', words: source.answer ?? '' } : { title: source?.name ?? '', words: source?.text ?? '' };
  const { title, words } = { ...saved, ...edits };
  const dirty = title !== saved.title || words !== saved.words;
  useEffect(() => {
    onDirty(dirty);
    return () => onDirty(false);
  }, [dirty, onDirty]);
  if (!source) return read.error ? <Refusal error={read.error} /> : <Skeleton className="h-row w-full" />;
  const save = async () => {
    setBusy(true);
    setError(null);
    const done = await act({
      tool: 'knowledge-bases.sources.update',
      input: { sourceId, ...(qa ? { question: title, answer: words } : { name: title, text: words }) },
      done: () => t('ai.kb.source.saved', { name: title }),
      refresh: ['knowledge-bases.sources.get', 'knowledge-bases.get', 'knowledge-bases.list'],
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    setBusy(false);
    if (done) onDone();
  };
  return (
    <form
      className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto"
      onSubmit={(e) => {
        e.preventDefault();
        void save();
      }}
    >
      <Refusal error={error} />
      <Field label={t(qa ? 'ai.kb.qa.question' : 'ai.kb.text.name')} htmlFor="kb-source-title" error={error?.fieldMessage(qa ? 'question' : 'name') ?? null}>
        <Input id="kb-source-title" value={title} onChange={(e) => setEdits({ ...edits, title: e.target.value })} />
      </Field>
      <Field label={t(qa ? 'ai.kb.qa.answer' : 'ai.kb.text.body')} htmlFor="kb-source-words" error={error?.fieldMessage(qa ? 'answer' : 'text') ?? null}>
        <Textarea id="kb-source-words" rows={qa ? 6 : 16} value={words} onChange={(e) => setEdits({ ...edits, words: e.target.value })} />
      </Field>
      <div className="flex justify-end gap-2">
        <Button type="button" variant="ghost" onClick={() => setEdits({})} disabled={!dirty || busy}>
          {t('ai.discard')}
        </Button>
        <Button type="submit" variant="primary" disabled={!dirty || busy || !title.trim() || !words.trim()} data-testid="source-save">
          {t('ai.save')}
        </Button>
      </div>
    </form>
  );
}
