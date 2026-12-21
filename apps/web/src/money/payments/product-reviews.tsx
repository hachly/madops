// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Checkbox, Icon, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Textarea } from '@mados/ui';
import { BadgeCheck, EyeOff, MessageSquareReply, Send, Sparkles, Star, Undo2 } from 'lucide-react';
import { useRef, useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { Stars } from '../../reputation/parts.tsx';
import { ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from '../../settings/access.tsx';
import { SettingsCard, SettingsCardBody, SettingsField, SettingsSection, SettingsToggle } from '../../settings/section.tsx';
import { DictateButton } from '../../shared/ai-box.tsx';
import { WriteWithAi, textareaAdapter } from '../../shared/write-with-ai.tsx';
import { ContactName, ReadState, useAct } from '../common.tsx';
import { ListBody, ListCard, Pager, SearchBox, Segments, useListState, type Segment } from './list-parts.tsx';

type Review = ToolOutput<'payments.product-reviews.list'>['reviews'][number];
type Status = Review['status'];
type Settings = ToolOutput<'payments.product-reviews.settings.get'>;

export const REVIEW_READS = ['payments.product-reviews.list', 'payments.product-reviews.get', 'payments.product-reviews.settings.get'] as const;

const STATUSES: readonly Status[] = ['pending', 'published', 'hidden'];
const ALL = 'all';
const RATINGS = ['5', '4', '3', '2', '1'] as const;

export function ProductReviewsList() {
  const { t } = useApp();
  const [status, setStatus] = useState<Status | typeof ALL>('pending');
  const [rating, setRating] = useState<string>(ALL);
  const [product, setProduct] = useState<string>(ALL);
  const [verified, setVerified] = useState<string>(ALL);
  const state = useListState(JSON.stringify([status, rating, product, verified]));
  const filters = {
    ...(rating === ALL ? {} : { minRating: Number(rating), maxRating: Number(rating) }),
    ...(product === ALL ? {} : { productId: product }),
    ...(verified === ALL ? {} : { verified: verified === 'yes' }),
  };
  const list = useToolQuery('payments.product-reviews.list', { ...state.input, ...filters, ...(status === ALL ? {} : { status }) });
  const products = useToolQuery('payments.products.list', { limit: 200 });
  const settings = useToolQuery('payments.product-reviews.settings.get', {});
  const counts = list.data?.counts;
  const segments: Segment<Status | typeof ALL>[] = [
    ...STATUSES.map((s) => ({ id: s, label: t(`money.reviews.status.${s}` as MessageKey), ...(counts ? { count: counts[s] } : {}) })),
    { id: ALL, label: t('money.reviews.status.all'), ...(counts ? { count: counts.pending + counts.published + counts.hidden } : {}) },
  ];
  return (
    <>
      {settings.data && !settings.data.on ? (
        <Notice tone="info" title={t('money.reviews.offTitle')} description={t('money.reviews.offDescription')} data-testid="reviews-off" />
      ) : null}
      <ListCard
        label={t('money.payments.filters')}
        toolbar={
          <>
            <Segments label={t('money.reviews.statusLabel')} segments={segments} value={status} onChange={setStatus} testId="reviews-status" />
            <Select value={rating} onValueChange={setRating}>
              <SelectTrigger className="w-full sm:w-36" aria-label={t('money.reviews.rating')} data-testid="reviews-rating">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={ALL}>{t('money.reviews.anyRating')}</SelectItem>
                {RATINGS.map((r) => (
                  <SelectItem key={r} value={r}>
                    {t('money.reviews.stars', { count: Number(r) })}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <Select value={product} onValueChange={setProduct}>
              <SelectTrigger className="w-full sm:w-48" aria-label={t('money.reviews.product')} data-testid="reviews-product">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={ALL}>{t('money.reviews.anyProduct')}</SelectItem>
                {(products.data?.products ?? []).map((p) => (
                  <SelectItem key={p.id} value={p.id}>
                    {p.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <Select value={verified} onValueChange={setVerified}>
              <SelectTrigger className="w-full sm:w-44" aria-label={t('money.reviews.verifiedFilter')} data-testid="reviews-verified">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={ALL}>{t('money.reviews.anyBuyer')}</SelectItem>
                <SelectItem value="yes">{t('money.reviews.verifiedOnly')}</SelectItem>
                <SelectItem value="no">{t('money.reviews.unverifiedOnly')}</SelectItem>
              </SelectContent>
            </Select>
            <SearchBox label={t('money.reviews.search')} onSearch={state.setQuery} testId="reviews-search" />
          </>
        }
      >
        <ListBody
          query={list}
          empty={(d) => d.reviews.length === 0}
          icon={Star}
          emptyTitle={state.narrowed || rating !== ALL || product !== ALL || verified !== ALL ? t('money.payments.noMatch') : t(`money.reviews.empty.${status}` as MessageKey)}
          testId="reviews"
        >
          {(d) => (
            <ul className="flex flex-col divide-y divide-border" data-testid="reviews-list">
              {d.reviews.map((r) => (
                <ReviewRow key={r.id} review={r} showStatus={status === ALL} />
              ))}
            </ul>
          )}
        </ListBody>
        <Pager page={state.pages.page} nextCursor={list.data?.cursor} onNext={state.pages.next} onPrevious={state.pages.previous} testId="reviews-pager" />
      </ListCard>
    </>
  );
}

const TONE: Record<Status, 'warning' | 'success' | 'neutral'> = { pending: 'warning', published: 'success', hidden: 'neutral' };

function ReviewRow({ review: r, showStatus }: { review: Review; showStatus: boolean }) {
  const { t, format } = useApp();
  const act = useAct();
  const [replying, setReplying] = useState(false);
  const [text, setText] = useState(r.replyDraft ?? r.reply?.body ?? '');
  const textNow = useRef(text);
  textNow.current = text;
  const box = useRef<HTMLTextAreaElement>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const fail = (e: ToolCallError) => {
    setError(e.message);
    return true;
  };
  const refresh = [...REVIEW_READS];
  const label = r.title || r.productName || t('money.reviews.review');
  const moderate = (status: Status) =>
    void act({ tool: 'payments.product-reviews.moderate', input: { ids: [r.id], status }, done: () => t(`money.reviews.moved.${status}` as MessageKey, { name: label }), refresh, onError: fail });
  const suggest = async () => {
    setBusy(true);
    setError(null);
    const out = await act({ tool: 'payments.product-reviews.reply.suggest', input: { id: r.id }, done: () => t('money.reviews.drafted'), refresh, undoable: false, onError: fail });
    if (out?.replyDraft) setText(out.replyDraft);
    setBusy(false);
  };
  const post = async () => {
    const out = await act({ tool: 'payments.product-reviews.reply', input: { id: r.id, body: text.trim() }, done: () => t('money.reviews.replied'), refresh, onError: fail });
    if (out) setReplying(false);
  };
  return (
    <li className="flex flex-col gap-3 py-4" data-testid={`review-${r.author || r.id}`}>
      <div className="flex flex-wrap items-start justify-between gap-x-4 gap-y-2">
        <div className="flex min-w-0 flex-col gap-1">
          <div className="flex flex-wrap items-center gap-2">
            <Stars rating={r.rating} />
            {r.title ? <span className="text-body-medium text-text">{r.title}</span> : null}
          </div>
          <p className="text-small text-text-muted">
            {[r.author || t('money.reviews.noName'), r.productName ?? t('money.reviews.productGone'), format.date(new Date(r.submittedAt))].join(' · ')}
            {r.editedAt ? ` · ${t('money.reviews.edited')}` : ''}
          </p>
        </div>
        {r.verified || showStatus ? (
          <div className="flex flex-wrap items-center gap-2">
            {r.verified ? (
              <Badge tone="success" data-testid="review-verified">
                <Icon icon={BadgeCheck} size="xs" />
                {t('money.reviews.verified')}
              </Badge>
            ) : null}
            {showStatus ? (
              <Badge tone={TONE[r.status]} data-testid="review-status">
                {t(`money.reviews.status.${r.status}` as MessageKey)}
              </Badge>
            ) : null}
          </div>
        ) : null}
      </div>
      {r.body ? <p className="whitespace-pre-line text-body text-text">{r.body}</p> : null}
      {r.photo ? <ReviewPhoto id={r.id} alt={t('money.reviews.photoOf', { name: r.author || t('money.reviews.noName') })} /> : null}
      {r.contactId ? (
        <p className="text-small text-text-muted">
          {t('money.reviews.from')} <ContactName id={r.contactId} />
        </p>
      ) : null}
      {r.reply && !replying ? (
        <div className="flex flex-col gap-1 rounded-md border-s-2 border-accent bg-bg px-4 py-3" data-testid="review-reply">
          <span className="text-small text-text-muted">{t('money.reviews.yourReply')}</span>
          <p className="whitespace-pre-line text-body text-text">{r.reply.body}</p>
        </div>
      ) : null}
      {replying ? (
        <div className="flex flex-col gap-2">
          <Textarea ref={box} rows={3} aria-label={t('money.reviews.reply')} value={text} onChange={(e) => setText(e.target.value)} data-testid="review-reply-text" />
          <div className="flex flex-wrap items-center gap-2">
            <Button size="sm" onClick={() => void suggest()} disabled={busy} data-testid="review-suggest">
              <Icon icon={Sparkles} size="sm" />
              {t('money.reviews.suggest')}
            </Button>
            <DictateButton
              testId="review-reply-dictate"
              read={() => textNow.current}
              field={() => box.current}
              write={(next) => {
                textNow.current = next;
                setText(next);
              }}
              onProblem={setError}
            />
            <WriteWithAi
              adapter={textareaAdapter(
                () => box.current,
                () => textNow.current,
                (next) => {
                  textNow.current = next;
                  setText(next);
                },
              )}
              context={{}}
              place={{ kind: 'review-reply' }}
              example={t('money.reviews.writeAiExample')}
              testId="review-write-ai"
            />
            <span className="flex-1" />
            <Button size="sm" variant="ghost" onClick={() => setReplying(false)}>
              {t('records.cancel')}
            </Button>
            <Button size="sm" variant="primary" disabled={!text.trim()} onClick={() => void post()} data-testid="review-reply-post">
              <Icon icon={Send} size="sm" />
              {t('money.reviews.postReply')}
            </Button>
          </div>
          {r.status === 'published' ? null : <p className="text-small text-text-muted">{t('money.reviews.replyWaits')}</p>}
        </div>
      ) : null}
      <div className="flex flex-wrap gap-2">
        {r.status !== 'published' ? (
          <Button size="sm" variant="primary" onClick={() => moderate('published')} data-testid="review-publish">
            {t('money.reviews.publish')}
          </Button>
        ) : null}
        {r.status !== 'hidden' ? (
          <Button size="sm" onClick={() => moderate('hidden')} data-testid="review-hide">
            <Icon icon={EyeOff} size="sm" />
            {t('money.reviews.hide')}
          </Button>
        ) : null}
        {r.status !== 'pending' ? (
          <Button size="sm" variant="ghost" onClick={() => moderate('pending')} data-testid="review-pending">
            <Icon icon={Undo2} size="sm" />
            {t('money.reviews.backToPending')}
          </Button>
        ) : null}
        {!replying ? (
          <Button size="sm" variant="ghost" onClick={() => setReplying(true)} data-testid="review-reply-open">
            <Icon icon={MessageSquareReply} size="sm" />
            {r.reply ? t('money.reviews.editReply') : r.replyDraft ? t('money.reviews.continueReply') : t('money.reviews.reply')}
          </Button>
        ) : null}
        {r.reply && !replying ? (
          <Button size="sm" variant="ghost" onClick={() => void act({ tool: 'payments.product-reviews.reply', input: { id: r.id, body: null }, done: () => t('money.reviews.replyRemoved'), refresh, onError: fail })}>
            {t('money.reviews.removeReply')}
          </Button>
        ) : null}
      </div>
      {error ? <Notice tone="danger" title={error} /> : null}
    </li>
  );
}

function ReviewPhoto({ id, alt }: { id: string; alt: string }) {
  const photo = useToolQuery('payments.product-reviews.photo', { id });
  if (!photo.data) return null;
  return <img src={`data:image/jpeg;base64,${photo.data.contentBase64}`} alt={alt} className="max-h-48 w-auto max-w-full self-start rounded-md border border-border object-contain" data-testid="review-photo" />;
}

const PUBLISH = ['manual', 'verified', 'all'] as const;
const CHANNELS = ['email', 'sms', 'whatsapp'] as const;

export function ProductReviewSettingsSection() {
  const { t } = useApp();
  const read = useToolQuery('payments.product-reviews.settings.get', {});
  return (
    <SettingsSection width="form" data-testid="payment-product-reviews">
      <SectionHeader title={t('settings.section.payment-product-reviews')} />
      <ReadOnlyNotice />
      <ReadState query={read} empty={() => false} icon={Star} emptyTitle={t('settings.section.payment-product-reviews')} testId="product-review-settings">
        {(d) => <ReviewSettingsForm key={JSON.stringify(d)} settings={d} />}
      </ReadState>
    </SettingsSection>
  );
}

function ReviewSettingsForm({ settings }: { settings: Settings }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const { refused } = useSettingsAccess();
  const readOnly = refused !== null;
  const [form, setForm] = useState(settings);
  const [days, setDays] = useState(String(settings.ask.afterDays));
  const [message, setMessage] = useState(settings.ask.message ?? '');
  const [error, setError] = useState<ToolCallError | null>(null);
  const daysNow = /^\d{1,2}$/.test(days.trim()) && Number(days.trim()) <= 60 ? Number(days.trim()) : null;
  const next: ToolInput<'payments.product-reviews.settings.update'> = {
    on: form.on,
    publish: form.publish,
    openReviews: form.openReviews,
    ask: { on: form.ask.on, afterDays: daysNow ?? settings.ask.afterDays, channels: form.ask.channels, message: message.trim() === '' ? null : message.trim() },
  };
  const changed = JSON.stringify(next) !== JSON.stringify({ on: settings.on, publish: settings.publish, openReviews: settings.openReviews, ask: settings.ask });
  const set = (part: Partial<Settings>) => setForm({ ...form, ...part });
  const setAsk = (part: Partial<Settings['ask']>) => setForm({ ...form, ask: { ...form.ask, ...part } });
  const save = () => {
    setError(null);
    void change({
      tool: 'payments.product-reviews.settings.update',
      input: next,
      manage: true,
      done: () => t('money.reviews.settingsSaved'),
      refresh: [...REVIEW_READS],
      onError: (e) => {
        setError(e);
        return true;
      },
    });
  };
  return (
    <form
      className="contents"
      onSubmit={(e) => {
        e.preventDefault();
        save();
      }}
    >
      <SettingsCard
        footer={
          <Button variant="primary" type="submit" disabled={readOnly || !changed || daysNow === null || form.ask.channels.length === 0} data-testid="product-review-settings-save">
            {t('money.product.save')}
          </Button>
        }
      >
        <SettingsCardBody>
          {error ? <Notice tone="danger" className="sm:col-span-2" title={t('settings.refusedTitle')} description={error.message} /> : null}
          <SettingsToggle
            htmlFor="reviews-on"
            label={t('money.reviews.on')}
            hint={t('money.reviews.onHint')}
            control={<Switch id="reviews-on" checked={form.on} disabled={readOnly} onCheckedChange={(on) => set({ on })} data-testid="reviews-on" />}
          />
          <SettingsField label={t('money.reviews.publishLabel')} htmlFor="reviews-publish" hint={t('money.reviews.publishHint')} error={error?.fieldMessage('publish') ?? null}>
            <Select value={form.publish} onValueChange={(v) => set({ publish: v as Settings['publish'] })} disabled={readOnly}>
              <SelectTrigger id="reviews-publish" className="w-full sm:w-80" data-testid="reviews-publish">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {PUBLISH.map((p) => (
                  <SelectItem key={p} value={p}>
                    {t(`money.reviews.publish.${p}` as MessageKey)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </SettingsField>
          <SettingsToggle
            htmlFor="reviews-open"
            label={t('money.reviews.open')}
            control={<Switch id="reviews-open" checked={form.openReviews} disabled={readOnly} onCheckedChange={(openReviews) => set({ openReviews })} data-testid="reviews-open" />}
          />
          <div className="flex flex-col gap-4 border-t border-border pt-5 sm:col-span-2">
            <SettingsToggle
              htmlFor="reviews-ask"
              label={t('money.reviews.ask')}
              control={<Switch id="reviews-ask" checked={form.ask.on} disabled={readOnly} onCheckedChange={(on) => setAsk({ on })} data-testid="reviews-ask" />}
            />
            {form.ask.on ? (
              <>
                <SettingsField label={t('money.reviews.askDays')} htmlFor="reviews-ask-days" hint={t('money.reviews.askDaysHint')} error={error?.fieldMessage('ask.afterDays') ?? (daysNow === null ? t('money.reviews.askDaysInvalid') : null)}>
                  <Input id="reviews-ask-days" inputMode="numeric" className="w-24" disabled={readOnly} value={days} onChange={(e) => setDays(e.target.value)} data-testid="reviews-ask-days" />
                </SettingsField>
                <SettingsField label={t('money.reviews.askChannels')} error={error?.fieldMessage('ask.channels') ?? null}>
                  <div className="flex flex-wrap gap-4" role="group" aria-label={t('money.reviews.askChannels')}>
                    {CHANNELS.map((c) => (
                      <label key={c} className="flex items-center gap-2 text-body text-text">
                        <Checkbox
                          checked={form.ask.channels.includes(c)}
                          disabled={readOnly}
                          onCheckedChange={(on) => setAsk({ channels: on === true ? [...form.ask.channels, c] : form.ask.channels.filter((x) => x !== c) })}
                          data-testid={`reviews-ask-${c}`}
                        />
                        {t(`money.reviews.channel.${c}` as MessageKey)}
                      </label>
                    ))}
                  </div>
                </SettingsField>
                <SettingsField label={t('money.reviews.askMessage')} htmlFor="reviews-ask-message" hint={t('money.reviews.askMessageHint')} error={error?.fieldMessage('ask.message') ?? null}>
                  <Textarea id="reviews-ask-message" rows={3} disabled={readOnly} value={message} placeholder={t('money.reviews.askMessagePlaceholder')} onChange={(e) => setMessage(e.target.value)} data-testid="reviews-ask-message" />
                </SettingsField>
              </>
            ) : null}
          </div>
        </SettingsCardBody>
      </SettingsCard>
    </form>
  );
}
