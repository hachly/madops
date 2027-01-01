// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Input, Menu, MenuContent, MenuItem, MenuTrigger, Notice, Popover, PopoverContent, PopoverTrigger, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, cn } from '@mados/ui';
import { ChevronDown, Sparkles, Undo2 } from 'lucide-react';
import { useRef, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolInput } from '../api/tools.generated.ts';
import { errorOf } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { AiBox } from './ai-box.tsx';
import type { Replaced } from './replace-undo.ts';
import type { WriteAdapter, WriteContext, WritePlace } from './write-with-ai-adapters.ts';
import { DraftGaps, DraftSources, type DraftGap, type DraftSource } from './write-with-ai-sources.tsx';

export { editorAdapter, textareaAdapter, type WriteAdapter, type WritePlace } from './write-with-ai-adapters.ts';

const TONES = ['friendly', 'professional', 'formal', 'casual', 'warm', 'confident', 'empathetic'] as const;
const LENGTHS = ['short', 'medium', 'long'] as const;
type Length = (typeof LENGTHS)[number];
const LANGUAGES = ['en', 'es', 'fr', 'de', 'it', 'pt', 'nl', 'pl', 'tr', 'ar', 'hi', 'zh', 'ja', 'ko'] as const;
const OWN = 'own';
const HTML_WAIT_MS = 300_000;
const PANES = 'aside, [role="dialog"]';
const ANY = 'any';

type Rewrite = 'shorter' | 'longer' | 'clearer' | 'fix-spelling' | 'tone';
const REWRITES: readonly Rewrite[] = ['shorter', 'longer', 'clearer', 'fix-spelling', 'tone'];

