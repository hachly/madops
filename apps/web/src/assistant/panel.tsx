// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { AiComposer, Button, cn, EmptyState, Icon, ModelPicker, Notice } from '@mados/ui';
import { Link, useRouterState } from '@tanstack/react-router';
import { Check, ChevronRight, Copy, FileText, Paperclip, History, LoaderCircle, Mic, Plus, RotateCcw, Sparkles, Undo2, X } from 'lucide-react';
import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { useOptionalApi, useToolQuery } from '../api/api-context.tsx';
import { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { UNDOABLE_TOOLS } from '../api/reads.generated.ts';
import { undoEntry } from '../records/undo.ts';
import { actionWords } from '../shared/actions.ts';
import { useComposerText, useTranscribe } from '../shared/ai-box.tsx';
import { PreviewCardView } from './preview-card.tsx';
import type { AboutChip } from '../shell/assistant-panel.tsx';
import { GoogleGroundedAnswer } from './google-answer.tsx';
import type { AudioFile, PreviewCard, Step, ToolCallMade, Turn } from './types.ts';

const POLL_MS = 2_000;
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const stepOf = (call: ToolCallMade): Step => ({ tool: call.tool, ok: call.ok, error: call.error?.message ?? null, entryId: call.entryId, objectId: call.ok ? idOf(call.result) : null });
const idOf = (result: unknown): string | null => {
  const id = result !== null && typeof result === 'object' && !Array.isArray(result) ? (result as Record<string, unknown>)['id'] : undefined;
  return typeof id === 'string' && UUID.test(id) ? id : null;
};

const RECORD_PAGES: Record<string, string> = { contacts: 'contacts', companies: 'companies', opportunities: 'opportunities', tasks: 'tasks' };
function recordPage(pathname: string, step: Step): string | null {
  const area = RECORD_PAGES[step.tool.split('.')[0] ?? ''];
  const subAccount = pathname.split('/')[2];
  return area && step.objectId && subAccount ? `/s/${subAccount}/${area}/${step.objectId}` : null;
}


export function recordInPath(pathname: string): string | undefined {
  const parts = pathname.split('/').slice(3);
  return [...parts].reverse().find((part) => UUID.test(part));
}

export function AssistantPanel({ screen, onClose, firstRun = false, prompt }: { screen: string; onClose: () => void; firstRun?: boolean; prompt?: { text: string; at: number; about?: readonly AboutChip[] } }) {
  const { t } = useApp();
  const api = useOptionalApi();
  const ref = useRef<HTMLElement>(null);

  useLayoutEffect(() => {
    const panel = ref.current;
    if (!panel || typeof panel.showPopover !== 'function') return;
    panel.showPopover();
    return () => {
      if (panel.matches(':popover-open')) panel.hidePopover();
    };
  }, []);
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !e.defaultPrevented && ref.current?.contains(document.activeElement)) onClose();
    };
    document.addEventListener('keydown', key);
    return () => document.removeEventListener('keydown', key);
  }, [onClose]);

  return (
    <>
      <div className="hidden w-90 shrink-0 lg:block" aria-hidden="true" />
      <aside
        ref={ref}
        popover="manual"
        aria-label={t('shell.assistant.title')}
        data-testid="assistant-panel"
        className="fixed inset-y-0 start-auto end-0 m-0 flex h-dvh max-h-none w-full flex-col border-0 border-s border-border bg-surface p-0 text-text sm:w-90"
      >
        <div className="flex h-top-bar shrink-0 items-center gap-2 border-b border-border px-4">
          <Icon icon={Sparkles} className="text-text-accent" />
          <h2 className="flex-1 text-heading text-text">{t('shell.assistant.title')}</h2>
          <Button variant="ghost" size="icon-sm" aria-label={t('shell.close')} onClick={onClose} data-testid="assistant-close">
            <Icon icon={X} />
          </Button>
        </div>
        <p className="border-b border-border px-4 py-2 text-small text-text-muted">{t('shell.assistant.context', { screen })}</p>
        {api ? (
          <Conversation screen={screen} firstRun={firstRun} {...(prompt ? { prompt } : {})} />
        ) : (
          <>
            <div className="flex min-h-0 flex-1 flex-col justify-center">
              <EmptyState icon={Sparkles} title={t('shell.assistant.emptyTitle')} description={t('shell.assistant.emptyDescription')} />
            </div>
            <div className="shrink-0 p-3">
              <PanelComposer value="" onValueChange={() => undefined} onSubmit={() => undefined} disabled />
            </div>
          </>
        )}
      </aside>
    </>
  );
}

