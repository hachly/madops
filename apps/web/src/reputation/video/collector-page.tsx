// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Avatar, Icon, Notice, Skeleton, cn } from '@mados/ui';
import { useLocation, useParams } from '@tanstack/react-router';
import { ArrowLeft, CircleCheck, Copy, Square, Upload, Video } from 'lucide-react';
import { useEffect, useMemo, useRef, useState, type CSSProperties, type ComponentProps, type ReactNode } from 'react';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { ToolCallError } from '../../api/tools.ts';
import { visitorForLink, type VisitorClient } from '../../api/visitor.ts';
import { useApp } from '../../app-context.tsx';
import { fileToBase64 } from '../../money/common.tsx';
import { QuestionsForm, answersToSend, checkAnswers, type Answers, type Problem } from '../../shared/questions/questions-form.tsx';
import { useTabTitle } from '../../shared/tab-title.ts';
import { DETAILS_KEYS, detailsFields, detailsToSend, startingDetails } from './details-fields.ts';
import type { CollectorContent } from './types.ts';

export type CollectorStep = 'welcome' | 'questions' | 'attribution' | 'thank-you';

type Colours = CollectorContent['look']['colours'];

const APP_COLOURS: Colours = { background: 'var(--color-surface)', text: 'var(--color-text)', secondaryText: 'var(--color-text-secondary)', accent: 'var(--color-accent)', buttonText: 'var(--color-accent-text)' };

export interface Clip {
  blob: Blob;
  seconds: number;
  url: string;
  from: 'recording' | 'file';
}

export interface Sending {
  clip: Clip;
  name: string;
  email: string;
  phone: string | null;
  marketingConsent: boolean;
}

export function CollectorFrame({ colours, logo, children, className, testId }: { colours?: Colours; logo?: { url: string; whiteBackground: boolean } | null; children: ReactNode; className?: string; testId?: string }) {
  const c = colours ?? APP_COLOURS;
  return (
    <div
      className={cn('light @container flex min-h-full flex-col bg-(--vc-bg) text-(--vc-text)', className)}
      style={{ '--vc-bg': c.background, '--vc-text': c.text, '--vc-muted': c.secondaryText, '--vc-accent': c.accent, '--vc-button-text': c.buttonText } as CSSProperties}
      {...(testId ? { 'data-testid': testId } : {})}
    >
      <div className="mx-auto flex w-full max-w-xl flex-1 flex-col gap-6 px-6 py-8 @max-sm:px-5">
        {logo ? (
          <div className="flex justify-center">
            <span className={cn('inline-flex', logo.whiteBackground && 'rounded-md bg-surface p-2 shadow-card')}>
              <img src={logo.url} alt="" className="h-10 max-w-48 object-contain" />
            </span>
          </div>
        ) : null}
        {children}
      </div>
    </div>
  );
}

export function VcButton({ tone = 'solid', className, type = 'button', ...props }: ComponentProps<'button'> & { tone?: 'solid' | 'outline' }) {
  return (
    <button
      type={type}
      className={cn(
        'inline-flex h-control min-w-0 items-center justify-center gap-2 rounded-md px-4 text-control transition-opacity hover:opacity-90 disabled:pointer-events-none disabled:opacity-50',
        tone === 'solid' ? 'bg-(--vc-accent) text-(--vc-button-text)' : 'border border-(--vc-accent) bg-transparent text-(--vc-accent)',
        className,
      )}
      {...props}
    />
  );
}

export function Marked({ children, className }: { children: ReactNode; className?: string }) {
  return <div className={cn('flex flex-col gap-1 border-s-4 border-(--vc-accent) ps-4', className)}>{children}</div>;
}

function BackLink({ onClick }: { onClick?: (() => void) | undefined }) {
  const { t } = useApp();
  return (
    <button type="button" onClick={onClick} className="inline-flex items-center gap-1.5 self-start text-body-medium text-(--vc-text) hover:opacity-80" data-testid="collector-back">
      <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
      {t('reputation.collector.page.back')}
    </button>
  );
}

const clock = (seconds: number) => `${Math.floor(seconds / 60)}:${String(Math.floor(seconds % 60)).padStart(2, '0')}`;

const RECORDER_TYPES = ['video/webm;codecs=vp9,opus', 'video/webm;codecs=vp8,opus', 'video/webm', 'video/mp4'];

