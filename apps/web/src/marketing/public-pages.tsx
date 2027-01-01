// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Icon, Label, Notice, Skeleton, Textarea, cn } from '@mados/ui';
import { useParams, useSearch } from '@tanstack/react-router';
import { Check, Circle, ExternalLink, Square, Star, Video, X } from 'lucide-react';
import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { ToolCallError } from '../api/tools.ts';
import { visitorForLink, type VisitorClient } from '../api/visitor.ts';
import { useApp } from '../app-context.tsx';
import { applyBrandIcon } from '../brand.ts';
import { fileToBase64 } from '../money/common.tsx';
import { CollectorFrame, Marked, VcButton, useRecorder } from '../reputation/video/collector-page.tsx';
import { QuestionsForm, type Answers, type Problem } from '../shared/questions/questions-form.tsx';
import { useTabTitle } from '../shared/tab-title.ts';
import { AdShown } from './ads/ad-shown.tsx';
import { feedbackInput, reviewFeedbackFields } from './review-feedback-fields.ts';
import type { ToolOutput } from '../api/tools.generated.ts';
import { type ReviewPageSearch } from './search.ts';

function useVisitorRead<T>(tool: string, input: object | null): { client: VisitorClient | null; data: T | null; error: string | null; outdated: boolean; reload: (next?: T) => void } {
  const [client, setClient] = useState<VisitorClient | null>(null);
  const [data, setData] = useState<T | null>(null);
  const [error, setError] = useState<Error | null>(null);
  const key = JSON.stringify(input);
  const inputRef = useRef(input);
  inputRef.current = input;
  useEffect(() => {
    const asked = inputRef.current;
    if (asked === null) return;
    let live = true;
    void (async () => {
      const found = await visitorForLink((x) => x.callNamed<T>(tool, asked));
      if (!live) return;
      setClient(found.client);
      if (found.error) setError(found.error);
      else setData(found.data);
    })();
    return () => {
      live = false;
    };
  }, [tool, key]);
  return {
    client,
    data,
    error: error?.message ?? null,
    outdated: error instanceof ToolCallError && error.body.fields?.[0]?.path === 'contentVersion',
    reload: (next) => {
      if (next !== undefined) setData(next);
      else if (client && input) void client.callNamed<T>(tool, input).then(setData, (caught: unknown) => setError(caught as Error));
    },
  };
}

export function PublicFrame({ testId, children, wide = false }: { testId: string; children: ReactNode; wide?: boolean }) {
  return (
    <div className="min-h-dvh bg-bg px-4 py-10" data-testid={testId}>
      <main className={cn('mx-auto flex flex-col gap-5 rounded-lg border border-border bg-surface p-6 max-md:p-4', wide ? 'max-w-3xl' : 'max-w-xl')}>{children}</main>
    </div>
  );
}

export function Loading() {
  return (
    <div className="flex flex-col gap-3" aria-busy="true">
      <Skeleton className="h-8 w-64" />
      <Skeleton className="h-32 w-full" />
    </div>
  );
}

type ReviewedCampaign = ToolOutput<'campaigns.review-links.open'>;

function ReviewEmail({ subject, html, second = false }: { subject: string; html: string; second?: boolean }) {
  const { t } = useApp();
  const policy = `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src data:; form-action 'none'; base-uri 'none'">`;
  return (
    <section className="flex min-w-0 flex-col gap-2">
      <dl>
        <dt className="text-small text-text-muted">{t(second ? 'marketing.ab.subject' : 'marketing.email.subject')}</dt>
        <dd className="break-words text-body font-medium text-text">{subject}</dd>
      </dl>
      <iframe title={t('marketing.email.preview')} sandbox="" referrerPolicy="no-referrer" srcDoc={html.replace(/<head>/i, (head) => head + policy)} className="h-96 w-full rounded-md border border-border bg-surface" />
    </section>
  );
}

export function CampaignReviewScreen() {
  const { token = '' } = useParams({ strict: false });
  return <CampaignReview key={token} token={token} />;
}

