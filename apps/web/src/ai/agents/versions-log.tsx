// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Icon, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Sheet, SheetContent, Skeleton, Textarea } from '@mados/ui';
import { Download, MessageSquare, Phone } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ContactLabel, ContactName, errorOf, useAct, useMoney } from '../../money/common.tsx';
import { useContactPage } from '../../shared/contact-page.ts';
import { PersonName } from '../../shared/people.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { Field, toolWords } from '../common.tsx';
import type { KnowledgeGap, LiveAgent, ToolCallShown } from '../types.ts';
import { AGENT_READS, SectionCard } from './section.tsx';
import { ReplyText } from './markdown.tsx';
import { ReadNotice } from '../../settings/access.tsx';

type LogEntry = ToolOutput<'live-ai-agents.log.list'>['entries'][number];
type TimelineLine = LogEntry['timeline'][number];

export function VersionsSection({ agent }: { agent: LiveAgent }) {
  const { t, format } = useApp();
  const act = useAct();
  const versions = useToolQuery('live-ai-agents.versions.list', { id: agent.id });
  const [comparing, setComparing] = useState<number | null>(null);
  const list = versions.data?.versions ?? [];
  return (
    <SectionCard id="versions" title={t('ai.agent.section.versions')}>
      {versions.loading ? <Skeleton className="h-row w-full" /> : null}
      {versions.data && list.length === 0 ? <p className="text-body text-text-muted">{t('ai.agent.versions.none')}</p> : null}
      <ul className="flex flex-col divide-y divide-border">
        {list.map((v) => (
          <li key={v.version} className="flex flex-col gap-1 py-2" data-testid="version-row">
            <div className="flex flex-wrap items-center gap-2">
              <Mono>{t('ai.agent.versions.number', { version: v.version })}</Mono>
              {agent.liveVersion === v.version ? <Badge tone="success">{t('ai.agent.versions.live')}</Badge> : null}
              <span className="text-small text-text-muted">
                {format.dateTime(new Date(v.publishedAt))}
                {v.publishedBy.kind === 'user' ? (
                  <>
                    {' · '}
                    <PersonName userId={v.publishedBy.id} />
                  </>
                ) : null}
              </span>
              <span className="ms-auto flex gap-1">
                {v.version > 1 ? (
                  <Button size="sm" variant="ghost" onClick={() => setComparing(comparing === v.version ? null : v.version)} aria-expanded={comparing === v.version}>
                    {t('ai.agent.versions.changes')}
                  </Button>
                ) : null}
                {agent.liveVersion !== v.version ? (
                  <Button
                    size="sm"
                    onClick={() =>
                      void act({ tool: 'live-ai-agents.publish', input: { id: agent.id, version: v.version }, done: () => t('ai.agent.versions.rolledBack', { version: v.version }), refresh: AGENT_READS })
                    }
                    data-testid="rollback"
                  >
                    {t('ai.agent.versions.publishAgain')}
                  </Button>
                ) : null}
              </span>
            </div>
            {comparing === v.version ? <Changes agentId={agent.id} from={v.version - 1} to={v.version} /> : null}
          </li>
        ))}
      </ul>
    </SectionCard>
  );
}

function Changes({ agentId, from, to }: { agentId: string; from: number; to: number }) {
  const { t } = useApp();
  const compared = useToolQuery('live-ai-agents.versions.list', { id: agentId, compare: { from, to } });
  if (!compared.data) return <Skeleton className="h-row w-full" />;
  if (compared.data.changes.length === 0) return <p className="text-small text-text-muted">{t('ai.agent.versions.noChanges')}</p>;
  return (
    <ul className="flex flex-col gap-1 rounded-md bg-surface-subtle p-2">
      {compared.data.changes.map((c) => (
        <li key={c.path} className="flex flex-col gap-0.5 text-small">
          <Mono className="text-mono-small text-text-secondary">{c.path}</Mono>
          <span className="break-all text-text-muted">{shortJson(c.before)}</span>
          <span className="break-all text-text">{shortJson(c.after)}</span>
        </li>
      ))}
    </ul>
  );
}

function shortJson(value: unknown): string {
  const text = typeof value === 'string' ? value : JSON.stringify(value);
  return text === undefined ? '—' : text.length > 300 ? `${text.slice(0, 300)}…` : text;
}

