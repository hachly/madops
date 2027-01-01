// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { AiComposer, Button, Icon, useDictation, type AiComposerProps, type ComposerText, type RecordedAudio } from '@mados/ui';
import { Check, LoaderCircle, Mic, MicOff, X } from 'lucide-react';
import { useCallback, useEffect, useState, type CSSProperties } from 'react';
import { useOptionalApi } from '../api/api-context.tsx';
import { errorOf } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';

export function useComposerText(): ComposerText {
  const { t } = useApp();
  return {
    placeholder: t('shell.assistant.placeholder'),
    send: t('shell.assistant.send'),
    stop: t('assistant.stop'),
    removeChip: (name) => t('assistant.chip.remove', { name }),
    micStart: t('assistant.voice.start'),
    micStop: t('assistant.voice.stopListening'),
    micCancel: t('assistant.voice.cancel'),
    nothingHeard: t('assistant.voice.nothingHeard'),
    micWorking: t('assistant.voice.working'),
    listening: t('assistant.voice.listeningShort'),
    micBlocked: `${t('assistant.voice.blocked')}. ${t('assistant.voice.typeInstead')}`,
    micUnavailable: `${t('assistant.voice.unavailable')}. ${t('assistant.voice.typeInstead')}`,
  };
}

export function useTranscribe(): ((audio: RecordedAudio) => Promise<string>) | undefined {
  const api = useOptionalApi();
  const transcribe = useCallback(
    async (audio: RecordedAudio) => {
      if (!api) return '';
      try {
        return (await api.change('ai.speech.transcribe', { audio })).data.text;
      } catch (caught) {
        throw new Error(errorOf(caught).message, { cause: caught });
      }
    },
    [api],
  );
  return api ? transcribe : undefined;
}

export function AiBox(props: Omit<AiComposerProps, 'text' | 'transcribe' | 'onDictationProblem'>) {
  const text = useComposerText();
  const transcribe = useTranscribe();
  const [problem, setProblem] = useState<string | null>(null);
  return (
    <div className="flex flex-col gap-1">
      <AiComposer {...props} text={text} {...(transcribe ? { transcribe } : {})} onDictationProblem={setProblem} />
      {problem ? (
        <p role="alert" className="text-small text-danger" data-testid={`${props.testId ?? 'composer'}-voice-refused`}>
          {problem}
        </p>
      ) : null}
    </div>
  );
}

export function DictateButton({
  read,
  write,
  field,
  onProblem,
  disabled = false,
  testId,
}: {
  read: () => string;
  write: (text: string) => void;
  field?: () => HTMLTextAreaElement | null;
  onProblem?: (message: string) => void;
  disabled?: boolean;
  testId: string;
}) {
  const text = useComposerText();
  const transcribe = useTranscribe();
  const voice = useDictation({ read, write, ...(field ? { field } : {}), ...(transcribe ? { transcribe } : {}), ...(onProblem ? { onProblem } : {}) });
  const listening = voice.state === 'listening';
  useEffect(() => {
    if (voice.state === 'blocked' || voice.state === 'unavailable' || voice.state === 'nothing-heard') {
      onProblem?.(voice.state === 'blocked' ? text.micBlocked : voice.state === 'unavailable' ? text.micUnavailable : text.nothingHeard);
      voice.clear();
    }
  }, [voice, onProblem, text]);
  if (listening) {
    return (
      <span className="inline-flex items-center gap-1" data-testid={`${testId}-recording`}>
        <Button variant="ghost" size="icon-sm" className="pointer-coarse:size-control" aria-label={text.micCancel} title={text.micCancel} onClick={voice.cancel} data-testid={`${testId}-cancel`}>
          <Icon icon={X} />
        </Button>
        <span className="block h-4 w-1 origin-center rounded-full bg-accent transition-transform duration-100 scale-y-(--level)" style={{ '--level': String(Math.max(0.15, voice.level)) } as CSSProperties} aria-hidden />
        <span className="font-mono text-small tabular-nums text-text-muted">
          {Math.floor(voice.elapsed / 60)}:{String(voice.elapsed % 60).padStart(2, '0')}
        </span>
        <Button variant="primary" size="icon-sm" className="pointer-coarse:size-control" aria-label={text.micStop} title={text.micStop} onClick={voice.stop} data-testid={testId}>
          <Icon icon={Check} />
        </Button>
      </span>
    );
  }
  const writing = voice.state === 'writing';
  return (
    <Button variant="ghost" size="icon-sm" className="pointer-coarse:size-control" aria-label={writing ? text.micWorking : text.micStart} title={writing ? text.micWorking : text.micStart} disabled={!transcribe || disabled || writing} onClick={() => void voice.start()} data-testid={testId}>
      <Icon icon={writing ? LoaderCircle : voice.state === 'blocked' ? MicOff : Mic} className={writing ? 'animate-spin' : undefined} />
    </Button>
  );
}