export function WriteWithAi({
  adapter,
  context = {},
  compact = false,
  disabled = false,
  example,
  place,
  nothingSaid = false,
  testId = 'write-ai',
}: {
  adapter: WriteAdapter;
  context?: WriteContext;
  nothingSaid?: boolean;
  place?: WritePlace | undefined;
  compact?: boolean;
  disabled?: boolean;
  example?: string;
  testId?: string;
}) {
  const { t, prefs, format } = useApp();
  const api = useApi();
  const settings = useToolQuery('ai.settings.get', {});
  const [open, setOpen] = useState(false);
  const placed = useRef(false);
  const [replaced, setReplaced] = useState<readonly Replaced[]>([]);
  const [brief, setBrief] = useState('');
  const [tone, setTone] = useState<string>(ANY);
  const [ownTone, setOwnTone] = useState('');
  const [length, setLength] = useState<Length | typeof ANY>(ANY);
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<string | null>(null);
  const [limit, setLimit] = useState<number | null>(null);
  const [sources, setSources] = useState<readonly DraftSource[]>([]);
  const [gaps, setGaps] = useState<readonly DraftGap[]>([]);
  const [problem, setProblem] = useState<string | null>(null);
  const [existing, setExisting] = useState('');
  const asked = useRef(0);
  const opener = useRef<HTMLButtonElement>(null);
  const [pane, setPane] = useState<Element | null>(null);

  const toneWords = tone === OWN ? ownTone.trim() : tone === ANY ? '' : tone;
  const languageName = (code: string): string => {
    try {
      return new Intl.DisplayNames([prefs.locale], { type: 'language' }).of(code) ?? code;
    } catch {
      return code;
    }
  };

  const ask = async (input: ToolInput<'ai.text.draft'>) => {
    const mine = ++asked.current;
    setBusy(true);
    setProblem(null);
    setResult(null);
    try {
      const answer = await api.change('ai.text.draft', {
        ...input,
        ...(context.recordId ? { recordId: context.recordId } : {}),
        ...(context.conversationId ? { conversationId: context.conversationId } : {}),
        ...(context.reviewId ? { reviewId: context.reviewId } : {}),
      });
      if (mine !== asked.current) return;
      setLimit(answer.data.maxCharacters);
      setSources(answer.data.sources);
      setGaps(answer.data.gaps);
      if (answer.data.suggestion.trim() === '') setProblem(t('shared.writeAi.empty'));
      else setResult(answer.data.suggestion);
    } catch (error) {
      if (mine !== asked.current) return;
      setProblem(errorOf(error).message);
    } finally {
      if (mine === asked.current) setBusy(false);
    }
  };
  const where = { ...(place ? { place } : {}), ...(place?.kind === 'email-html' ? { timeoutMs: HTML_WAIT_MS } : {}) };
  const html = place?.kind === 'email-html';
  const replyless = Boolean(context.conversationId) && nothingSaid;
  const write = () => {
    if (brief.trim() === '' && replyless) return;
    void ask({
      action: 'draft',
      brief: brief.trim(),
      ...(html && adapter.read().trim() !== '' ? { text: adapter.read() } : {}),
      ...where,
      ...(toneWords ? { tone: toneWords } : {}),
      ...(length === ANY ? {} : { length }),
    });
  };
  const rewrite = (action: Rewrite) =>
    void ask({
      action,
      text: adapter.read(),
      ...where,
      ...(toneWords ? { tone: toneWords } : {}),
      ...(length === ANY || action !== 'clearer' ? {} : { length }),
    });
  const translate = (language: string) => void ask({ action: 'translate', text: adapter.read(), language, ...where });
  const stop = () => {
    asked.current++;
    setBusy(false);
  };
  const done = (put: (text: string) => void) => {
    if (result === null) return;
    put(result);
    placed.current = true;
    setResult(null);
    setOpen(false);
  };
  const replace = (text: string) => {
    const kept = adapter.replace(text);
    if (kept) setReplaced((all) => [...all, kept]);
  };
  const undo = () => {
    const last = replaced.at(-1);
    if (!last) return;
    adapter.undo(last);
    setReplaced(replaced.slice(0, -1));
  };
  const label = t('shared.writeAi.open');
  if (settings.data?.features.find((f) => f.feature === 'drafting')?.on === false) return null;

  const writer = (
    <Popover
      open={open}
      onOpenChange={(next) => {
        if (next) {
          setExisting(adapter.read());
          setPane(opener.current?.closest(PANES) ?? null);
        }
        setOpen(next);
      }}
    >
      <PopoverTrigger asChild>
        {compact ? (
          <Button ref={opener} size="icon-sm" variant="ghost" className="pointer-coarse:size-control" aria-label={label} title={label} disabled={disabled} data-testid={`${testId}-open`}>
            <Icon icon={Sparkles} size="sm" />
          </Button>
        ) : (
          <Button ref={opener} size="sm" variant="ghost" disabled={disabled} data-testid={`${testId}-open`}>
            <Icon icon={Sparkles} size="sm" />
            {label}
          </Button>
        )}
      </PopoverTrigger>
      <PopoverContent
        align="start"
        side="top"
        {...(pane ? { collisionBoundary: pane } : {})}
        className="flex max-h-(--radix-popover-content-available-height) w-104 max-w-(--radix-popover-content-available-width) min-w-72 flex-col gap-3 overflow-y-auto pointer-coarse:[&_button]:min-h-control pointer-coarse:[&_button]:min-w-control"
        aria-label={label}
        onCloseAutoFocus={(e) => {
          if (placed.current) e.preventDefault();
          placed.current = false;
        }}
        data-testid={`${testId}-panel`}
      >
        <p className="text-body-medium text-text">{label}</p>
        <AiBox
          value={brief}
          onValueChange={setBrief}
          onSubmit={write}
          busy={busy}
          onStop={stop}
          autoFocus
          maxLength={2_000}
          placeholder={example ?? (context.conversationId && !replyless ? t('shared.writeAi.placeholderReply') : t('shared.writeAi.placeholder'))}
          testId={`${testId}-box`}
          tools={
            <>
              <Select value={tone} onValueChange={setTone}>
                <SelectTrigger aria-label={t('shared.writeAi.tone')} className="h-control-sm w-auto min-w-0 border-transparent bg-transparent px-2 text-control-sm shadow-none hover:bg-hover" data-testid={`${testId}-tone`}>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value={ANY}>{t('shared.writeAi.toneAny')}</SelectItem>
                  {TONES.map((value) => (
                    <SelectItem key={value} value={value}>
                      {t(`shared.writeAi.tones.${value}` as MessageKey)}
                    </SelectItem>
                  ))}
                  <SelectItem value={OWN}>{t('shared.writeAi.toneOwn')}</SelectItem>
                </SelectContent>
              </Select>
              <Select value={length} onValueChange={(next) => setLength(next as Length | typeof ANY)}>
                <SelectTrigger aria-label={t('shared.writeAi.length')} className="h-control-sm w-auto min-w-0 border-transparent bg-transparent px-2 text-control-sm shadow-none hover:bg-hover" data-testid={`${testId}-length`}>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value={ANY}>{t('shared.writeAi.lengthAny')}</SelectItem>
                  {LENGTHS.map((value) => (
                    <SelectItem key={value} value={value}>
                      {t(`shared.writeAi.lengths.${value}` as MessageKey)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </>
          }
        />
        {context.conversationId && brief.trim() === '' && !busy ? (
          <span className="self-start" title={replyless ? t('shared.writeAi.nothingSaid') : undefined} data-testid={`${testId}-reply-why`}>
            <Button size="sm" variant="secondary" disabled={replyless} onClick={write} data-testid={`${testId}-reply`}>
              <Icon icon={Sparkles} size="sm" />
              {t('shared.writeAi.writeReply')}
            </Button>
          </span>
        ) : null}
        {tone === OWN ? (
          <Input
            aria-label={t('shared.writeAi.toneOwnLabel')}
            placeholder={t('shared.writeAi.toneOwnPlaceholder')}
            value={ownTone}
            maxLength={100}
            onChange={(e) => setOwnTone(e.target.value)}
            data-testid={`${testId}-tone-own`}
          />
        ) : null}
        {existing.trim() !== '' ? (
          <div className="flex flex-col gap-1.5" data-testid={`${testId}-rewrites`}>
            <div className="flex flex-wrap gap-1">
              {REWRITES.map((action) => (
                <Button key={action} size="sm" variant="secondary" disabled={busy || (action === 'tone' && !toneWords)} title={action === 'tone' && !toneWords ? t('shared.writeAi.pickTone') : undefined} onClick={() => rewrite(action)} data-testid={`${testId}-${action}`}>
                  {t(`shared.writeAi.rewrite.${action}` as MessageKey)}
                </Button>
              ))}
              <Menu>
                <MenuTrigger asChild>
                  <Button size="sm" variant="secondary" disabled={busy} data-testid={`${testId}-translate`}>
                    {t('shared.writeAi.rewrite.translate')}
                    <Icon icon={ChevronDown} size="sm" />
                  </Button>
                </MenuTrigger>
                <MenuContent align="start" className="max-h-64 overflow-y-auto">
                  {LANGUAGES.map((code) => (
                    <MenuItem key={code} onSelect={() => translate(code)} data-testid={`${testId}-language`}>
                      {languageName(code)}
                    </MenuItem>
                  ))}
                </MenuContent>
              </Menu>
            </div>
          </div>
        ) : null}
        {problem ? <Notice tone="danger" title={problem} data-testid={`${testId}-problem`} /> : null}
        {busy ? (
          <p role="status" className="text-small text-text-muted" data-testid={`${testId}-working`}>
            {t('shared.writeAi.working')}
          </p>
        ) : null}
        {result !== null ? (
          <div className="flex flex-col gap-2" data-testid={`${testId}-result`}>
            {limit !== null ? (
              <span className={cn('self-end font-mono text-mono-small', result.length > limit ? 'text-danger' : 'text-text-muted')} aria-label={t('shared.writeAi.count', { count: format.number(result.length), max: format.number(limit) })} data-testid={`${testId}-count`}>
                {format.number(result.length)}/{format.number(limit)}
              </span>
            ) : null}
            {limit !== null && result.length > limit ? <Notice tone="warning" title={t('shared.writeAi.overLimit', { count: format.number(result.length), max: format.number(limit) })} data-testid={`${testId}-over`} /> : null}
            {html ? (
              <iframe title={t('shared.writeAi.preview')} sandbox="" srcDoc={result} className="h-60 w-full rounded-md border border-border bg-surface" data-testid={`${testId}-suggestion`} />
            ) : (
              <p className="max-h-60 overflow-y-auto rounded-md border border-border bg-surface-subtle px-3 py-2 text-body whitespace-pre-wrap text-text" data-testid={`${testId}-suggestion`}>
                {result}
              </p>
            )}
            <DraftSources sources={sources} testId={testId} />
            <DraftGaps key={result} gaps={gaps} onWriteAgain={write} testId={testId} />
            <div className="flex flex-wrap items-center gap-2">
              {html && existing.trim() !== '' ? null : (
                <Button size="sm" variant="primary" onClick={() => done(adapter.insert)} data-testid={`${testId}-insert`}>
                  {t('shared.writeAi.insert')}
                </Button>
              )}
              {existing.trim() !== '' ? (
                <Button size="sm" variant="secondary" onClick={() => done(replace)} data-testid={`${testId}-replace`}>
                  {t('shared.writeAi.replace')}
                </Button>
              ) : null}
              <span className="flex-1" />
              <Button size="sm" variant="ghost" onClick={() => setResult(null)} data-testid={`${testId}-discard`}>
                {t('shared.writeAi.discard')}
              </Button>
            </div>
          </div>
        ) : null}
      </PopoverContent>
    </Popover>
  );
  return (
    <>
      {writer}
      {replaced.length > 0 && (!html || adapter.read() === replaced.at(-1)?.after) ? (
        <Button size="sm" variant="ghost" className="pointer-coarse:min-h-control" disabled={disabled} onClick={undo} data-testid={`${testId}-undo`}>
          <Icon icon={Undo2} size="sm" />
          {t('records.undo')}
        </Button>
      ) : null}
    </>
  );
}
