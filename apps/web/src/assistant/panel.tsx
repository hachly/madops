// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { isWalletRefusal, walletStop } from '@mados/shared';
import { readableZone } from '@mados/shared/local-time';
import { displayPhone } from '@mados/shared/phone';
import { recordInPath } from '../shared/record-path.ts';
import { AiComposer, Badge, Button, cn, Icon, ModelPicker, Notice } from '@mados/ui';
import { Link, useParams, useRouterState } from '@tanstack/react-router';
import { Check, ChevronRight, CircleAlert, Copy, FileText, Paperclip, History, LoaderCircle, Mic, Plus, RotateCcw, Sparkles, Undo2, X } from 'lucide-react';
import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { useOptionalApi, useToolQuery, type Api } from '../api/api-context.tsx';
import { newOperationId, errorOf } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { modelName } from '../ai/models.ts';
import { READ_TOOLS, UNDOABLE_TOOLS } from '../api/reads.generated.ts';
import { TopUpLink } from '../conversations/not-sent.tsx';
import { mayUndo } from '../records/undo.ts';
import { actionWords, doneWords } from '../shared/actions.ts';
import { useComposerText, useTranscribe } from '../shared/ai-box.tsx';
import { IfMay } from '../shared/may.tsx';
import { recordPage } from '../shared/record-path.ts';
import { usePhone } from '../shared/use-phone.ts';
import { PreviewCardView } from './preview-card.tsx';
import type { AboutChip } from '../shell/assistant-panel.tsx';
import { AppErrorBoundary } from '../shell/stale-build.tsx';
import { AccountScope } from '../shell/scope.tsx';
import { GoogleGroundedAnswer } from './google-answer.tsx';
import { ask, changeTalk, openTalk, refresh, stop, unanswered, useOpenTalk } from './talks.ts';
import type { AudioFile, PreviewCard, Step } from './types.ts';
import { undoneWords } from '../shared/act.tsx';
import { useUndoEntry } from '../shared/undo-ahead.tsx';

const POLL_MS = 2_000;

export interface PanelPrompt {
  text: string;
  at: number;
  about?: readonly AboutChip[];
  chatId?: string;
}