export function useRecorder(maxSeconds: number) {
  const [state, setState] = useState<'idle' | 'starting' | 'recording' | 'done'>('idle');
  const [seconds, setSeconds] = useState(0);
  const [clip, setClip] = useState<Clip | null>(null);
  const [problem, setProblem] = useState<'camera' | 'unsupported' | null>(null);
  const preview = useRef<HTMLVideoElement | null>(null);
  const stream = useRef<MediaStream | null>(null);
  const recorder = useRef<MediaRecorder | null>(null);
  const ticker = useRef<number | null>(null);
  const started = useRef(0);
  const clipUrl = useRef<string | null>(null);

  const release = () => {
    if (ticker.current !== null) window.clearInterval(ticker.current);
    ticker.current = null;
    stream.current?.getTracks().forEach((track) => track.stop());
    stream.current = null;
  };
  const keep = (next: Clip | null) => {
    if (clipUrl.current) URL.revokeObjectURL(clipUrl.current);
    clipUrl.current = next?.url ?? null;
    setClip(next);
  };
  useEffect(
    () => () => {
      release();
      if (clipUrl.current) URL.revokeObjectURL(clipUrl.current);
    },
    [],
  );
  useEffect(() => {
    if (state === 'recording' && preview.current && stream.current) preview.current.srcObject = stream.current;
  }, [state]);

  const start = async () => {
    setProblem(null);
    const type = typeof MediaRecorder === 'undefined' ? undefined : RECORDER_TYPES.find((t) => MediaRecorder.isTypeSupported(t));
    if (!navigator.mediaDevices?.getUserMedia || typeof MediaRecorder === 'undefined') {
      setProblem('unsupported');
      return;
    }
    setState('starting');
    try {
      const media = await navigator.mediaDevices.getUserMedia({ video: { facingMode: 'user', width: { ideal: 1280 }, height: { ideal: 720 } }, audio: true });
      stream.current = media;
      const rec = new MediaRecorder(media, { ...(type ? { mimeType: type } : {}), videoBitsPerSecond: 1_500_000, audioBitsPerSecond: 96_000 });
      const parts: Blob[] = [];
      rec.ondataavailable = (e) => {
        if (e.data.size > 0) parts.push(e.data);
      };
      rec.onstop = () => {
        const taken = Math.max(1, Math.min(maxSeconds, (Date.now() - started.current) / 1000));
        release();
        const blob = new Blob(parts, { type: (rec.mimeType || type || 'video/webm').split(';')[0] ?? 'video/webm' });
        keep({ blob, seconds: Math.round(taken * 10) / 10, url: URL.createObjectURL(blob), from: 'recording' });
        setState('done');
      };
      recorder.current = rec;
      started.current = Date.now();
      setSeconds(0);
      rec.start(1000);
      ticker.current = window.setInterval(() => {
        const now = (Date.now() - started.current) / 1000;
        setSeconds(now);
        if (now >= maxSeconds && rec.state === 'recording') rec.stop();
      }, 250);
      setState('recording');
    } catch {
      release();
      setState('idle');
      setProblem('camera');
    }
  };
  const stop = () => {
    if (recorder.current?.state === 'recording') recorder.current.stop();
  };
  const take = (file: Clip) => {
    keep(file);
    setState('done');
  };
  const reset = () => {
    keep(null);
    setState('idle');
  };
  return { state, seconds, clip, problem, preview, start, stop, take, reset, setProblem };
}

function lengthOf(file: File): Promise<number | null> {
  return new Promise((resolve) => {
    const url = URL.createObjectURL(file);
    const video = document.createElement('video');
    video.preload = 'metadata';
    video.muted = true;
    const done = (value: number | null) => {
      URL.revokeObjectURL(url);
      resolve(value);
    };
    const timeout = window.setTimeout(() => done(null), 10_000);
    const finish = () => {
      if (!Number.isFinite(video.duration) || video.duration <= 0) return false;
      window.clearTimeout(timeout);
      done(video.duration);
      return true;
    };
    video.onloadedmetadata = () => {
      if (!finish()) {
        video.ontimeupdate = () => void finish();
        video.ondurationchange = () => void finish();
        video.currentTime = Number.MAX_SAFE_INTEGER;
      }
    };
    video.onerror = () => {
      window.clearTimeout(timeout);
      done(null);
    };
    video.src = url;
  });
}

const FILE_TYPES = ['video/mp4', 'video/webm', 'video/quicktime'];

export interface CollectorPageProps {
  content: CollectorContent;
  businessName: string;
  preview?: { step: CollectorStep };
  onSend?: (sending: Sending) => Promise<string>;
  className?: string;
}

