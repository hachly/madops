// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, cn, Icon, Input, Sheet, SheetContent, Skeleton } from '@mados/ui';
import { ArrowLeft, MessageSquare, Phone, RotateCcw, Send } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { ContactName, errorOf, useMoney } from '../../money/common.tsx';
import { contactKind } from '../../records/kinds.ts';
import { RecordPicker } from '../../shared/record-picker.tsx';
import { AppErrorBoundary } from '../../shell/stale-build.tsx';
import type { LiveAgent, ToolCallShown } from '../types.ts';
import { Bubbles, Duration, type Said } from './bubbles.tsx';
import { useBuilder } from './drafts.ts';
import { ToolCalls } from './versions-log.tsx';
import { saidAndDone } from './test-live.tsx';
import { Segmented, VoiceTest } from './voice-test.tsx';

const TEST_CONTACT_EMAIL = 'test.contact@example.com';

type View = 'call' | 'chat' | 'history';

export function TestConsole({ agent, open, onOpenChange }: { agent: LiveAgent; open: boolean; onOpenChange: (open: boolean) => void }) {
  const { t } = useApp();
  return (
    <Sheet open={open} onOpenChange={onOpenChange}>
      <SheetContent title={t('ai.agent.test.title', { name: agent.name })} closeLabel={t('shell.close')} className="max-sm:w-full sm:w-120" data-testid="test-console">
        <TestPanel agent={agent} />
      </SheetContent>
    </Sheet>
  );
}

export function TestPanel({ agent, titled = false }: { agent: LiveAgent; titled?: boolean }) {
  const { t } = useApp();
  const api = useApi();
  const calls = agent.voice?.on === true;
  const [view, setView] = useState<View | null>(null);
  const [onCall, setOnCall] = useState(false);
  const [contactId, setContactId] = useState<string | null>(null);
  const [testContactId, setTestContactId] = useState<string | null>(null);
  const [picking, setPicking] = useState(false);
  const shown = view === null || (view === 'call' && !calls) ? (calls ? 'call' : 'chat') : view;
  const contact = async (): Promise<string> => {
    setView((now) => now ?? shown);
    if (contactId) return contactId;
    if (testContactId) return testContactId;
    const { data } = await api.change('contacts.upsert', { firstName: t('ai.agent.test.contactFirst'), lastName: t('ai.agent.test.contactLast'), email: TEST_CONTACT_EMAIL });
    setTestContactId(data.contact.id);
    return data.contact.id;
  };
  const callTab = onCall ? (
    <span className="inline-flex items-center gap-1.5" data-testid="test-call-running">
      <span className="size-1.5 rounded-full bg-success" />
      {t('ai.agent.test.tab.call')}
      <span className="sr-only">{t('ai.agent.test.call.phase.live')}</span>
    </span>
  ) : (
    t('ai.agent.test.tab.call')
  );
  const views: { value: View; label: ReactNode }[] = [...(calls ? [{ value: 'call' as const, label: callTab }] : []), { value: 'chat', label: t('ai.agent.test.tab.chat') }, { value: 'history', label: t('ai.agent.test.tab.history') }];
  const testingAs = (
    <div className="flex min-h-9 items-center gap-1.5 border-t border-border pt-3 text-small text-text-secondary" data-testid="test-as">
      {picking ? (
        <div className="flex-1">
          <RecordPicker
            id="test-contact"
            kind={contactKind}
            label={t('ai.agent.test.contact')}
            value={contactId}
            onChange={(id) => {
              setContactId(id);
              setPicking(false);
            }}
          />
        </div>
      ) : (
        <>
          <span>{t('ai.agent.test.testingAs')}</span>
          <span className="text-text">{contactId ? <ContactName id={contactId} /> : t('ai.agent.test.testContact')}</span>
          <button type="button" className="text-text-accent hover:underline" onClick={() => setPicking(true)} data-testid="test-as-change">
            {t('ai.agent.test.change')}
          </button>
          {contactId ? (
            <button type="button" className="ms-auto text-text-muted hover:text-text" onClick={() => setContactId(null)}>
              {t('ai.agent.test.useTestContact')}
            </button>
          ) : null}
        </>
      )}
    </div>
  );
  return (
    <div className="flex min-h-0 flex-1 flex-col" data-testid="test-panel">
      <div className="flex items-center gap-3 pb-4">
        {titled ? <h2 className="text-heading text-text">{t('ai.agent.test.panel')}</h2> : null}
        <div className={titled ? 'ms-auto w-56' : 'flex-1'}>
          <Segmented label={t('ai.agent.test.panel')} value={shown} onChange={setView} options={views} testId="test-view" />
        </div>
      </div>
      <div className="relative flex min-h-0 flex-1 flex-col">
        {calls ? (
          <div className={cn('flex min-h-0 flex-1 flex-col', shown !== 'call' && 'invisible absolute inset-0')}>
            <AppErrorBoundary part>
              <VoiceTest agent={agent} contact={contact} testingAs={shown === 'call' ? testingAs : null} onRunning={setOnCall} />
            </AppErrorBoundary>
          </div>
        ) : null}
        {shown === 'chat' ? (
          <AppErrorBoundary part>
            <ChatTest key={contactId ?? 'test'} agent={agent} contact={contact} />
            {testingAs}
          </AppErrorBoundary>
        ) : shown === 'history' ? (
          <AppErrorBoundary key="history" part>
            <History agent={agent} />
          </AppErrorBoundary>
        ) : null}
      </div>
    </div>
  );
}