export function LogSection({ agent }: { agent: LiveAgent }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const [which, setWhich] = useState<'all' | 'live' | 'test'>('all');
  const [open, setOpen] = useState<LogEntry | null>(null);
  const log = useToolQuery('live-ai-agents.log.list', { id: agent.id, limit: 50, ...(which === 'all' ? {} : { test: which === 'test' }) });
  const exportLog = async () => {
    try {
      const { data } = await api.change('live-ai-agents.log.export', { id: agent.id });
      if (data.fileId) {
        const file = await api.call('media.files.get', { id: data.fileId });
        window.open(file.link.url, '_blank', 'noopener');
      } else toast({ message: t('ai.agent.log.exportRunning') });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };
  const entries = log.data?.entries ?? [];
  return (
    <SectionCard
      id="log"
      title={t('ai.agent.section.log')}
      actions={
        <Button size="sm" variant="ghost" onClick={() => void exportLog()} data-testid="export-log">
          <Icon icon={Download} size="sm" />
          {t('ai.agent.log.export')}
        </Button>
      }
    >
      <div className="flex items-center gap-2">
        <Select value={which} onValueChange={(next) => setWhich(next as typeof which)}>
          <SelectTrigger className="w-48" aria-label={t('ai.agent.log.show')}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="all">{t('ai.agent.log.all')}</SelectItem>
            <SelectItem value="live">{t('ai.agent.log.live')}</SelectItem>
            <SelectItem value="test">{t('ai.agent.log.tests')}</SelectItem>
          </SelectContent>
        </Select>
      </div>
      {log.error && !log.data ? <ReadNotice title={t('ai.readError')} error={log.error} /> : null}
      {log.loading ? <Skeleton className="h-row w-full" /> : null}
      {log.data && entries.length === 0 ? <p className="text-body text-text-muted">{t('ai.agent.log.empty')}</p> : null}
      <LogRows entries={entries} onOpen={setOpen} />
      {log.data && log.data.knowledgeGaps.length > 0 ? <Gaps gaps={log.data.knowledgeGaps} /> : null}
      {log.data && log.data.reviews.length > 0 ? (
        <Field label={t('ai.agent.log.reviews')}>
          <ul className="flex flex-col gap-1">
            {log.data.reviews.map((r) => (
              <li key={r.id} className="flex flex-wrap items-center gap-2 text-body">
                <span className="text-text">{r.note ?? t('ai.agent.log.flaggedNoNote')}</span>
                <span className="text-small text-text-muted">
                  {r.flaggedBy.kind === 'user' ? <PersonName userId={r.flaggedBy.id} /> : null} · {format.dateTime(new Date(r.flaggedAt))}
                </span>
              </li>
            ))}
          </ul>
        </Field>
      ) : null}
      <Sheet open={open !== null} onOpenChange={(next) => (next ? null : setOpen(null))}>
        <SheetContent title={t('ai.agent.log.entry')} closeLabel={t('shell.close')} className="max-sm:w-full sm:w-140" data-testid="log-entry-sheet">
          {open ? <EntryBody entry={open} /> : null}
        </SheetContent>
      </Sheet>
    </SectionCard>
  );
}

function LogRows({ entries, onOpen }: { entries: LogEntry[]; onOpen: (entry: LogEntry) => void }) {
  const { t, format } = useApp();
  const money = useMoney();
  const contacts = useContactPage(entries.flatMap(entry => entry.contactId ? [entry.contactId] : []));
  return (
    <ul className="flex flex-col divide-y divide-border">
      {entries.map((entry) => (
        <li key={entry.id}>
          <button type="button" className="flex w-full flex-wrap items-center gap-2 py-2 text-start hover:bg-hover" onClick={() => onOpen(entry)} data-testid="log-entry">
            <Icon icon={entry.kind === 'call' ? Phone : MessageSquare} size="sm" className="text-text-muted" />
            <span className="min-w-0 flex-1 truncate text-body text-text">{entry.contactId ? <ContactLabel id={entry.contactId} row={contacts.rows.get(entry.contactId)} loading={contacts.loading} /> : t('ai.agent.log.noContact')}</span>
            {entry.test ? <Badge>{t('ai.agent.log.test')}</Badge> : null}
            {entry.version !== null ? <Mono className="text-mono-meta text-text-muted">{t('ai.agent.versions.number', { version: entry.version })}</Mono> : null}
            <Mono className="text-mono-meta text-text-secondary">{money(entry.cost)}</Mono>
            <Mono className="text-mono-meta text-text-muted">{format.dateTime(new Date(entry.startedAt))}</Mono>
          </button>
        </li>
      ))}
    </ul>
  );
}

function Recording({ fileId }: { fileId: string }) {
  const { t } = useApp();
  const link = useToolQuery('records.files.link', { fileId });
  return (
    <Field label={t('ai.agent.log.recording')}>
      {link.data ? <audio controls preload="none" src={link.data.url} className="w-full" data-testid="call-recording" /> : null}
    </Field>
  );
}

function EntryBody({ entry }: { entry: LogEntry }) {
  const { t, format } = useApp();
  const money = useMoney();
  return (
    <div className="flex flex-col gap-4 overflow-y-auto">
      <div className="flex flex-wrap gap-2 text-small text-text-muted">
        <span>{entry.contactId ? <ContactName id={entry.contactId} /> : t('ai.agent.log.noContact')}</span>
        <span>· {format.dateTime(new Date(entry.startedAt))}</span>
        {entry.language ? <span>· {entry.language}</span> : null}
        <Mono className="text-mono-meta">· {money(entry.cost)}</Mono>
      </div>
      {entry.summary ? <Notice tone="info" title={t('ai.agent.log.summary')} description={entry.summary} /> : null}
      {entry.recording?.fileId ? <Recording fileId={entry.recording.fileId} /> : null}
      {entry.heard?.length ? (
        <div className="grid gap-4 md:grid-cols-2">
          <Field label={t('ai.agent.log.liveHeard')}>
            <Transcript lines={entry.transcript} />
          </Field>
          <Field label={t('ai.agent.log.recordingSays')}>
            <Transcript lines={entry.heard} />
          </Field>
        </div>
      ) : (
        <Transcript lines={entry.transcript} />
      )}
      <ToolCalls calls={entry.toolCalls} />
      <Timeline lines={entry.timeline} />
      {entry.knowledge.length ? (
        <Field label={t('ai.agent.log.knowledge')}>
          <ul className="flex flex-col gap-1">
            {entry.knowledge.map((k, i) => (
              <li key={i} className="text-small">
                <span className="text-text">{k.title}</span>
                <p className="line-clamp-2 text-text-muted">{k.text}</p>
              </li>
            ))}
          </ul>
        </Field>
      ) : null}
      {entry.goals.length ? (
        <Field label={t('ai.agent.log.goals')}>
          <ul className="flex flex-wrap gap-1">
            {entry.goals.map((g, i) => (
              <Badge key={i} tone="success">
                {t(`ai.agent.goal.${g.kind}` as MessageKey)}
              </Badge>
            ))}
          </ul>
        </Field>
      ) : null}
      {entry.handoffs.length ? (
        <Field label={t('ai.agent.log.handoffs')}>
          <ul className="flex flex-col gap-1 text-small text-text-secondary">
            {entry.handoffs.map((h, i) => (
              <li key={i}>
                {h.to} · {format.dateTime(new Date(h.at))}
              </li>
            ))}
          </ul>
        </Field>
      ) : null}
    </div>
  );
}

export function Transcript({ lines }: { lines: { from: 'contact' | 'agent' | 'user'; text: string }[] }) {
  const { t } = useApp();
  if (lines.length === 0) return null;
  return (
    <ol className="flex flex-col gap-2" aria-label={t('ai.agent.log.transcript')}>
      {lines.map((line, i) => (
        <li key={i} className={line.from === 'agent' ? 'flex flex-col items-start' : 'flex flex-col items-end'}>
          <span className="text-caption text-text-muted">{t(`ai.agent.log.from.${line.from}` as MessageKey)}</span>
          <div className={line.from === 'agent' ? 'max-w-xl rounded-md border border-accent-border bg-bubble-ai px-2.5 py-1.5 text-message text-text' : 'max-w-xl rounded-md bg-bubble-in px-2.5 py-1.5 text-message text-text'}>{line.from === 'agent' ? <ReplyText text={line.text} /> : line.text}</div>
        </li>
      ))}
    </ol>
  );
}

function Timeline({ lines }: { lines: TimelineLine[] }) {
  const { t, format } = useApp();
  if (lines.length === 0) return null;
  return (
    <Field label={t('ai.agent.log.timeline')}>
      <ol className="flex flex-col gap-1 text-small" data-testid="call-timeline">
        {lines.map((line, i) => (
          <li key={i} className="flex flex-wrap items-baseline gap-2">
            <Mono className="text-mono-meta text-text-muted">{format.time(new Date(line.at))}</Mono>
            {line.kind === 'turn' ? <span className="text-text">{t('ai.agent.log.timeline.turn', { ms: String(line.latencyMs ?? 0) })}</span> : null}
            {line.kind === 'tool' ? (
              <span className="text-text">
                {t('ai.agent.log.timeline.tool', { tool: toolWords(line.tool ?? ''), ms: String(line.ms ?? 0), outcome: line.outcome ?? '' })}
                {line.error ? <span className="text-danger"> · {line.error}</span> : null}
                {line.link ? (
                  <>
                    {' · '}
                    <a href={line.link} target="_blank" rel="noreferrer" className="text-text-accent underline" data-testid="call-timeline-link">
                      {t('ai.agent.log.timeline.open')}
                    </a>
                  </>
                ) : null}
              </span>
            ) : null}
            {line.kind === 'error' ? <span className="text-danger">{t('ai.agent.log.timeline.error', { error: line.error ?? '' })}</span> : null}
            {line.kind === 'warning' ? <span className="text-warning">{line.warning ?? ''}</span> : null}
          </li>
        ))}
      </ol>
    </Field>
  );
}

const OUTCOME_TONE = { done: 'success', refused: 'danger', 'would-run': 'accent' } as const;

export function ToolCalls({ calls }: { calls: ToolCallShown[] }) {
  const { t } = useApp();
  if (calls.length === 0) return null;
  return (
    <Field label={t('ai.agent.log.toolCalls')}>
      <ul className="flex flex-col gap-1.5">
        {calls.map((call, i) => (
          <li key={i} className="flex flex-col gap-0.5 rounded-md border border-border px-2 py-1.5" data-testid="tool-call">
            <span className="flex flex-wrap items-center gap-2">
              <span className="text-body text-text">{toolWords(call.tool)}</span>
              <Badge tone={OUTCOME_TONE[call.outcome]}>{t(`ai.agent.outcome.${call.outcome}` as MessageKey)}</Badge>
            </span>
            {call.error ? <span className="text-small text-danger">{call.error.message}</span> : null}
          </li>
        ))}
      </ul>
    </Field>
  );
}

function Gaps({ gaps }: { gaps: KnowledgeGap[] }) {
  const { t, format } = useApp();
  const act = useAct();
  const [answering, setAnswering] = useState<KnowledgeGap | null>(null);
  const [answer, setAnswer] = useState('');
  const [kbId, setKbId] = useState('');
  return (
    <Field label={t('ai.agent.log.gaps')}>
      <ul className="flex flex-col divide-y divide-border">
        {gaps.map((gap) => (
          <li key={gap.question} className="flex flex-col gap-2 py-2" data-testid="knowledge-gap">
            <div className="flex flex-wrap items-center gap-2">
              <span className="min-w-0 flex-1 text-body text-text">{gap.question}</span>
              <Mono className="text-mono-meta text-text-muted">{t('ai.agent.log.asked', { count: format.number(gap.count) })}</Mono>
              {gap.addTo.length > 0 ? (
                <Button
                  size="sm"
                  variant="ghost"
                  onClick={() => {
                    setAnswering(answering === gap ? null : gap);
                    setAnswer('');
                    setKbId(gap.addTo[0]?.knowledgeBaseId ?? '');
                  }}
                >
                  {t('ai.agent.log.answer')}
                </Button>
              ) : null}
            </div>
            {answering === gap ? (
              <Card className="gap-2 p-2">
                <Textarea aria-label={t('ai.agent.log.answer')} rows={3} value={answer} onChange={(e) => setAnswer(e.target.value)} />
                <div className="flex flex-wrap items-center gap-2">
                  {gap.addTo.length > 1 ? (
                    <Select value={kbId} onValueChange={setKbId}>
                      <SelectTrigger className="w-56" aria-label={t('ai.agent.log.addTo')}>
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {gap.addTo.map((kb) => (
                          <SelectItem key={kb.knowledgeBaseId} value={kb.knowledgeBaseId}>
                            {kb.name}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  ) : (
                    <span className="text-small text-text-muted">{t('ai.agent.log.addsTo', { name: gap.addTo[0]?.name ?? '' })}</span>
                  )}
                  <Button
                    size="sm"
                    variant="primary"
                    className="ms-auto"
                    disabled={!answer.trim() || !kbId}
                    onClick={() =>
                      void act({
                        tool: 'knowledge-bases.sources.add',
                        input: { id: kbId, sources: [{ kind: 'qa', question: gap.question, answer: answer.trim() }] },
                        done: () => t('ai.agent.log.answered'),
                        refresh: ['knowledge-bases.get', 'knowledge-bases.list', 'live-ai-agents.log.list'],
                      }).then((done) => done && setAnswering(null))
                    }
                  >
                    {t('ai.agent.log.addAnswer')}
                  </Button>
                </div>
              </Card>
            ) : null}
          </li>
        ))}
      </ul>
    </Field>
  );
}
