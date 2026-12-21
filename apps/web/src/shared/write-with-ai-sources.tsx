// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Textarea } from '@mados/ui';
import { useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { useAllowed } from '../api/boot.ts';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { useAct } from './act.tsx';

type Drafted = ToolOutput<'ai.text.draft'>;
export type DraftSource = Drafted['sources'][number];
export type DraftGap = Drafted['gaps'][number];
export type DraftSkipped = Drafted['skipped'][number];

export const GAP_MARKER = /\[add:\s*[^\]\n]{1,160}\]/i;

export function UnfilledGaps({ onFix, onSendAnyway, testId }: { onFix: () => void; onSendAnyway: () => void; testId: string }) {
  const { t } = useApp();
  return (
    <Notice
      tone="warning"
      data-testid={`${testId}-warning`}
      title={t('shared.writeAi.gapsLeft')}
      action={
        <div className="flex gap-2">
          <Button size="sm" variant="ghost" onClick={onFix} data-testid={`${testId}-fix`}>
            {t('shared.mergeFields.back')}
          </Button>
          <Button size="sm" variant="secondary" onClick={onSendAnyway} data-testid={`${testId}-send`}>
            {t('shared.mergeFields.sendAnyway')}
          </Button>
        </div>
      }
    />
  );
}

const SAVE_TOOLS = ['knowledge-bases.sources.add', 'knowledge-bases.create'] as const;

export function DraftSources({ sources, skipped, testId }: { sources: readonly DraftSource[]; skipped: readonly DraftSkipped[]; testId: string }) {
  const { t } = useApp();
  const words = [...new Set(sources.map((source) => t(`shared.writeAi.source.${source.kind}` as MessageKey, { name: source.label })))];
  return (
    <>
      {words.length > 0 ? (
        <p className="text-small text-text-muted" data-testid={`${testId}-sources`}>
          <span className="text-text-secondary">{t('shared.writeAi.sources')}</span> {words.join(' · ')}
        </p>
      ) : null}
      {skipped.map((left) => (
        <p key={left.kind} className="text-small text-warning" data-testid={`${testId}-skipped`}>
          {t('shared.writeAi.skippedKnowledge', { reason: left.reason })}
        </p>
      ))}
    </>
  );
}

export function DraftGaps({ gaps, onWriteAgain, testId }: { gaps: readonly DraftGap[]; onWriteAgain: () => void; testId: string }) {
  const { t } = useApp();
  const { allowed } = useAllowed(SAVE_TOOLS);
  const may = allowed?.has('knowledge-bases.sources.add') === true;
  const [open, setOpen] = useState<string | null>(null);
  const [saved, setSaved] = useState<ReadonlySet<string>>(new Set());
  if (gaps.length === 0) return null;
  return (
    <div className="flex flex-col gap-1.5 rounded-md border border-border px-3 py-2" data-testid={`${testId}-gaps`}>
      <span className="text-small text-text">{t('shared.writeAi.gaps')}</span>
      <span className="text-small text-text-muted">{t('shared.writeAi.gapsHint')}</span>
      <ul className="flex flex-col divide-y divide-border">
        {gaps.map((gap) => (
          <li key={gap.missing} className="flex flex-col gap-2 py-1.5" data-testid={`${testId}-gap`}>
            <div className="flex flex-wrap items-center gap-2">
              <span className="min-w-0 flex-1 text-body text-text">{gap.missing}</span>
              {saved.has(gap.missing) ? (
                <span className="text-small text-success">{t('shared.writeAi.savedRow')}</span>
              ) : may && open !== gap.missing ? (
                <Button size="sm" variant="ghost" onClick={() => setOpen(gap.missing)} data-testid={`${testId}-gap-save`}>
                  {t('shared.writeAi.saveAnswer')}
                </Button>
              ) : null}
            </div>
            {open === gap.missing ? (
              <AnswerForm
                gap={gap}
                maySeed={allowed?.has('knowledge-bases.create') === true}
                onCancel={() => setOpen(null)}
                onSaved={() => {
                  setOpen(null);
                  setSaved((now) => new Set([...now, gap.missing]));
                }}
                testId={testId}
              />
            ) : null}
          </li>
        ))}
      </ul>
      {allowed !== undefined && !may ? <span className="text-small text-text-muted">{t('shared.writeAi.askAdmin')}</span> : null}
      {saved.size > 0 ? (
        <Button size="sm" variant="secondary" className="self-start" onClick={onWriteAgain} data-testid={`${testId}-again`}>
          {t('shared.writeAi.writeAgain')}
        </Button>
      ) : null}
    </div>
  );
}