function ChatTest({ agent, contact }: { agent: LiveAgent; contact: () => Promise<string> }) {
  const { t } = useApp();
  const api = useApi();
  const { saveScreen } = useBuilder();
  const [sessionId, setSessionId] = useState<string | null>(null);
  const [lines, setLines] = useState<Said[]>([]);
  const [calls, setCalls] = useState<ToolCallShown[]>([]);
  const [text, setText] = useState('');
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [details, setDetails] = useState(false);
  const reset = () => {
    setSessionId(null);
    setLines([]);
    setCalls([]);
    setProblem(null);
  };
  const send = async () => {
    const message = text.trim();
    if (!message) return;
    setBusy(true);
    setProblem(null);
    const refused = await saveScreen('draft');
    if (refused !== null) {
      setProblem(refused);
      setBusy(false);
      return;
    }
    setText('');
    try {
      const contactId = await contact();
      let session = sessionId;
      if (!session) {
        const opened = (await api.change('live-ai-agents.test', { id: agent.id, contactId, mode: 'chat' })).data;
        session = opened.sessionId;
        setSessionId(session);
        const at = new Date().toISOString();
        setLines((now) => [...now, ...opened.replies.map((reply) => ({ from: 'agent' as const, text: reply, at }))]);
      }
      setLines((now) => [...now, { from: 'contact', text: message, at: new Date().toISOString() }]);
      const { data } = await api.change('live-ai-agents.test', { id: agent.id, contactId, mode: 'chat', message, sessionId: session });
      setSessionId(data.sessionId);
      const at = new Date().toISOString();
      setLines((now) => [...now, ...data.replies.map((reply) => ({ from: 'agent' as const, text: reply, at }))]);
      setCalls(data.toolCalls);
      api.cache.invalidate('live-ai-agents.log.list');
    } catch (caught) {
      setProblem(errorOf(caught).message);
    }
    setBusy(false);
  };
  return (
    <div className="flex min-h-0 flex-1 flex-col" data-testid="chat-test">
      <div className="min-h-0 flex-1 overflow-y-auto">
        {lines.length === 0 ? <p className="py-10 text-center text-body text-text-muted">{t('ai.agent.test.empty')}</p> : <Bubbles lines={lines} />}
        {busy ? <p className="pt-3 text-small text-text-muted">{t('ai.agent.test.thinking')}</p> : null}
        {problem ? <p className="pt-3 text-small text-danger">{problem}</p> : null}
        {details ? (
          <div className="mt-4 border-t border-border pt-3">
            <ToolCalls calls={calls} />
          </div>
        ) : null}
      </div>
      <form
        className="flex items-center gap-2 pt-3"
        onSubmit={(e) => {
          e.preventDefault();
          void send();
        }}
      >
        <Input aria-label={t('ai.agent.test.message')} placeholder={t('ai.agent.test.message')} value={text} onChange={(e) => setText(e.target.value)} disabled={busy} data-testid="test-message" />
        <Button type="submit" variant="primary" size="icon" aria-label={t('ai.agent.test.send')} disabled={!text.trim() || busy} data-testid="test-send">
          <Icon icon={Send} size="sm" />
        </Button>
      </form>
      {lines.length > 0 ? (
        <div className="flex items-center gap-2 pt-2">
          {calls.length > 0 ? (
            <Button size="sm" variant="ghost" onClick={() => setDetails(!details)} aria-expanded={details}>
              {t(details ? 'ai.agent.test.call.hideDetails' : 'ai.agent.test.call.details')}
            </Button>
          ) : null}
          <Button size="sm" variant="ghost" className="ms-auto" onClick={reset} disabled={busy}>
            <Icon icon={RotateCcw} size="sm" />
            {t('ai.agent.test.restart')}
          </Button>
        </div>
      ) : null}
    </div>
  );
}