export function AssistantPanel({ screen, onClose, firstRun = false, prompt }: { screen: string; onClose: () => void; firstRun?: boolean; prompt?: PanelPrompt }) {
  const { t } = useApp();
  const api = useOptionalApi();
  const ref = useRef<HTMLElement>(null);
  const coversPage = usePhone();

  useLayoutEffect(() => {
    const page = document.documentElement;
    page.toggleAttribute('data-docked', true);
    return () => void page.toggleAttribute('data-docked', false);
  }, []);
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
      <div className="hidden w-90 shrink-0 min-[64rem]:block" aria-hidden="true" />
      <aside
        ref={ref}
        popover="manual"
        aria-label={t('shell.assistant.title')}
        data-testid="assistant-panel"
        onClick={(e) => {
          if (coversPage && e.target instanceof Element && e.target.closest('a[href^="/"]')) onClose();
        }}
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
          <AppErrorBoundary part><Conversation api={api} firstRun={firstRun} {...(prompt ? { prompt } : {})} /></AppErrorBoundary>
        ) : (
          <>
            <div className="min-h-0 flex-1" />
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
const ATTACHABLE = '.pdf,.txt,.md,.csv,.json,.xml,.html,.rtf,.doc,.docx,.odt,.xls,.xlsx,.ods,.ppt,.pptx,.odp,image/*,audio/*,video/*';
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

function Conversation({ api, firstRun, prompt }: { api: Api; firstRun: boolean; prompt?: PanelPrompt }) {
  const { t, prefs, format } = useApp();
  const [mode, setMode] = useState<'auto' | 'ask'>(savedMode);
  const switchMode = () => {
    const next = mode === 'auto' ? 'ask' : 'auto';
    setMode(next);
    try {
      window.localStorage.setItem(MODE_KEY, next);
    } catch {
    }
  };
  const { cache } = api;
  const pathname = useRouterState({ select: (state) => state.location.pathname });
  const talk = useOpenTalk(cache);
  const talkKey = talk?.key ?? null;
  const chatId = talk?.chatId ?? null;
  const turns = talk?.turns ?? [];
  const loading = talk === null || talk.turns === null;
  const thinking = Boolean(talk?.asking);
  const problem = talk?.problem ?? null;
  const retry = talk?.retry ?? null;
  const setProblem = (next: string | null) => talkKey && changeTalk(cache, talkKey, () => ({ problem: next === null ? null : { message: next } }));
  const [showChats, setShowChats] = useState(false);
  const [model, setModel] = useState<ModelKey>(savedModel);
  const priced = useToolQuery('assistant.models.list', {});
  const choice = (key: ModelKey) => priced.data?.models.find((m) => m.key === key);
  const nameOf = (key: ModelKey) => modelName(choice(key)?.model ?? '') || undefined;
  const largerOffered = Boolean(choice('larger')?.model);
  const useLarger = model === 'larger' && (largerOffered || priced.data === undefined);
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
  const [aboutPath, setAboutPath] = useState<string | null>(prompt?.about?.length ? pathname : null);
  useEffect(() => {
    if (!prompt) return;
    if (prompt.text) setQuestion(prompt.text);
    setAbout(prompt.about ?? []);
    setAboutPath(prompt.about?.length ? pathname : null);
    if (prompt.chatId) openTalk(cache, prompt.chatId);
  }, [prompt]);
  useEffect(() => {
    if (aboutPath === null || pathname === aboutPath) return;
    setAbout([]);
    setAboutPath(null);
    setQuestion((q) => (q === prompt?.text ? '' : q));
  }, [pathname, aboutPath, prompt?.text]);
  const startsNew = useRef(firstRun || (prompt !== undefined && !prompt.chatId));
  const chats = useToolQuery('assistant.chats.list', showChats || (talk === null && !startsNew.current) ? {} : null);
  const lastChat = chats.data?.chats.find((chat) => chat.via === 'panel')?.id ?? null;
  useEffect(() => {
    if (startsNew.current) {
      startsNew.current = false;
      openTalk(cache, null);
    } else if (talk === null && !prompt?.chatId && (chats.data || chats.error)) openTalk(cache, lastChat);
  }, [cache, talk === null, chats.data, chats.error, lastChat]);
  const end = useRef<HTMLDivElement>(null);
  const answer = useRef<HTMLParagraphElement>(null);

  useEffect(() => {
    if (talkKey) void refresh(api, talkKey).catch(() => undefined);
  }, [api, talkKey]);
  const working = turns.find((turn) => turn.status === 'working');
  const steps = turns.reduce((all, turn) => all + turn.steps.length, 0);
  const settling = talk?.settling ?? 0;
  const watched = talkKey !== null && (working !== undefined || settling > Date.now());
  useEffect(() => {
    if (!watched || talkKey === null) return;
    let had = steps;
    const timer = window.setInterval(() => {
      if (!working && Date.now() > settling) return window.clearInterval(timer);
      refresh(api, talkKey)
        .then((messages) => {
          const now = messages.reduce((all, turn) => all + turn.steps.length, 0);
          if (now > had || (working && messages.find((m) => m.id === working.id)?.status !== 'working')) cache.changedLive();
          had = now;
        })
        .catch(() => undefined);
    }, POLL_MS);
    return () => window.clearInterval(timer);
  }, [api, cache, talkKey, watched, working?.id, settling]);
  useEffect(() => {
    if (answer.current && !thinking && !working) answer.current.scrollIntoView({ block: 'start' });
    else end.current?.scrollIntoView({ block: 'end' });
  }, [talkKey, turns.length, thinking, working?.id, working?.steps.length]);

  const send = (asked: { text: string; attachments?: AudioFile[] }) => {
    if (talkKey === null || loading || thinking || working) return;
    const recordId = recordInPath(pathname);
    const lost = chatId ? [] : unanswered(turns);
    const input = {
      ...(chatId ? { chatId } : lost.length ? { after: lost } : {}),
      text: asked.text,
      ...(asked.attachments?.length ? { attachments: asked.attachments } : {}),
      context: {
        screen: pathname.split('/')[3] ?? '',
        ...(recordId ? { recordId } : {}),
        timeZone: prefs.timeZone,
        ...(about.length ? { about: about.map((a) => ({ kind: a.kind, id: a.id, ...(a.part ? { part: a.part } : {}) })) } : {}),
      },
      mode,
      ...(useLarger ? { largerModel: true } : {}),
    };
    void ask(api, talkKey, { operationId: newOperationId(), input }, t('assistant.cutOff'));
  };

  const changeCard = (card: PreviewCard) => {
    if (talkKey) changeTalk(cache, talkKey, (now) => ({ turns: (now.turns ?? []).map((turn) => ({ ...turn, previews: turn.previews.map((p) => (p.id === card.id ? card : p)) })) }));
    if (talkKey && card.status !== 'open') void refresh(api, talkKey).catch(() => undefined);
    if (card.status === 'confirmed') cache.changedLive();
    else if (card.status === 'dismissed') cache.invalidate('assistant.chats.list', 'needs-attention.list');
  };

  const startNew = () => {
    openTalk(cache, null);
    setShowChats(false);
    setAbout([]);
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
        <Button variant="ghost" size="sm" className="ms-auto" aria-pressed={mode === 'auto'} title={t(mode === 'auto' ? 'assistant.mode.autoHint' : 'assistant.mode.askHint')} onClick={switchMode} data-testid="assistant-mode">
          {t(mode === 'auto' ? 'assistant.mode.auto' : 'assistant.mode.ask')}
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
                  openTalk(cache, chat.id);
                  setShowChats(false);
                }}
              >
                <span className="min-w-0 flex-1 truncate">{chat.title || t('assistant.untitled')}</span>
                {chat.waiting.length ? <Badge tone="warning" className="ms-2 shrink-0" data-testid="assistant-chat-waiting">{t('assistant.card.label')}</Badge> : null}
                <span className="shrink-0 ps-2 text-caption text-text-muted">{new Intl.DateTimeFormat(format.dateLocale, { timeZone: readableZone(prefs.timeZone), month: 'short', day: 'numeric' }).format(new Date(chat.updatedAt))}</span>
              </button>
            </li>
          ))}
          {chats.data && chats.data.chats.length === 0 ? <li className="px-2 py-2 text-small text-text-muted">{t('assistant.noChats')}</li> : null}
        </ul>
      ) : null}
      <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto px-4 py-3" data-testid="assistant-messages" aria-live="polite">
        {turns.length === 0 && !thinking && !loading ? (
          firstRun ? (
            <SetUpStart onPick={(kind) => send({ text: t('assistant.setUp.ask', { kind }) })} />
          ) : (
            <div className="flex flex-1 flex-col justify-center">
              <Suggestions area={pathname.split('/')[3] ?? ''} onPick={(text) => setQuestion(text)} />
            </div>
          )
        ) : null}
        {turns.map((turn, i) => (
          <div key={turn.id} className={cn('flex flex-col gap-2', turn.role === 'user' ? 'items-end' : 'items-start')} data-testid={`assistant-turn-${turn.role}`}>
            {turn.steps.length ? <Steps steps={turn.steps} /> : null}
            {turn.groundedAnswers?.map((found, n) => <GoogleGroundedAnswer key={n} answer={found} unavailable={t('ai.assistant.groundedUnavailable')} />)}
            {turn.text ? (
              <p ref={i === turns.length - 1 && turn.role === 'assistant' ? answer : undefined} className={cn('max-w-full whitespace-pre-wrap break-words text-message', turn.role === 'user' ? 'rounded-lg bg-bubble-out px-3 py-2 text-bubble-out-text' : 'text-text')}>
                {turn.spoken ? <Icon icon={Mic} size="xs" className="me-1 inline" /> : null}
                {turn.role === 'assistant' ? <AnswerText text={turn.text} /> : turn.text}
              </p>
            ) : null}
            {turn.role === 'assistant' && i === turns.length - 1 && turn.status === 'stopped' && !thinking ? (
              <span className="flex flex-wrap items-center gap-2">
                {turn.refusal ? <WalletFix reason={turn.refusal} /> : null}
                <Button size="sm" variant="secondary" onClick={() => send({ text: t('assistant.carryOnSays') })} data-testid="assistant-carry-on">
                  {t('assistant.carryOn')}
                </Button>
              </span>
            ) : null}
            {turn.role === 'assistant' && turn.text && turn.status !== 'working' ? <CopyAnswer text={turn.text} /> : null}
            {[...new Set(turn.steps.flatMap((step) => step.signInPage ?? []))].map((page) => (
              <SignInButton key={page} page={page} />
            ))}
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
            {t(talk?.stopping ? 'assistant.stopping' : 'assistant.thinking')}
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
            description={problem.message}
            action={
              <span className="flex flex-wrap items-center gap-2">
                {problem.reason ? <WalletFix reason={problem.reason} /> : null}
                {retry && talkKey ? (
                  <Button size="sm" variant="secondary" onClick={() => void ask(api, talkKey, retry, t('assistant.cutOff'))} data-testid="assistant-retry">
                    <Icon icon={RotateCcw} size="sm" />
                    {t('assistant.retry')}
                  </Button>
                ) : talk?.turns === null && talkKey ? (
                  <Button size="sm" variant="secondary" onClick={() => void refresh(api, talkKey).catch(() => undefined)} data-testid="assistant-reload">
                    <Icon icon={RotateCcw} size="sm" />
                    {t('assistant.retry')}
                  </Button>
                ) : null}
              </span>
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
            send({ text, ...(sending.length ? { attachments: sending } : {}) });
          }}
          disabled={loading || thinking || working !== undefined}
          busy={thinking || working !== undefined}
          {...((thinking || working) && talkKey && !talk?.stopping ? { onStop: () => void stop(api, talkKey, t('assistant.stopped')) } : {})}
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
                { key: 'everyday', name: t('assistant.model.everyday'), description: nameOf('everyday') },
                ...(largerOffered
                  ? [{ key: 'larger', name: t('assistant.model.larger'), description: [nameOf('larger'), t('ai.level.thinking', { level: t('ai.level.high') })].filter(Boolean).join(' · ') }]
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
      <span className="text-heading text-text">{t('assistant.setUp.title')}</span>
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

const FOLDED_FROM = 3;

function Steps({ steps }: { steps: readonly Step[] }) {
  const { t, format } = useApp();
  const pathname = useRouterState({ select: (state) => state.location.pathname });
  const api = useOptionalApi();
  const [undone, setUndone] = useState<Record<string, { state: 'undoing' | 'undone' | 'refused'; said?: string }>>({});
  const changes = steps.filter((s) => s.ok && s.entryId && UNDOABLE_TOOLS.has(s.tool));
  const objects = useToolQuery('custom-objects.list', changes.some((s) => s.kind?.startsWith('custom:')) ? {} : null).data?.objects;
  const told = steps.filter((s) => !changes.includes(s) && (s.ok ? s.sent : !s.repaired && !READ_TOOLS.has(s.tool)));
  const others = steps.filter((s) => !changes.includes(s) && !told.includes(s));
  const undoEntry = useUndoEntry();
  const undo = (entryId: string, tool: string) => {
    if (!api) return;
    setUndone((u) => ({ ...u, [entryId]: { state: 'undoing' } }));
    undoEntry(api, entryId, tool)
      .then((result) => {
        if (!result) return setUndone((u) => Object.fromEntries(Object.entries(u).filter(([id]) => id !== entryId)));
        const { conflicts } = result;
        setUndone((u) => ({ ...u, [entryId]: { state: 'undone', ...(conflicts.length ? { said: undoneWords(t, conflicts.map((c) => c.reason)) } : {}) } }));
        api.cache.changedLive();
      })
      .catch((caught: unknown) => setUndone((u) => ({ ...u, [entryId]: { state: 'refused', said: errorOf(caught).message } })));
  };
  const did = (step: Step, count = 1) => doneWords(step.tool, t, count, step.tool.startsWith('custom-objects.records.') ? objects?.find((o) => o.kind === step.kind) : undefined);
  const change = (step: Step, words: string, key: string) => {
    const { state, said } = (step.entryId ? undone[step.entryId] : undefined) ?? {};
    const page = state === 'undone' ? null : recordPage(pathname, step);
    return (
      <div key={key} className="flex items-center gap-2 px-2 py-1" data-testid="assistant-change">
        <Icon icon={Check} size="sm" className="shrink-0 text-success" />
        {page ? (
          <Link to={page} className="min-w-0 flex-1 truncate text-text-accent hover:underline" data-testid="assistant-change-link">
            {words}
          </Link>
        ) : (
          <span className={cn('min-w-0 flex-1 truncate text-text', state === 'undone' && 'text-text-muted line-through')}>{words}</span>
        )}
        {state === 'undone' ? (
          <span className="text-caption text-text-muted" role="status">{said ?? t('assistant.undone')}</span>
        ) : api && mayUndo(api.cache, step.tool) ? (
          <Button variant="ghost" size="sm" className="h-6 px-1.5 pointer-coarse:h-control-sm" disabled={state === 'undoing'} onClick={() => step.entryId && undo(step.entryId, step.tool)} data-testid="assistant-change-undo">
            <Icon icon={Undo2} size="xs" />
            {t('assistant.undo')}
          </Button>
        ) : null}
        {state === 'refused' ? <span className="text-caption text-danger" role="alert">{said}</span> : null}
      </div>
    );
  };
  const groups = [...Map.groupBy(changes, (step) => `${step.tool} ${step.kind ?? ''}`)];
  const problems = [...Map.groupBy(told, (step) => (step.ok && !step.sent?.problem ? `sent ${step.sent?.to.join()}` : `${step.tool} ${step.error ?? step.sent?.problem}`))];
  return (
    <div className="flex w-full flex-col gap-1 text-small" data-testid="assistant-steps">
      {groups.map(([key, group]) => {
        const [first] = group;
        if (!first) return null;
        if (group.length < FOLDED_FROM)
          return group.map((step, i) => (
            <div key={`${key}${i}`} className="rounded-md border border-border">
              {change(step, step.name ? t('assistant.didTo', { did: did(step), name: step.name }) : did(step), key)}
            </div>
          ));
        const names = group.flatMap((step) => (step.name ? [step.name] : []));
        return (
          <details key={key} className="group rounded-md border border-border" data-testid="assistant-changes">
            <summary className="flex cursor-pointer list-none items-center gap-2 px-2 py-1 hover:bg-hover">
              <Icon icon={Check} size="sm" className="shrink-0 text-success" />
              <span className="shrink-0 text-text">{did(first, group.length)}</span>
              <span className="min-w-0 flex-1 truncate text-text-muted">{format.list(names)}</span>
              <Icon icon={ChevronRight} size="xs" className="shrink-0 text-text-muted transition-transform group-open:rotate-90 rtl:-scale-x-100" />
            </summary>
            <div className="max-h-64 overflow-y-auto border-t border-border py-1">{group.map((step, i) => change(step, step.name ?? did(step), `${key}${i}`))}</div>
          </details>
        );
      })}
      {problems.map(([key, group]) => {
        const [step] = group;
        if (!step) return null;
        const problem = step.ok ? step.sent?.problem : (step.error ?? '');
        const to = step.sent?.to.map((address) => displayPhone(address)).join(', ');
        const failed = typeof problem === 'string';
        const tool = `${actionWords(step.tool, t)}${group.length > 1 ? ` × ${group.length}` : ''}`;
        return (
          <div key={key} className="flex items-start gap-2 rounded-md border border-border px-2 py-1" data-testid={failed ? 'assistant-failed' : 'assistant-sent'}>
            <Icon icon={failed ? CircleAlert : Check} size="sm" className={cn('mt-0.5 shrink-0', failed ? 'text-danger' : 'text-success')} />
            <span className="min-w-0 flex-1 break-words text-text">{failed ? t('assistant.refused', { tool, reason: problem }) : to ? t('assistant.sentTo', { to }) : tool}</span>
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
              <li key={i}>{call.ok ? t('assistant.used', { tool: actionWords(call.tool, t) }) : t(call.repaired ? 'assistant.repaired' : 'assistant.refused', { tool: actionWords(call.tool, t), reason: call.error ?? '' })}</li>
            ))}
          </ul>
        </details>
      ) : null}
    </div>
  );
}

function SignInButton({ page }: { page: string }) {
  const { t } = useApp();
  const section = /\/settings\/([a-z-]+)$/.exec(page)?.[1];
  const name = t(section ? (`settings.section.${section}` as Parameters<typeof t>[0]) : 'sites.git.title');
  return (
    <Button asChild size="sm" variant="secondary">
      <Link to={page} data-testid="assistant-sign-in">
        {t('records.files.open', { name })}
      </Link>
    </Button>
  );
}

function WalletFix({ reason }: { reason: string }) {
  const { t } = useApp();
  const { subAccountId } = useParams({ from: '/s/$subAccountId' });
  if (!isWalletRefusal(reason)) return null;
  if (walletStop(reason) !== 'spending-cap') return <TopUpLink reason={reason} testId="assistant-top-up" />;
  return (
    <AccountScope>
      <IfMay tool="wallet.caps.update">
        <Button asChild size="sm" variant="secondary">
          <Link to="/s/$subAccountId/wallet" params={{ subAccountId }} search={{ caps: true }} data-testid="assistant-change-cap">
            {t('assistant.changeCap')}
          </Link>
        </Button>
      </IfMay>
    </AccountScope>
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