const MODE_KEY = 'madops.assistant.mode';
const savedMode = (): 'auto' | 'ask' => {
  try {
    return window.localStorage.getItem(MODE_KEY) === 'ask' ? 'ask' : 'auto';
  } catch {
    return 'auto';
  }
};
const ATTACHABLE = '.pdf,.txt,.md,.csv,.json,.xml,.html,image/png,image/jpeg,image/webp,image/gif';
const MOST_FILES = 10;
const FILE_BYTES = 25 * 1024 * 1024;

let unsent: { text: string; path: string | null; about: readonly AboutChip[] } = { text: '', path: null, about: [] };

const MODEL_KEY = 'madops.assistant.model';
type ModelKey = 'everyday' | 'larger';
const savedModel = (): ModelKey => {
  try {
    return window.localStorage.getItem(MODEL_KEY) === 'larger' ? 'larger' : 'everyday';
  } catch {
    return 'everyday';
  }
};

function PanelComposer(props: Omit<Parameters<typeof AiComposer>[0], 'text' | 'testId'>) {
  return <AiComposer {...props} text={useComposerText()} testId="assistant" />;
}

function Conversation({ screen, firstRun, prompt }: { screen: string; firstRun: boolean; prompt?: { text: string; at: number; about?: readonly AboutChip[] } }) {
  const { t, prefs } = useApp();
  const [mode, setMode] = useState<'auto' | 'ask'>(savedMode);
  const shownMode = firstRun ? 'ask' : mode;
  const switchMode = () => {
    const next = mode === 'auto' ? 'ask' : 'auto';
    setMode(next);
    try {
      window.localStorage.setItem(MODE_KEY, next);
    } catch {
    }
  };
  const api = useOptionalApi();
  const pathname = useRouterState({ select: (state) => state.location.pathname });
  const [chatId, setChatId] = useState<string | null>(null);
  const [turns, setTurns] = useState<Turn[]>([]);
  const [thinking, setThinking] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [showChats, setShowChats] = useState(false);
  const [model, setModel] = useState<ModelKey>(savedModel);
  const priced = useToolQuery('assistant.models.list', {});
  const pricesOf = (key: ModelKey) => priced.data?.models.find((m) => m.key === key)?.prices ?? null;
  const larger = pricesOf('larger');
  const everyday = pricesOf('everyday');
  const largerOffered = larger !== null;
  const useLarger = model === 'larger' && (largerOffered || priced.data === undefined);
  const typical = (p: NonNullable<typeof larger>) => (p.input?.amountMicros ?? 0) * 100 + (p.output?.amountMicros ?? 0);
  const times = larger && everyday && typical(everyday) > 0 ? Math.round(typical(larger) / typical(everyday)) : null;
  const pickModel = (key: string) => {
    const next: ModelKey = key === 'larger' ? 'larger' : 'everyday';
    setModel(next);
    try {
      window.localStorage.setItem(MODEL_KEY, next);
    } catch {
    }
  };
  const dictate = useTranscribe();
  const [files, setFiles] = useState<AudioFile[]>([]);
  const picker = useRef<HTMLInputElement>(null);
  const attach = async (list: FileList | null) => {
    const picked = [...(list ?? [])].slice(0, MOST_FILES - files.length);
    if (picker.current) picker.current.value = '';
    const tooBig = picked.find((f) => f.size > FILE_BYTES);
    if (tooBig) return setProblem(t('assistant.attachTooBig', { name: tooBig.name }));
    const read = await Promise.all(
      picked.map(
        (f) =>
          new Promise<AudioFile>((done) => {
            const reader = new FileReader();
            reader.onload = () => done({ name: f.name, contentType: f.type || 'application/octet-stream', contentBase64: (typeof reader.result === 'string' ? reader.result : '').replace(/^data:[^,]*,/, '') });
            reader.readAsDataURL(f);
          }),
      ),
    );
    setFiles((all) => [...all, ...read]);
  };
  const kept = unsent.path === null || unsent.path === pathname ? unsent : null;
  const [about, setAbout] = useState<readonly AboutChip[]>(prompt?.about ?? (prompt === undefined && kept?.text ? kept.about : []));
  const aboutNow = useRef(about);
  aboutNow.current = about;
  const [question, setQuestionState] = useState(prompt?.text || (kept?.text ?? ''));
  const setQuestion = (next: string | ((now: string) => string)) =>
    setQuestionState((now) => {
      const value = typeof next === 'function' ? next(now) : next;
      unsent = { text: value, path: aboutNow.current.length ? pathname : null, about: aboutNow.current };
      return value;
    });
  const [lastAsk, setLastAsk] = useState<{ text: string } | null>(null);
  const [aboutPath, setAboutPath] = useState<string | null>(prompt?.about?.length ? pathname : null);
  useEffect(() => {
    if (!prompt) return;
    if (prompt.text) setQuestion(prompt.text);
    setAbout(prompt.about ?? []);
    setAboutPath(prompt.about?.length ? pathname : null);
  }, [prompt]);
  useEffect(() => {
    if (aboutPath === null || pathname === aboutPath) return;
    setAbout([]);
    setAboutPath(null);
    setQuestion((q) => (q === prompt?.text ? '' : q));
  }, [pathname, aboutPath, prompt?.text]);
  const chats = useToolQuery('assistant.chats.list', showChats ? {} : null);
  const opened = useToolQuery('assistant.chats.get', chatId && turns.length === 0 ? { id: chatId } : null);
  const end = useRef<HTMLDivElement>(null);
  const player = useRef<HTMLAudioElement | null>(null);

  useEffect(() => {
    if (opened.data && turns.length === 0) setTurns(opened.data.messages);
  }, [opened.data, turns.length]);
  const working = turns.find((turn) => turn.status === 'working');
  const workingId = working?.id;
  useEffect(() => {
    if (!api || !chatId || !workingId) return;
    let steps = turns.find((turn) => turn.id === workingId)?.steps.length ?? 0;
    const timer = window.setInterval(() => {
      api
        .call('assistant.chats.get', { id: chatId })
        .then((chat) => {
          setTurns(chat.messages);
          const now = chat.messages.find((m) => m.id === workingId);
          if (now && (now.steps.length > steps || now.status !== 'working')) api.cache.changedLive();
          steps = now?.steps.length ?? steps;
        })
        .catch(() => undefined);
    }, POLL_MS);
    return () => window.clearInterval(timer);
  }, [api, chatId, workingId]);
  const stop = async () => {
    if (!api || !workingId) return;
    try {
      await api.change('assistant.messages.stop', { id: workingId });
      setTurns((all) => all.map((turn) => (turn.id === workingId ? { ...turn, status: 'stopped', text: turn.text || t('assistant.stopped') } : turn)));
    } catch (caught) {
      setProblem(caught instanceof ToolCallError ? caught.message : String(caught));
    }
  };
  useEffect(() => {
    void end.current?.scrollIntoView({ block: 'end' });
  }, [turns.length, thinking, working?.steps.length]);
  useEffect(() => () => player.current?.pause(), []);

  const send = async (ask: { text?: string; audio?: AudioFile; askFirst?: boolean; attachments?: AudioFile[] }) => {
    if (!api || thinking || working) return;
    setProblem(null);
    setThinking(true);
    if (ask.text) setLastAsk({ text: ask.text });
    const recordId = recordInPath(pathname);
    if (ask.text) setTurns((all) => [...all, { id: `asking-${all.length}`, role: 'user', status: 'done', text: ask.text ?? '', spoken: false, previews: [], steps: [] }]);
    try {
      const { data } = await api.change('assistant.messages.send', {
        ...(chatId ? { chatId } : {}),
        ...(ask.text ? { text: ask.text } : {}),
        ...(ask.audio ? { audio: ask.audio } : {}),
        ...(ask.attachments?.length ? { attachments: ask.attachments } : {}),
        context: {
          screen,
          ...(recordId ? { recordId } : {}),
          timeZone: prefs.timeZone,
          ...(about.length ? { about: about.map((a) => ({ kind: a.kind, id: a.id, ...(a.part ? { part: a.part } : {}) })) } : {}),
        },
        mode: ask.askFirst || firstRun ? 'ask' : mode,
        ...(useLarger ? { largerModel: true } : {}),
      });
      setChatId(data.chat.id);
      setTurns((all) => [
        ...all.filter((turn) => !turn.id.startsWith('asking-')),
        { id: data.asked.id, role: 'user', status: 'done', text: data.asked.text, spoken: data.asked.spoken, previews: [], steps: [] },
        { id: data.message.id, role: 'assistant', status: data.message.status, text: data.message.text, spoken: false, previews: data.message.previews, steps: data.message.toolCalls.map(stepOf) },
      ]);
      if (data.message.toolCalls.some((call) => call.tool === 'ai.web.search' && call.ok && call.result && typeof call.result === 'object' && 'groundedAnswerId' in call.result)) {
        const id = data.message.id;
        void api.call('assistant.chats.get', { id: data.chat.id }).then(
          (chat) => {
            const answer = chat.messages.find((message) => message.id === id)?.groundedAnswer ?? null;
            setTurns((all) => all.map((turn) => turn.id === id ? { ...turn, groundedAnswer: answer } : turn));
          },
          () => setTurns((all) => all.map((turn) => turn.id === id ? { ...turn, groundedAnswer: null } : turn)),
        );
      }
      if (data.message.toolCalls.some((call) => call.ok && call.entryId)) api.cache.changedLive();
      if (ask.audio && data.message.speech) {
        const answer = data.message.speech;
        player.current = new Audio(`data:${answer.contentType};base64,${answer.contentBase64}`);
        void player.current.play().catch(() => undefined);
      }
    } catch (caught) {
      setTurns((all) => all.map((turn) => (turn.id.startsWith('asking-') ? { ...turn, id: `refused-${turn.id}` } : turn)));
      setProblem(caught instanceof ToolCallError ? caught.message : String(caught));
    } finally {
      setThinking(false);
    }
  };

  const changeCard = (card: PreviewCard) => {
    setTurns((all) => all.map((turn) => ({ ...turn, previews: turn.previews.map((p) => (p.id === card.id ? card : p)) })));
    if (card.status === 'confirmed') api?.cache.changedLive();
  };

  const startNew = () => {
    setChatId(null);
    setTurns([]);
    setShowChats(false);
    setProblem(null);
    setAbout([]);
    setLastAsk(null);
  };

  return (
    <>
      <div className="flex shrink-0 items-center gap-1 border-b border-border px-2 py-1">
        <Button variant="ghost" size="sm" onClick={startNew} data-testid="assistant-new-chat">
          <Icon icon={Plus} size="sm" />
          {t('assistant.newChat')}
        </Button>
        <Button variant={showChats ? 'secondary' : 'ghost'} size="sm" aria-expanded={showChats} onClick={() => setShowChats((v) => !v)} data-testid="assistant-chats">
          <Icon icon={History} size="sm" />
          {t('assistant.chats')}
        </Button>
        <Button variant="ghost" size="sm" className="ms-auto" aria-pressed={shownMode === 'auto'} title={t(shownMode === 'auto' ? 'assistant.mode.autoHint' : 'assistant.mode.askHint')} onClick={switchMode} disabled={firstRun} data-testid="assistant-mode">
          {t(shownMode === 'auto' ? 'assistant.mode.auto' : 'assistant.mode.ask')}
        </Button>
      </div>
      {showChats ? (
        <ul className="max-h-60 shrink-0 overflow-y-auto border-b border-border p-1" aria-label={t('assistant.chats')}>
          {(chats.data?.chats ?? []).map((chat) => (
            <li key={chat.id}>
              <button
                type="button"
                className={cn('flex h-row w-full items-center rounded-md px-2 text-start text-body hover:bg-hover', chat.id === chatId && 'bg-selected')}
                onClick={() => {
                  setTurns([]);
                  setChatId(chat.id);
                  setShowChats(false);
                }}
              >
                <span className="min-w-0 flex-1 truncate">{chat.title || t('assistant.untitled')}</span>
                <span className="shrink-0 ps-2 text-caption text-text-muted">{new Intl.DateTimeFormat(prefs.locale, { month: 'short', day: 'numeric' }).format(new Date(chat.updatedAt))}</span>
              </button>
            </li>
          ))}
          {chats.data && chats.data.chats.length === 0 ? <li className="px-2 py-2 text-small text-text-muted">{t('assistant.noChats')}</li> : null}
        </ul>
      ) : null}
      <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto px-4 py-3" data-testid="assistant-messages" aria-live="polite">
        {turns.length === 0 && !thinking ? (
          firstRun ? (
            <SetUpStart onPick={(kind) => void send({ text: t('assistant.setUp.ask', { kind }), askFirst: true })} />
          ) : (
            <div className="flex flex-1 flex-col justify-center gap-4">
              <EmptyState icon={Sparkles} title={t('shell.assistant.emptyTitle')} description={t('shell.assistant.emptyDescription')} />
              <Suggestions area={pathname.split('/')[3] ?? ''} onPick={(text) => setQuestion(text)} />
            </div>
          )
        ) : null}
        {turns.map((turn) => (
          <div key={turn.id} className={cn('flex flex-col gap-2', turn.role === 'user' ? 'items-end' : 'items-start')} data-testid={`assistant-turn-${turn.role}`}>
            {turn.text ? (
              <p className={cn('max-w-full whitespace-pre-wrap break-words text-message', turn.role === 'user' ? 'rounded-lg bg-bubble-out px-3 py-2 text-bubble-out-text' : 'text-text')}>
                {turn.spoken ? <Icon icon={Mic} size="xs" className="me-1 inline" /> : null}
                {turn.role === 'assistant' ? <AnswerText text={turn.text} /> : turn.text}
              </p>
            ) : null}
            {turn.groundedAnswer !== undefined ? <GoogleGroundedAnswer answer={turn.groundedAnswer} unavailable={t('ai.assistant.groundedUnavailable')} /> : null}
            {turn.steps.length ? <Steps steps={turn.steps} /> : null}
            {turn.role === 'assistant' && turn.text && turn.status !== 'working' ? <CopyAnswer text={turn.text} /> : null}
            {turn.previews.map((card) => (
              <div key={card.id} className="w-full">
                <PreviewCardView card={card} onChange={changeCard} />
              </div>
            ))}
          </div>
        ))}
        {thinking ? (
          <p className="flex items-center gap-2 text-small text-text-muted" data-testid="assistant-thinking">
            <Icon icon={LoaderCircle} size="sm" className="animate-spin" />
            {t('assistant.thinking')}
          </p>
        ) : null}
        {working && !thinking ? (
          <div className="flex items-center gap-2 text-small text-text-muted" data-testid="assistant-working">
            <Icon icon={LoaderCircle} size="sm" className="animate-spin" />
            <span className="flex-1">{t('assistant.background')}</span>
          </div>
        ) : null}
        {problem ? (
          <Notice
            tone="danger"
            title={t('assistant.problem')}
            description={problem}
            action={
              lastAsk ? (
                <Button size="sm" variant="secondary" onClick={() => void send(lastAsk)} data-testid="assistant-retry">
                  <Icon icon={RotateCcw} size="sm" />
                  {t('assistant.retry')}
                </Button>
              ) : undefined
            }
          />
        ) : null}
        <div ref={end} />
      </div>
      <div className="shrink-0 p-3">
        <PanelComposer
          value={question}
          onValueChange={setQuestion}
          onSubmit={() => {
            const text = question.trim();
            if (!text) return;
            setQuestion('');
            const sending = files;
            setFiles([]);
            void send({ text, ...(sending.length ? { attachments: sending } : {}) });
          }}
          disabled={thinking || working !== undefined}
          busy={thinking || working !== undefined}
          {...(working && !thinking ? { onStop: () => void stop() } : {})}
          chips={[...about.map((a) => ({ key: `${a.kind}:${a.id}:${a.part ?? ''}`, label: a.label, icon: FileText })), ...files.map((f, i) => ({ key: `file:${i}`, label: f.name, icon: Paperclip }))]}
          onRemoveChip={(key) =>
            key.startsWith('file:') ? setFiles((all) => all.filter((_, i) => `file:${i}` !== key)) : setAbout((all) => all.filter((a) => `${a.kind}:${a.id}:${a.part ?? ''}` !== key))
          }
          {...(dictate ? { transcribe: dictate } : {})}
          onDictationProblem={setProblem}
          autoFocus
          tools={
            <>
            <Button variant="ghost" size="icon-sm" aria-label={t('assistant.attach')} title={t('assistant.attachHint')} disabled={thinking || working !== undefined || files.length >= MOST_FILES} onClick={() => picker.current?.click()} data-testid="assistant-attach">
              <Icon icon={Paperclip} />
            </Button>
            <input ref={picker} type="file" multiple hidden accept={ATTACHABLE} onChange={(e) => void attach(e.target.files)} data-testid="assistant-attach-input" />
            <ModelPicker
              label={t('assistant.model.label')}
              value={useLarger ? 'larger' : 'everyday'}
              onValueChange={pickModel}
              disabled={thinking || working !== undefined}
              testId="assistant-model"
              options={[
                { key: 'everyday', name: t('assistant.model.everyday'), description: t('assistant.model.everydayHint') },
                ...(largerOffered
                  ? [{ key: 'larger', name: t('assistant.model.larger'), description: times && times > 1 ? t('assistant.model.largerHint', { times }) : t('assistant.model.largerHintPlain') }]
                  : []),
              ]}
            />
            </>
          }
        />
      </div>
    </>
  );
}