function AnswerForm({ gap, maySeed, onCancel, onSaved, testId }: { gap: DraftGap; maySeed: boolean; onCancel: () => void; onSaved: () => void; testId: string }) {
  const { t } = useApp();
  const act = useAct();
  const bases = useToolQuery('knowledge-bases.list', { limit: 200 });
  const live = (bases.data?.knowledgeBases ?? []).filter((base) => base.deletedAt === null);
  const [question, setQuestion] = useState(gap.question.trim() || gap.missing);
  const [answer, setAnswer] = useState('');
  const [chosen, setChosen] = useState('');
  const [busy, setBusy] = useState(false);
  const base = live.find((b) => b.id === chosen) ?? live[0];
  const fresh = t('shared.writeAi.newBaseName');
  const source = { kind: 'qa' as const, question: question.trim(), answer: answer.trim() };
  const ready = source.question !== '' && source.answer !== '' && bases.data !== undefined && (base !== undefined || maySeed) && !busy;
  const save = async () => {
    setBusy(true);
    const done = base
      ? await act({ tool: 'knowledge-bases.sources.add', input: { id: base.id, sources: [source] }, done: () => t('shared.writeAi.saved', { name: base.name }), refresh: ['knowledge-bases.list', 'knowledge-bases.get'] })
      : await act({ tool: 'knowledge-bases.create', input: { name: fresh, sources: [source] }, done: () => t('shared.writeAi.saved', { name: fresh }), refresh: ['knowledge-bases.list', 'knowledge-bases.get'] });
    setBusy(false);
    if (done) onSaved();
  };
  return (
    <div className="flex flex-col gap-2" data-testid={`${testId}-answer-form`}>
      <Input aria-label={t('shared.writeAi.question')} placeholder={t('shared.writeAi.question')} value={question} maxLength={500} onChange={(e) => setQuestion(e.target.value)} data-testid={`${testId}-answer-question`} />
      <Textarea aria-label={t('shared.writeAi.answer')} placeholder={t('shared.writeAi.answer')} rows={3} value={answer} maxLength={4_000} onChange={(e) => setAnswer(e.target.value)} autoFocus data-testid={`${testId}-answer-text`} />
      <div className="flex flex-wrap items-center gap-2">
        {live.length > 1 ? (
          <Select value={base?.id ?? ''} onValueChange={setChosen}>
            <SelectTrigger className="h-control-sm w-auto min-w-0 max-w-56 text-control-sm" aria-label={t('shared.writeAi.addTo')}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {live.map((b) => (
                <SelectItem key={b.id} value={b.id}>
                  {b.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        ) : bases.data !== undefined ? (
          <span className="min-w-0 text-small text-text-muted">{base ? t('shared.writeAi.addsTo', { name: base.name }) : t('shared.writeAi.newBase', { name: fresh })}</span>
        ) : null}
        <span className="flex-1" />
        <Button size="sm" variant="ghost" onClick={onCancel}>
          {t('shared.writeAi.cancel')}
        </Button>
        <Button size="sm" variant="primary" disabled={!ready} onClick={() => void save()} data-testid={`${testId}-answer-save`}>
          {t('shared.writeAi.save')}
        </Button>
      </div>
    </div>
  );
}