function History({ agent }: { agent: LiveAgent }) {
  const { t, format } = useApp();
  const money = useMoney();
  const log = useToolQuery('live-ai-agents.log.list', { id: agent.id, test: true, limit: 30 });
  const [openId, setOpen] = useState<string | null>(null);
  const entries = log.data?.entries ?? [];
  const open = entries.find((e) => e.id === openId) ?? null;
  if (open) {
    return (
      <div className="flex min-h-0 flex-1 flex-col" data-testid="test-history-entry">
        <div className="flex items-center gap-2 pb-3">
          <Button size="icon-sm" variant="ghost" aria-label={t('ai.agent.test.back')} onClick={() => setOpen(null)}>
            <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
          </Button>
          <span className="text-small text-text-secondary">{format.dateTime(new Date(open.startedAt))}</span>
          <span className="ms-auto font-mono text-mono-meta text-text-muted">{money(open.cost)}</span>
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto">
          {open.summary ? <p className="pb-3 text-small text-text-secondary">{open.summary}</p> : null}
          {open.transcript.length ? <Bubbles lines={saidAndDone(open, t, format)} /> : <p className="py-10 text-center text-body text-text-muted">{t(open.kind === 'call' && !agent.voice?.transcripts ? 'ai.agent.test.notKept' : 'ai.agent.test.nothingSaid')}</p>}
        </div>
      </div>
    );
  }
  return (
    <div className="min-h-0 flex-1 overflow-y-auto" data-testid="test-history">
      {log.loading && !log.data ? <Skeleton className="h-row w-full" /> : null}
      {log.data && entries.length === 0 ? <p className="py-10 text-center text-body text-text-muted">{t('ai.agent.test.noHistory')}</p> : null}
      <ul className="flex flex-col">
        {entries.map((entry) => {
          const first = entry.transcript.find((l) => l.from === 'contact')?.text ?? entry.transcript.find((l) => l.from === 'agent')?.text ?? entry.summary ?? '';
          return (
            <li key={entry.id}>
              <button type="button" className="flex w-full items-start gap-3 rounded-md px-2 py-2.5 text-start hover:bg-hover" onClick={() => setOpen(entry.id)} data-testid="test-history-row">
                <Icon icon={entry.kind === 'call' ? Phone : MessageSquare} size="sm" className="mt-0.5 shrink-0 text-text-muted" />
                <span className="flex min-w-0 flex-1 flex-col">
                  <span className="text-body text-text">{format.dateTime(new Date(entry.startedAt))}</span>
                  <span className="truncate text-small text-text-secondary">{first}</span>
                </span>
                <span className="flex shrink-0 flex-col items-end gap-0.5">
                  {entry.kind === 'call' && entry.endedAt ? <Duration seconds={Math.round((Date.parse(entry.endedAt) - Date.parse(entry.startedAt)) / 1000)} /> : null}
                  <span className="font-mono text-mono-meta text-text-muted">{money(entry.cost)}</span>
                </span>
              </button>
            </li>
          );
        })}
      </ul>
    </div>
  );
}