const KINDS = ['salon', 'trades', 'cleaning', 'fitness', 'coaching', 'restaurant', 'real-estate', 'retail', 'agency', 'photography'] as const;

function SetUpStart({ onPick }: { onPick: (kind: string) => void }) {
  const { t } = useApp();
  return (
    <div className="flex flex-1 flex-col justify-center gap-3" data-testid="assistant-setup">
      <div className="flex flex-col gap-1">
        <span className="text-heading text-text">{t('assistant.setUp.title')}</span>
        <span className="text-body text-text-secondary">{t('assistant.setUp.description')}</span>
      </div>
      <div className="flex flex-wrap gap-1.5">
        {KINDS.map((k) => (
          <Button key={k} size="sm" variant="secondary" onClick={() => onPick(t(`assistant.setUp.kind.${k}` as Parameters<typeof t>[0]).toLowerCase())} data-testid={`setup-kind-${k}`}>
            {t(`assistant.setUp.kind.${k}` as Parameters<typeof t>[0])}
          </Button>
        ))}
      </div>
      <span className="text-small text-text-muted">{t('assistant.setUp.other')}</span>
    </div>
  );
}

function Steps({ steps }: { steps: readonly Step[] }) {
  const { t } = useApp();
  const pathname = useRouterState({ select: (state) => state.location.pathname });
  const api = useOptionalApi();
  const [undone, setUndone] = useState<Record<string, string>>({});
  const changes = steps.filter((s) => s.ok && s.entryId && UNDOABLE_TOOLS.has(s.tool));
  const others = steps.filter((s) => !changes.includes(s));
  const undo = (entryId: string) => {
    if (!api) return;
    setUndone((u) => ({ ...u, [entryId]: 'undoing' }));
    undoEntry(api, entryId)
      .then(() => {
        setUndone((u) => ({ ...u, [entryId]: 'undone' }));
        api.cache.changedLive();
      })
      .catch((caught: unknown) => setUndone((u) => ({ ...u, [entryId]: caught instanceof ToolCallError ? caught.message : String(caught) })));
  };
  return (
    <div className="flex w-full flex-col gap-1 text-small" data-testid="assistant-steps">
      {changes.map((step, i) => {
        const state = step.entryId ? undone[step.entryId] : undefined;
        return (
          <div key={`c${i}`} className="flex items-center gap-2 rounded-md border border-border px-2 py-1" data-testid="assistant-change">
            <Icon icon={Check} size="sm" className="shrink-0 text-success" />
            {(() => {
              const page = state === 'undone' ? null : recordPage(pathname, step);
              const words = actionWords(step.tool);
              return page ? (
                <Link to={page} className="min-w-0 flex-1 truncate text-text-accent hover:underline" data-testid="assistant-change-link">
                  {words}
                </Link>
              ) : (
                <span className={cn('min-w-0 flex-1 truncate text-text', state === 'undone' && 'text-text-muted line-through')}>{words}</span>
              );
            })()}
            {state === 'undone' ? (
              <span className="text-caption text-text-muted">{t('assistant.undone')}</span>
            ) : (
              <Button variant="ghost" size="sm" className="h-6 px-1.5 pointer-coarse:h-control-sm" disabled={state === 'undoing'} onClick={() => step.entryId && undo(step.entryId)} data-testid="assistant-change-undo">
                <Icon icon={Undo2} size="xs" />
                {t('assistant.undo')}
              </Button>
            )}
            {state && state !== 'undone' && state !== 'undoing' ? <span className="text-caption text-danger" role="alert">{state}</span> : null}
          </div>
        );
      })}
      {others.length ? (
        <details className="group text-caption text-text-muted">
          <summary className="flex cursor-pointer list-none items-center gap-1 hover:text-text" data-testid="assistant-steps-toggle">
            <Icon icon={ChevronRight} size="xs" className="transition-transform group-open:rotate-90 rtl:-scale-x-100" />
            {t('assistant.steps', { count: others.length })}
          </summary>
          <ul className="mt-1 flex flex-col gap-0.5 ps-4">
            {others.map((call, i) => (
              <li key={i} className={cn(!call.ok && 'text-danger')}>
                {call.ok ? t('assistant.used', { tool: actionWords(call.tool) }) : t('assistant.refused', { tool: actionWords(call.tool), reason: call.error ?? '' })}
              </li>
            ))}
          </ul>
        </details>
      ) : null}
    </div>
  );
}