export function CollectorPage({ content, businessName, preview, onSend, className }: CollectorPageProps) {
  const { t } = useApp();
  const live = preview === undefined;
  const [own, setOwn] = useState<CollectorStep>('welcome');
  const step = preview?.step ?? own;
  const [question, setQuestion] = useState(0);
  const fields = useMemo(() => detailsFields(t, content.consentWording), [t, content.consentWording]);
  const [details, setDetails] = useState<Answers>(startingDetails);
  const [problems, setProblems] = useState<Problem[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [withdrawUrl, setWithdrawUrl] = useState<string | null>(null);
  const recorder = useRecorder(content.maxSeconds);
  const file = useRef<HTMLInputElement | null>(null);
  const questions = content.questions.items.length > 0 ? content.questions.items : [''];
  const go = (next: CollectorStep) => {
    if (!live) return;
    setError(null);
    setOwn(next);
  };
  const logo = content.look.logo.enabled && content.look.logo.url ? { url: content.look.logo.url, whiteBackground: content.look.logo.whiteBackground } : null;

  const choose = async (picked: File | undefined) => {
    if (!picked || !live) return;
    recorder.setProblem(null);
    setError(null);
    const named = picked.name.toLowerCase();
    const typed = FILE_TYPES.includes(picked.type) || /\.(mp4|m4v|mov|webm)$/.test(named);
    if (!typed) return setError(t('reputation.collector.page.fileType'));
    if (picked.size > content.maxBytes) return setError(t('reputation.collector.page.fileSize', { mb: Math.round(content.maxBytes / 1024 / 1024) }));
    const seconds = await lengthOf(picked);
    if (seconds === null) return setError(t('reputation.collector.page.fileUnreadable'));
    if (seconds > content.maxSeconds) return setError(t('reputation.collector.page.fileLength', { minutes: content.maxSeconds / 60 }));
    recorder.take({ blob: picked, seconds: Math.round(seconds * 10) / 10, url: URL.createObjectURL(picked), from: 'file' });
  };

  const answer = (next: Answers) => {
    if (live) setDetails(next);
  };

  const submit = async () => {
    if (!live || !onSend) return;
    const missing = checkAnswers(fields, details, t, (key) => key);
    setProblems(missing);
    if (missing.length > 0) return;
    if (!recorder.clip) return setError(t('reputation.collector.page.needVideo'));
    setBusy(true);
    setError(null);
    try {
      setWithdrawUrl(await onSend({ clip: recorder.clip, ...detailsToSend(answersToSend(fields, details)) }));
      setOwn('thank-you');
    } catch (caught) {
      const failure = caught instanceof ToolCallError ? caught : null;
      setProblems((failure?.body.fields ?? []).filter((f) => DETAILS_KEYS.some((key) => f.path === key || f.path.startsWith(`${key}.`))).map((f) => ({ path: f.path, message: f.message })));
      setError(failure ? failure.beyond(...DETAILS_KEYS) : (caught as Error).message);
    } finally {
      setBusy(false);
    }
  };

  const recordAllowed = !content.questions.hideRecord;
  const uploadAllowed = !content.questions.hideUpload;
  const spokesperson = content.welcome.spokesperson;
  const asking = Math.min(question, questions.length - 1);

  return (
    <CollectorFrame colours={content.look.colours} logo={logo} testId="collector-page" {...(className ? { className } : {})}>
      {step === 'welcome' ? (
        <div className="flex flex-1 flex-col gap-6" data-testid="collector-welcome">
          {content.welcome.title ? <h1 className="text-center text-title-md text-(--vc-text)">{content.welcome.title}</h1> : null}
          {spokesperson.enabled && (spokesperson.photoUrl || spokesperson.name || businessName) ? (
            <div className="flex flex-col items-center gap-1 text-center">
              {spokesperson.photoUrl ? <img src={spokesperson.photoUrl} alt="" className="size-avatar-48 rounded-full object-cover" /> : <Avatar name={spokesperson.name || businessName} size={48} />}
              <span className="text-body-medium text-(--vc-text)">{spokesperson.name || businessName}</span>
              {spokesperson.title ? <span className="text-small text-(--vc-muted)">{spokesperson.title}</span> : null}
            </div>
          ) : null}
          {content.welcome.message ? (
            <Marked>
              <p className="text-body whitespace-pre-wrap text-(--vc-text)">{content.welcome.message}</p>
            </Marked>
          ) : null}
          {content.welcome.howItWorksTitle || content.welcome.howItWorks ? (
            <div className="flex flex-col items-center gap-1 text-center">
              {content.welcome.howItWorksTitle ? <h2 className="text-body-medium text-(--vc-text)">{content.welcome.howItWorksTitle}</h2> : null}
              {content.welcome.howItWorks ? <p className="text-small whitespace-pre-wrap text-(--vc-muted)">{content.welcome.howItWorks}</p> : null}
            </div>
          ) : null}
          <div className="mt-auto flex flex-col gap-2">
            <VcButton onClick={() => go('questions')} className="w-full" data-testid="collector-start">
              {t('reputation.collector.page.start')}
            </VcButton>
          </div>
        </div>
      ) : null}

      {step === 'questions' ? (
        <div className="flex flex-1 flex-col gap-5" data-testid="collector-questions">
          <BackLink onClick={() => (recorder.state === 'recording' ? undefined : go('welcome'))} />
          {recorder.state === 'recording' || recorder.state === 'starting' ? (
            <>
              <div className="relative overflow-hidden rounded-lg bg-text">
                <video ref={recorder.preview} autoPlay muted playsInline className="aspect-video w-full object-cover" data-testid="collector-live" />
                <span className="absolute start-3 top-3 inline-flex items-center gap-1.5 rounded-full bg-surface px-2 py-0.5 font-mono text-mono-small text-text" data-testid="collector-timer">
                  <span className="size-2 rounded-full bg-danger" aria-hidden />
                  {t('reputation.collector.page.timer', { elapsed: clock(recorder.seconds), limit: clock(content.maxSeconds) })}
                </span>
              </div>
              {recorder.state === 'starting' ? <p className="text-small text-(--vc-muted)">{t('reputation.collector.page.starting')}</p> : null}
              {questions[asking] ? (
                <Marked>
                  <p className="whitespace-pre-line text-title-sm text-(--vc-text)">{questions[asking]}</p>
                </Marked>
              ) : null}
              <div className="mt-auto flex gap-2">
                {asking < questions.length - 1 ? (
                  <VcButton tone="outline" className="flex-1" onClick={() => setQuestion(asking + 1)} data-testid="collector-next-question">
                    {t('reputation.collector.page.nextQuestion')}
                  </VcButton>
                ) : null}
                <VcButton className="flex-1" onClick={recorder.stop} disabled={recorder.state !== 'recording'} data-testid="collector-stop">
                  <Icon icon={Square} size="sm" />
                  {t('reputation.collector.page.stop')}
                </VcButton>
              </div>
            </>
          ) : recorder.state === 'done' && recorder.clip ? (
            <>
              <video src={recorder.clip.url} controls playsInline className="aspect-video w-full rounded-lg bg-text" data-testid="collector-clip">
                <track kind="captions" />
              </video>
              <div className="mt-auto flex flex-wrap gap-2">
                <VcButton
                  tone="outline"
                  className="flex-1"
                  onClick={() => {
                    const from = recorder.clip?.from;
                    recorder.reset();
                    setQuestion(0);
                    if (from === 'file') file.current?.click();
                    else void recorder.start();
                  }}
                  data-testid="collector-again"
                >
                  {recorder.clip.from === 'file' ? t('reputation.collector.page.otherFile') : t('reputation.collector.page.again')}
                </VcButton>
                <VcButton className="flex-1" onClick={() => go('attribution')} data-testid="collector-continue">
                  {t('reputation.collector.page.continue')}
                </VcButton>
              </div>
            </>
          ) : (
            <>
              {questions[0] ? (
                <Marked>
                  <p className="whitespace-pre-line text-title-sm text-(--vc-text)">{questions[0]}</p>
                  {questions.length > 1 ? (
                    <ol className="flex list-inside list-decimal flex-col gap-0.5 pt-1 text-body text-(--vc-muted)">
                      {questions.slice(1).map((q, i) => (
                        <li key={i} value={i + 2} className="whitespace-pre-line">
                          {q}
                        </li>
                      ))}
                    </ol>
                  ) : null}
                </Marked>
              ) : null}
              {recorder.problem ? <Notice tone="warning" title={recorder.problem === 'camera' ? t('reputation.collector.page.noCamera') : t('reputation.collector.page.noRecorder')} /> : null}
              <div className="mt-auto flex gap-2">
                {recordAllowed ? (
                  <VcButton className="flex-1" onClick={() => (live ? void recorder.start() : undefined)} data-testid="collector-record">
                    <Icon icon={Video} size="sm" />
                    {t('reputation.collector.page.record')}
                  </VcButton>
                ) : null}
                {uploadAllowed ? (
                  <VcButton className="flex-1" onClick={() => (live ? file.current?.click() : undefined)} data-testid="collector-upload">
                    <Icon icon={Upload} size="sm" />
                    {t('reputation.collector.page.upload')}
                  </VcButton>
                ) : null}
              </div>
            </>
          )}
          {live ? (
            <input
              ref={file}
              type="file"
              accept="video/mp4,video/webm,video/quicktime,.mp4,.mov,.m4v,.webm"
              className="sr-only"
              tabIndex={-1}
              aria-hidden
              onChange={(e) => {
                void choose(e.target.files?.[0]);
                e.target.value = '';
              }}
              data-testid="collector-file"
            />
          ) : null}
          {error ? <Notice tone="danger" title={error} data-testid="collector-error" /> : null}
        </div>
      ) : null}

      {step === 'attribution' ? (
        <form
          className="flex flex-1 flex-col gap-5"
          noValidate
          onSubmit={(e) => {
            e.preventDefault();
            void submit();
          }}
          data-testid="collector-attribution"
        >
          <BackLink onClick={() => go('questions')} />
          {content.attribution.headline || content.attribution.message ? (
            <Marked>
              {content.attribution.headline ? <h2 className="text-title-sm text-(--vc-text)">{content.attribution.headline}</h2> : null}
              {content.attribution.message ? <p className="text-body whitespace-pre-wrap text-(--vc-muted)">{content.attribution.message}</p> : null}
            </Marked>
          ) : null}
          <div
            style={{ '--surface': 'var(--vc-bg)', '--text': 'var(--vc-text)', '--text-muted': 'var(--vc-muted)', '--text-accent': 'var(--vc-accent)', '--accent': 'var(--vc-accent)', '--accent-text': 'var(--vc-button-text)' } as CSSProperties}
            data-testid="collector-details"
          >
            <QuestionsForm fields={fields} value={details} onChange={answer} problems={problems} pathOf={(key) => key} idPrefix="vc-details" disabled={busy} />
          </div>
          <div className="mt-auto flex flex-col gap-3">
            <p className="text-caption text-(--vc-muted)" data-testid="collector-statement">
              {content.statement}
            </p>
            <VcButton type="submit" className="w-full" disabled={busy} data-testid="collector-submit">
              {busy ? t('reputation.collector.page.sending') : t('reputation.collector.page.submit')}
            </VcButton>
            {error ? <Notice tone="danger" title={error} data-testid="collector-error" /> : null}
          </div>
        </form>
      ) : null}

      {step === 'thank-you' ? (
        <div className="flex flex-1 flex-col gap-6" data-testid="collector-thank-you">
          <Marked className="gap-2">
            {content.thankYou.headline ? <h2 className="text-title-sm text-(--vc-text)">{content.thankYou.headline}</h2> : null}
            {content.thankYou.message ? <p className="text-body whitespace-pre-wrap text-(--vc-muted)">{content.thankYou.message}</p> : null}
            {spokesperson.name || businessName || content.thankYou.email ? (
              <div className="flex flex-col pt-1">
                <span className="text-small-medium text-(--vc-text)">{spokesperson.name || businessName}</span>
                {content.thankYou.email ? <span className="text-caption text-(--vc-muted)">{content.thankYou.email}</span> : null}
              </div>
            ) : null}
          </Marked>
          {withdrawUrl ? <WithdrawLink url={withdrawUrl} /> : null}
        </div>
      ) : null}
    </CollectorFrame>
  );
}

function WithdrawLink({ url }: { url: string }) {
  const { t } = useApp();
  const [copied, setCopied] = useState(false);
  return (
    <div className="flex flex-col gap-2 rounded-md border border-border bg-surface-subtle p-3" data-testid="collector-withdraw-link">
      <p className="text-small text-text-secondary">{t('reputation.collector.page.withdrawNote')}</p>
      <div className="flex min-w-0 items-center gap-2">
        <a href={url} className="min-w-0 flex-1 truncate font-mono text-mono-small text-text-accent underline">
          {url}
        </a>
        <VcButton
          tone="outline"
          className="h-control shrink-0 px-2"
          onClick={() =>
            void navigator.clipboard.writeText(url).then(
              () => setCopied(true),
              () => setCopied(false),
            )
          }
        >
          <Icon icon={copied ? CircleCheck : Copy} size="sm" />
          {copied ? t('reputation.collector.page.copied') : t('reputation.collector.page.copy')}
        </VcButton>
      </div>
    </div>
  );
}

type Opened = ToolOutput<'testimonials.collectors.open'>;

export function CollectorPageScreen() {
  const { t, format } = useApp();
  const { slug = '' } = useParams({ strict: false });
  const searchStr = useLocation({ select: (l) => l.searchStr });
  const response = new URLSearchParams(searchStr).get('response') ?? undefined;
  const [client, setClient] = useState<VisitorClient | null>(null);
  const [page, setPage] = useState<Opened | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const operation = useRef<{ key: string; id: string } | null>(null);
  useTabTitle(page?.businessName);

  useEffect(() => {
    let live = true;
    void (async () => {
      const found = await visitorForLink((x) => x.call('testimonials.collectors.open', { collector: slug, ...(response ? { response } : {}) }));
      if (!live) return;
      setClient(found.client);
      if (found.error) setError(found.error.message);
      else setPage(found.data);
    })();
    return () => {
      live = false;
    };
  }, [slug, response]);

  if (error && !page)
    return (
      <CollectorFrame testId="collector-page" className="min-h-dvh">
        <Notice tone="danger" title={t('reputation.collector.page.unavailable')} description={error} data-testid="collector-unavailable" />
      </CollectorFrame>
    );
  if (!page || !client)
    return (
      <CollectorFrame testId="collector-page" className="min-h-dvh">
        <div className="flex flex-col gap-3" aria-busy="true">
          <Skeleton className="h-8 w-64" />
          <Skeleton className="h-40 w-full" />
        </div>
      </CollectorFrame>
    );

  const logo = page.look.logo.enabled && page.look.logo.url ? { url: page.look.logo.url, whiteBackground: page.look.logo.whiteBackground } : null;

  if (page.response && response) {
    const own = page.response;
    const withdraw = async () => {
      setBusy(true);
      try {
        const done = await client.call('testimonials.collectors.withdraw', { collector: slug, response });
        setPage({ ...page, response: done.response });
      } catch (caught) {
        setError((caught as Error).message);
      } finally {
        setBusy(false);
      }
    };
    return (
      <CollectorFrame colours={page.look.colours} logo={logo} testId="collector-page" className="min-h-dvh">
        <div className="flex flex-col gap-5" data-testid="collector-response">
          <Marked className="gap-2">
            <h1 className="text-title-sm text-(--vc-text)">{t('reputation.collector.page.withdrawTitle')}</h1>
            {own.status === 'withdrawn' ? (
              <p className="text-body text-(--vc-muted)" data-testid="collector-withdrawn">
                {t('reputation.collector.page.withdrawn', { date: format.date(new Date(own.withdrawnAt ?? own.receivedAt)) })}
              </p>
            ) : (
              <p className="text-body text-(--vc-muted)">{t('reputation.collector.page.withdrawReceived', { business: page.businessName || t('reputation.collector.page.theBusiness'), date: format.date(new Date(own.receivedAt)) })}</p>
            )}
          </Marked>
          {own.status === 'received' ? (
            <>
              <p className="text-small text-(--vc-muted)">{t('reputation.collector.page.withdrawExplain')}</p>
              <VcButton tone="outline" disabled={busy} onClick={() => void withdraw()} data-testid="collector-withdraw">
                {t('reputation.collector.page.withdraw')}
              </VcButton>
            </>
          ) : null}
          {error ? <Notice tone="danger" title={error} /> : null}
        </div>
      </CollectorFrame>
    );
  }

  const send = async (sending: Sending): Promise<string> => {
    const contentBase64 = await fileToBase64(sending.clip.blob);
    const input = {
      collector: slug,
      name: sending.name,
      email: sending.email,
      ...(sending.phone ? { phone: sending.phone } : {}),
      marketingConsent: sending.marketingConsent,
      contentBase64,
      durationSeconds: sending.clip.seconds,
    };
    const key = [sending.name, sending.email, sending.phone ?? '', String(sending.marketingConsent), String(sending.clip.blob.size), String(sending.clip.seconds)].join('\n');
    const op = operation.current?.key === key ? operation.current : { key, id: crypto.randomUUID() };
    operation.current = op;
    const sent = await client.call('testimonials.collectors.submit', input, op.id);
    operation.current = null;
    return `${window.location.origin}${window.location.pathname}${new URL(sent.withdrawUrl).search}`;
  };

  return <CollectorPage content={page} businessName={page.businessName} onSend={send} className="min-h-dvh" />;
}