function CampaignReview({ token }: { token: string }) {
  const { t, format } = useApp();
  const read = useVisitorRead<ReviewedCampaign>('campaigns.review-links.open', { link: token });
  const [comment, setComment] = useState('');
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState<'approve' | 'reject' | null>(null);
  const [error, setError] = useState<string | null>(null);
  const r = read.data;
  const decide = async (decision: 'approve' | 'reject') => {
    if (!read.client || !r) return;
    setBusy(true);
    setError(null);
    try {
      await read.client.call('campaigns.approval.decide', { id: r.campaign.id, decision, contentVersion: r.campaign.contentVersion, link: token, ...(comment.trim() ? { comment: comment.trim() } : {}) });
      setDone(decision);
    } catch (caught) {
      setError(caught instanceof ToolCallError && caught.body.fields?.[0]?.path === 'contentVersion' ? t('public.review.changed') : (caught as Error).message);
      read.reload();
    } finally {
      setBusy(false);
    }
  };
  return (
    <PublicFrame testId="campaign-review" wide>
      {read.outdated ? <Notice title={t('public.review.outdated')} description={t('public.review.outdated.body')} /> : read.error ? <Notice tone="danger" title={t('public.review.unavailable')} description={read.error} /> : null}
      {!r && !read.error ? <Loading /> : null}
      {r && !read.outdated ? (
        <>
          <header className="flex flex-col gap-1">
            <p className="text-small text-text-muted">{t('public.review.title')}</p>
            <h1 className="break-words text-title-md text-text">{r.campaign.name}</h1>
            {r.campaign.scheduledAt && !r.campaign.ad?.daysIn ? <p className="text-body text-text-muted">{t('public.review.planned', { when: format.dateTime(new Date(r.campaign.scheduledAt)) })}</p> : null}
          </header>
          {r.campaign.email ? <ReviewEmail {...r.campaign.email} /> : null}
          {r.campaign.email?.variantB ? <ReviewEmail {...r.campaign.email.variantB} second /> : null}
          {r.campaign.ad ? <AdShown ad={r.campaign.ad} /> : null}
          {r.campaign.versions.map((v) => (
            <Card key={v.accountId} title={`${v.name} · ${v.networkLabel}`}>
              <div className="flex flex-col gap-2 p-3">
                <p className="text-body whitespace-pre-wrap text-text">{v.text}</p>
                {v.media.length ? (
                  <div className="flex flex-wrap gap-2">
                    {v.media.map((m) => (m.kind === 'image' ? <img key={m.url} src={m.url} alt={m.name} className="size-28 rounded-md border border-border object-cover" /> : <Badge key={m.url}>{m.name}</Badge>))}
                  </div>
                ) : null}
                {v.link ? <p className="truncate text-small text-text-accent">{v.link}</p> : null}
                {v.firstComment ? <p className="text-small text-text-muted">{t('public.review.firstComment', { text: v.firstComment })}</p> : null}
              </div>
            </Card>
          ))}
          {done ? (
            <Notice tone={done === 'approve' ? 'success' : 'info'} title={done === 'approve' ? t('public.review.approved') : t('public.review.rejected')} data-testid="campaign-review-done" />
          ) : r.waiting ? (
            <div className="flex flex-col gap-2">
              <Label htmlFor="review-comment">{t('marketing.approval.comment')}</Label>
              <Textarea id="review-comment" rows={3} value={comment} onChange={(e) => setComment(e.target.value)} />
              <div className="flex flex-wrap justify-end gap-2">
                <Button variant="danger" disabled={busy} onClick={() => void decide('reject')} data-testid="campaign-review-reject">
                  <Icon icon={X} size="sm" />
                  {t('marketing.approval.reject')}
                </Button>
                <Button variant="primary" disabled={busy} onClick={() => void decide('approve')} data-testid="campaign-review-approve">
                  <Icon icon={Check} size="sm" />
                  {t('marketing.approval.approve')}
                </Button>
              </div>
            </div>
          ) : (
            <Notice title={t('public.review.decided')} />
          )}
          {error ? <Notice tone="danger" title={error} /> : null}
        </>
      ) : null}
    </PublicFrame>
  );
}

interface ReviewPageView {
  slug: string;
  status: 'draft' | 'published';
  title: string;
  intro: string;
  askRating: boolean;
  feedback: boolean;
  sites: { sourceId: string; site: string; label: string; name: string; url: string; favoured: boolean }[];
  business: { name: string; logoUrl: string | null; website: string | null };
}