function CopyAnswer({ text }: { text: string }) {
  const { t } = useApp();
  const [copied, setCopied] = useState(false);
  return (
    <Button
      variant="ghost"
      size="sm"
      className="-mt-1 h-6 px-1.5 text-caption text-text-muted pointer-coarse:h-control-sm"
      onClick={() =>
        void navigator.clipboard?.writeText(text).then(() => {
          setCopied(true);
          window.setTimeout(() => setCopied(false), 1500);
        })
      }
      data-testid="assistant-copy"
    >
      <Icon icon={copied ? Check : Copy} size="xs" />
      {copied ? t('assistant.copied') : t('assistant.copy')}
    </Button>
  );
}

const SUGGESTED: Record<string, readonly ('a' | 'b' | 'c')[]> = { contacts: ['a', 'b', 'c'], conversations: ['a', 'b', 'c'], opportunities: ['a', 'b', 'c'], calendars: ['a', 'b', 'c'], sites: ['a', 'b', 'c'], automation: ['a', 'b', 'c'], payments: ['a', 'b', 'c'] };

function Suggestions({ area, onPick }: { area: string; onPick: (text: string) => void }) {
  const { t } = useApp();
  const key = area in SUGGESTED ? area : 'home';
  return (
    <ul className="flex flex-col gap-1.5" data-testid="assistant-suggestions">
      {(['a', 'b', 'c'] as const).map((n) => {
        const text = t(`assistant.suggest.${key}.${n}` as Parameters<typeof t>[0]);
        return (
          <li key={n}>
            <button type="button" className="w-full rounded-lg border border-border px-3 py-2 text-start text-body text-text-secondary hover:bg-hover hover:text-text" onClick={() => onPick(text)} data-testid="assistant-suggestion">
              {text}
            </button>
          </li>
        );
      })}
    </ul>
  );
}

const ADDRESS = /https?:\/\/[^\s<>()"']+[^\s<>()"'.,;:!?]/g;

function AnswerText({ text }: { text: string }) {
  const parts: ReactNode[] = [];
  let last = 0;
  for (const match of text.matchAll(ADDRESS)) {
    const at = match.index;
    const url = URL.canParse(match[0]) ? new URL(match[0]) : null;
    if (url === null || url.origin !== window.location.origin) continue;
    parts.push(text.slice(last, at));
    parts.push(
      <Link key={at} to={url.pathname + url.search} className="text-text-accent underline underline-offset-2">
        {match[0].length > 48 ? `${url.host}/…${url.pathname.slice(-24)}` : match[0]}
      </Link>,
    );
    last = at + match[0].length;
  }
  parts.push(text.slice(last));
  return <>{parts}</>;
}