const shownSite = (url: string) => url.replace(/^https?:\/\//i, '').replace(/\/$/, '');

export function ReviewPageScreen() {
  const { t } = useApp();
  const { slug = '' } = useParams({ strict: false });
  const search: ReviewPageSearch = useSearch({ strict: false });
  const request = search.request;
  const read = useVisitorRead<ReviewPageView>('review-pages.get', { page: slug, ...(request ? { request } : {}) });
  const [rating, setRating] = useState(0);
  const [answers, setAnswers] = useState<Answers>({});
  const [refused, setRefused] = useState<Problem[]>([]);
  const [busy, setBusy] = useState(false);
  const [sent, setSent] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [logoFailed, setLogoFailed] = useState(false);
  const p = read.data;
  const alone = (p?.sites.length ?? 0) === 0;
  const fields = useMemo(() => reviewFeedbackFields(t, !request, alone), [t, request, alone]);
  const business = p?.business;
  useTabTitle(business?.name);
  useEffect(() => {
    if (!business) return;
    applyBrandIcon(document, business.logoUrl ?? undefined);
  }, [business]);
  const { client } = read;
  const shown = p !== null;
  useEffect(() => {
    if (client && shown && request) client.call('review-pages.opened', { page: slug, request }).catch(() => undefined);
  }, [client, shown, request, slug]);
  const pick = async (sourceId: string) => {
    if (!read.client) return;
    try {
      const out = await read.client.call('review-pages.click', { page: slug, sourceId, ...(request ? { request } : {}) });
      window.location.assign(out.url);
    } catch (caught) {
      setError((caught as Error).message);
    }
  };
  const feedback = async (toSend: Answers) => {
    if (!read.client) return;
    setBusy(true);
    setError(null);
    setRefused([]);
    try {
      await read.client.call('review-pages.feedback', { page: slug, ...feedbackInput(toSend), ...(request ? { request } : {}), ...(rating ? { rating } : {}) });
      setSent(true);
    } catch (caught) {
      const failure = caught instanceof ToolCallError ? caught : null;
      const asked = fields.map((f) => f.key);
      setRefused((failure?.body.fields ?? []).filter((f) => asked.some((key) => f.path === key || f.path.startsWith(`${key}.`))).map((f) => ({ path: f.path, message: f.message })));
      setError(failure ? failure.beyond(...asked) : (caught as Error).message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <PublicFrame testId="review-page">
      {read.error ? <Notice tone="danger" title={t('public.page.unavailable')} description={read.error} /> : null}
      {!p && !read.error ? <Loading /> : null}
      {p ? (
        <>
          <header className="flex flex-col items-center gap-1 text-center">
            {p.business.logoUrl && !logoFailed ? <img src={p.business.logoUrl} alt="" className="mb-2 h-12 max-w-48 object-contain" onError={() => setLogoFailed(true)} data-testid="review-page-logo" /> : null}
            {p.business.name ? (
              <p className="text-body-medium text-text-secondary" data-testid="review-page-business">
                {p.business.name}
              </p>
            ) : null}
            {p.business.website && /^https?:\/\//i.test(p.business.website) ? (
              <a href={p.business.website} target="_blank" rel="noopener noreferrer" className="text-small text-text-accent hover:underline" data-testid="review-page-website">
                {shownSite(p.business.website)}
              </a>
            ) : null}
            <h1 className="mt-2 text-title-md text-text">{p.title}</h1>
            {p.intro ? <p className="text-body text-text-muted">{p.intro}</p> : null}
          </header>
          {p.askRating ? (
            <div className="flex justify-center gap-1" role="radiogroup" aria-label={t('reputation.rating')}>
              {[1, 2, 3, 4, 5].map((n) => (
                <button key={n} type="button" role="radio" aria-checked={rating === n} aria-label={t('reputation.stars', { count: n })} onClick={() => setRating(n)} className="rounded-md p-1 text-warning hover:bg-hover">
                  <Icon icon={Star} size="md" fill={n <= rating ? 'currentColor' : 'none'} />
                </button>
              ))}
            </div>
          ) : null}
          {alone ? null : (
            <div className="flex flex-col gap-2" data-testid="review-page-sites">
              <p className="text-body text-text">{t('public.page.leaveOn')}</p>
              {p.sites.map((s) => (
                <Button key={s.sourceId} variant={s.favoured ? 'primary' : 'secondary'} className="justify-between" onClick={() => void pick(s.sourceId)} data-testid={`review-page-site-${s.site}`}>
                  <span>{s.label}</span>
                  <Icon icon={ExternalLink} size="sm" />
                </Button>
              ))}
            </div>
          )}
          {p.feedback ? (
            sent ? (
              <Notice tone="success" title={t('public.page.thanks')} data-testid="review-page-thanks" />
            ) : (
              <div className={cn(!alone && 'border-t border-border pt-4')} data-testid="review-page-feedback">
                <QuestionsForm
                  fields={fields}
                  value={answers}
                  onChange={setAnswers}
                  problems={refused}
                  pathOf={(key) => key}
                  idPrefix="feedback"
                  submit={{ label: t('public.page.sendFeedback'), busy, onSubmit: (toSend) => void feedback(toSend) }}
                />
              </div>
            )
          ) : null}
          {error ? <Notice tone="danger" title={error} /> : null}
        </>
      ) : null}
    </PublicFrame>
  );
}

export function ReviewWidgetScreen() {
  const { slug = '' } = useParams({ strict: false });
  useEffect(() => {
    if (slug !== '') window.location.replace(`/api/review-widget/${encodeURIComponent(slug)}`);
  }, [slug]);
  return <Skeleton className="m-3 h-24" data-testid="review-widget" />;
}

interface TestimonialView {
  businessName: string;
  statement: string;
  status: 'open' | 'received' | 'withdrawn' | 'expired';
  accepted: boolean;
  maxSeconds: number;
}

export function TestimonialScreen() {
  const { t } = useApp();
  const { token = '' } = useParams({ strict: false });
  const read = useVisitorRead<TestimonialView>('testimonials.open', { testimonial: token });
  const v = read.data;
  useTabTitle(v?.businessName);
  const recorder = useRecorder(v?.maxSeconds ?? 180);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const act = async (tool: string, input: object) => {
    if (!read.client) return;
    setBusy(true);
    setError(null);
    try {
      read.reload(await read.client.callNamed<TestimonialView>(tool, input));
    } catch (caught) {
      setError((caught as Error).message);
    } finally {
      setBusy(false);
    }
  };
  const send = async () => {
    if (!recorder.clip) return;
    await act('testimonials.upload', { testimonial: token, contentBase64: await fileToBase64(recorder.clip.blob), durationSeconds: recorder.clip.seconds });
  };
  const recording = recorder.state === 'recording' || recorder.state === 'starting';
  return (
    <div className="min-h-dvh" data-testid="testimonial-page">
      <CollectorFrame className="min-h-dvh">
        {read.error ? <Notice tone="danger" title={t('public.testimonial.unavailable')} description={read.error} /> : null}
        {!v && !read.error ? <Loading /> : null}
        {v ? (
          <>
            <Marked>
              <h1 className="text-title-md text-(--vc-text)">{t('public.testimonial.title', { business: v.businessName })}</h1>
            </Marked>
            {v.status === 'expired' ? <Notice tone="warning" title={t('public.testimonial.expired')} /> : null}
            {v.status === 'withdrawn' ? <Notice title={t('public.testimonial.withdrawn')} /> : null}
            {v.status === 'received' ? (
              <div className="flex flex-col gap-3">
                <Notice tone="success" title={t('public.testimonial.received')} />
                <VcButton tone="outline" disabled={busy} onClick={() => void act('testimonials.withdraw', { testimonial: token })} data-testid="testimonial-withdraw">
                  {t('public.testimonial.withdraw')}
                </VcButton>
              </div>
            ) : null}
            {v.status === 'open' && !v.accepted ? (
              <div className="flex flex-col gap-4">
                <p className="rounded-md border border-border bg-surface-subtle p-3 text-body whitespace-pre-wrap text-text" data-testid="testimonial-statement">
                  {v.statement}
                </p>
                <VcButton disabled={busy} onClick={() => void act('testimonials.accept', { testimonial: token })} data-testid="testimonial-accept">
                  {t('public.testimonial.accept')}
                </VcButton>
              </div>
            ) : null}
            {v.status === 'open' && v.accepted ? (
              <div className="flex flex-col gap-4">
                {recorder.clip && !recording ? (
                  <video src={recorder.clip.url} controls playsInline className="aspect-video w-full rounded-lg bg-text">
                    <track kind="captions" />
                  </video>
                ) : recording ? (
                  <video ref={recorder.preview} autoPlay muted playsInline className="aspect-video w-full rounded-lg bg-text object-cover" />
                ) : null}
                {recorder.problem ? <Notice tone="warning" title={t('public.testimonial.noCamera')} /> : null}
                <div className="flex flex-wrap gap-2">
                  {recording ? (
                    <VcButton className="flex-1" disabled={recorder.state !== 'recording'} onClick={recorder.stop} data-testid="testimonial-stop">
                      <Icon icon={Square} size="sm" />
                      {t('public.testimonial.stop')}
                    </VcButton>
                  ) : (
                    <VcButton tone={recorder.clip ? 'outline' : 'solid'} className="flex-1" onClick={() => void recorder.start()} data-testid="testimonial-record">
                      <Icon icon={recorder.clip ? Video : Circle} size="sm" />
                      {recorder.clip ? t('public.testimonial.again') : t('public.testimonial.record')}
                    </VcButton>
                  )}
                  {recorder.clip && !recording ? (
                    <VcButton className="flex-1" disabled={busy} onClick={() => void send()} data-testid="testimonial-send">
                      {t('public.testimonial.send')}
                    </VcButton>
                  ) : null}
                </div>
              </div>
            ) : null}
            {error ? <Notice tone="danger" title={error} /> : null}
          </>
        ) : null}
      </CollectorFrame>
    </div>
  );
}
