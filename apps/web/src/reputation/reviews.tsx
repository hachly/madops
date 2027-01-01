// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Avatar, Badge, Button, Dialog, DialogContent, Icon, Input, Label, Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Separator, Skeleton, Switch, Textarea } from '@mados/ui';
import { useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { ArrowRight, EllipsisVertical, MessageSquareReply, MessageSquareX, Pencil, Plus, RefreshCw, Search, Send, Sparkles, Star } from 'lucide-react';
import { useRef, useState, type CSSProperties } from 'react';
import { ZoneNote } from '../shared/date-input.tsx';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolInput } from '../api/tools.generated.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { addDays, instantOf, useZone } from '../marketing/common.tsx';
import { ContactLabel, ReadState, useAct } from '../money/common.tsx';
import { contactKind } from '../records/kinds.ts';
import { useContactPage, type ListedContact } from '../shared/contact-page.ts';
import { RecordPicker } from '../shared/record-picker.tsx';
import { AddReviewsDialog, PhotoPicker, PlatformSelect, type Photo } from './add-reviews-dialog.tsx';
import { AskDialog } from './ask-dialog.tsx';
import { PageTitle, Sentiment, StarPicker, Stars, TabButton, TabLink, TabPage } from './parts.tsx';
import type { ReputationSearch } from './search.ts';
import { REVIEW_READS, type Review } from './types.ts';
import { DictateButton } from '../shared/ai-box.tsx';
import { WriteWithAi, textareaAdapter } from '../shared/write-with-ai.tsx';
import { GAP_MARKER, UnfilledGaps } from '../shared/write-with-ai-sources.tsx';
import { usePagedList } from '../shared/pages.tsx';

export { AskDialog } from './ask-dialog.tsx';
export { RequestsTab } from './requests.tsx';

const ALL = 'all';

type SetSearch = (change: { [K in keyof ReputationSearch]?: ReputationSearch[K] | undefined }) => void;

function useListFilters(search: ReputationSearch): Omit<ToolInput<'reviews.list'>, 'limit'> {
  const zone = useZone();
  return {
    ...(search.site ? { site: search.site } : {}),
    ...(search.replied ? { replied: search.replied === 'yes' } : {}),
    ...(search.q ? { query: search.q } : {}),
    ...(search.from ? { from: instantOf(search.from, '00:00', zone) } : {}),
    ...(search.to ? { to: instantOf(addDays(search.to, 1), '00:00', zone) } : {}),
  };
}

export function ReviewsTab() {
  const { t } = useApp();
  const { subAccountId } = useParams({ strict: false });
  const navigate = useNavigate();
  const search: ReputationSearch = useSearch({ strict: false });
  const [adding, setAdding] = useState(false);
  const [asking, setAsking] = useState(false);
  const set: SetSearch = (change) => {
    const next = Object.fromEntries(Object.entries({ ...search, ...change }).filter(([, v]) => v !== undefined)) as ReputationSearch;
    if (subAccountId) void navigate({ to: '/s/$subAccountId/reputation/$tab', params: { subAccountId, tab: 'reviews' }, search: next });
  };
  return (
    <TabPage testId="reputation-reviews">
      <PageTitle
        title={t('reputation.tab.reviews')}
        actions={
          <>
            <SummarySwitch />
            <Button onClick={() => setAdding(true)} data-testid="review-add">
              <Icon icon={Plus} size="sm" />
              {t('reputation.add')}
            </Button>
            <Button variant="primary" onClick={() => setAsking(true)} data-testid="review-ask">
              <Icon icon={Send} size="sm" />
              {t('reputation.ask')}
            </Button>
          </>
        }
      />
      <ReviewFilters search={search} set={set} />
      <div className="flex flex-col gap-6 lg:flex-row lg:items-start">
        <aside className="flex flex-col gap-4 lg:w-104 lg:shrink-0">
          <SummaryCard />
          <AverageCard search={search} />
        </aside>
        <div className="min-w-0 flex-1">
          <ReviewList search={search} />
        </div>
      </div>
      <AddReviewsDialog open={adding} onClose={() => setAdding(false)} />
      <AskDialog open={asking} onClose={() => setAsking(false)} />
    </TabPage>
  );
}

function ReviewFilters({ search, set }: { search: ReputationSearch; set: SetSearch }) {
  const { t, prefs } = useApp();
  const sources = useToolQuery('review-sources.list', {});
  const [typed, setTyped] = useState(search.q ?? '');
  const sites = [...new Map((sources.data?.sources ?? []).map((s) => [s.site, s.siteLabel])).entries()];
  return (
    <div className="flex flex-wrap items-center gap-2" role="toolbar" aria-label={t('marketing.filters')}>
      <Select value={search.rating ? String(search.rating) : ALL} onValueChange={(v) => set({ rating: v === ALL ? undefined : Number(v) })}>
        <SelectTrigger className="w-36" aria-label={t('reputation.rating')} data-testid="review-rating-filter">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value={ALL}>{t('reputation.anyRating')}</SelectItem>
          {[5, 4, 3, 2, 1].map((n) => (
            <SelectItem key={n} value={String(n)}>
              {t('reputation.stars', { count: n })}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
      <Select value={search.site ?? ALL} onValueChange={(v) => set({ site: v === ALL ? undefined : v })}>
        <SelectTrigger className="w-60 max-md:w-40" aria-label={t('reputation.site')} data-testid="review-site-filter">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value={ALL}>{t('reputation.anySite')}</SelectItem>
          <SelectItem value="manual">{t('reputation.byHand')}</SelectItem>
          {sites.map(([site, label]) => (
            <SelectItem key={site} value={site}>
              {label}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
      <div className="flex items-center gap-1 rounded-md border border-border-strong bg-surface ps-1" role="group" aria-label={t('reputation.days')}>
        <Input className="w-36 border-0" type="date" aria-label={t('marketing.figures.from')} value={search.from ?? ''} max={search.to} onChange={(e) => set({ from: e.target.value || undefined })} data-testid="review-from" />
        <Icon icon={ArrowRight} size="sm" className="shrink-0 text-text-muted rtl:-scale-x-100" />
        <Input className="w-36 border-0" type="date" aria-label={t('marketing.figures.to')} value={search.to ?? ''} min={search.from} onChange={(e) => set({ to: e.target.value || undefined })} data-testid="review-to" />
      </div>
      {search.from || search.to ? <ZoneNote zone={prefs.timeZone} /> : null}
      <Select value={search.replied ?? ALL} onValueChange={(v) => set({ replied: v === 'yes' || v === 'no' ? v : undefined })}>
        <SelectTrigger className="w-40" aria-label={t('reputation.replyFilter')} data-testid="review-reply-filter">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value={ALL}>{t('reputation.anyReply')}</SelectItem>
          <SelectItem value="no">{t('reputation.notReplied')}</SelectItem>
          <SelectItem value="yes">{t('reputation.replied')}</SelectItem>
        </SelectContent>
      </Select>
      <form
        role="search"
        className="relative ms-auto w-44 max-md:w-full"
        onSubmit={(e) => {
          e.preventDefault();
          set({ q: typed.trim() || undefined });
        }}
      >
        <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2 top-1/2 -translate-y-1/2 text-text-muted" />
        <Input className="ps-8" aria-label={t('reputation.search')} placeholder={t('reputation.searchShort')} value={typed} onChange={(e) => setTyped(e.target.value)} data-testid="review-search" />
      </form>
    </div>
  );
}

function SummarySwitch() {
  const { t } = useApp();
  const act = useAct();
  const settings = useToolQuery('reputation.settings.get', {});
  if (!settings.data) return null;
  const on = settings.data.reviewsSummary;
  return (
    <label className="me-2 flex items-center gap-2 text-heading text-text">
      <Switch checked={on} onCheckedChange={(next) => void act({ tool: 'reputation.settings.update', input: { reviewsSummary: next }, done: () => (next ? t('reputation.summary.turnedOn') : t('reputation.summary.turnedOff')), refresh: ['reputation.settings.get', 'reviews.summary.get'] })} data-testid="reviews-summary-switch" />
      {t('reputation.summary.title')}
    </label>
  );
}

function SummaryCard() {
  const { t } = useApp();
  const act = useAct();
  const summary = useToolQuery('reviews.summary.get', {});
  const some = (useToolQuery('reviews.list', summary.data?.on && summary.data.summary === null ? { spam: false, limit: 1 } : null).data?.count ?? 0) > 0;
  const [writing, setWriting] = useState(false);
  const d = summary.data;
  if (!d?.on) return null;
  const write = async () => {
    setWriting(true);
    await act({ tool: 'reviews.summary.refresh', input: {}, done: () => t('reputation.summary.written'), refresh: ['reviews.summary.get'], undoable: false });
    setWriting(false);
  };
  return (
    <section className="flex flex-col gap-2 rounded-lg border border-border bg-surface p-4" data-testid="reviews-summary">
      <div className="flex items-center justify-between gap-2">
        <span className="flex items-center gap-2 text-body-medium text-text-accent">
          <Icon icon={Sparkles} size="sm" />
          {t('reputation.summary.title')}
        </span>
        {d.summary !== null || some ? (
          <Button size="sm" variant="ghost" disabled={writing} onClick={() => void write()} data-testid="reviews-summary-refresh">
            <Icon icon={RefreshCw} size="sm" />
            {d.summary === null ? t('reputation.summary.write') : t('reputation.summary.rewrite')}
          </Button>
        ) : null}
      </div>
      {d.summary !== null ? (
        <>
          <p className="text-body whitespace-pre-wrap text-text-secondary" data-testid="reviews-summary-text">
            {d.summary}
          </p>
          {d.stale ? <p className="text-small text-text-muted">{t('reputation.summary.stale')}</p> : null}
        </>
      ) : some ? (
        <p className="text-body text-text-secondary">{t('reputation.summary.none')}</p>
      ) : (
        <p className="text-body text-text-secondary">
          {t('reputation.summary.noReviews')}{' '}
          <TabLink tab="settings" search={{ section: 'integrations' }} className="text-text-accent underline">
            {t('reputation.summary.connect')}
          </TabLink>
        </p>
      )}
    </section>
  );
}

function AverageCard({ search }: { search: ReputationSearch }) {
  const { t, format } = useApp();
  const base = useListFilters(search);
  const counts = [5, 4, 3, 2, 1].map((n) => ({ stars: n, query: useToolQuery('reviews.list', { ...base, spam: false, minRating: n, maxRating: n, limit: 1 }) }));
  const loading = counts.some((c) => c.query.data === undefined && !c.query.error);
  const total = counts.reduce((sum, c) => sum + (c.query.data?.count ?? 0), 0);
  const points = counts.reduce((sum, c) => sum + c.stars * (c.query.data?.count ?? 0), 0);
  const average = total ? Math.round((points / total) * 10) / 10 : 0;
  return (
    <section className="flex flex-col gap-4 rounded-lg border border-border bg-surface px-6 py-5" data-testid="reviews-average">
      <div className="flex flex-col items-center gap-1 text-center">
        <h2 className="text-title-sm text-text">{t('reputation.average.title')}</h2>
        {loading ? (
          <Skeleton className="h-10 w-24" />
        ) : (
          <p className="text-figure text-text tabular-nums" data-testid="reviews-average-figure">
            {t('reputation.average.figure', { average: format.number(average) })}
          </p>
        )}
        <span className="flex items-center gap-2">
          <Stars rating={average} />
          <span className="text-body text-text-muted">{t('reputation.average.count', { count: total })}</span>
        </span>
      </div>
      <Separator />
      <ul className="flex flex-col gap-2" data-testid="reviews-spread">
        {counts.map(({ stars, query }) => {
          const share = total ? Math.round(((query.data?.count ?? 0) / total) * 100) : 0;
          return (
            <li key={stars} className="flex items-center gap-3 text-body">
              <span className="flex w-8 shrink-0 items-center gap-0.5 text-text-secondary tabular-nums">
                {format.number(stars)}
                <Icon icon={Star} size="sm" fill="currentColor" className="text-warning" />
              </span>
              <span className="h-4 min-w-0 flex-1 overflow-hidden rounded-full bg-chip" role="img" aria-label={t('reputation.average.share', { stars, share })}>
                <span className="block h-full w-(--bar) rounded-full bg-warning" style={{ '--bar': `${String(share)}%` } as CSSProperties} />
              </span>
              <span className="w-10 shrink-0 text-end font-mono text-mono-small text-text">{t('reputation.average.percent', { share })}</span>
            </li>
          );
        })}
      </ul>
    </section>
  );
}

function ReviewList({ search }: { search: ReputationSearch }) {
  const { t } = useApp();
  const sites = useToolQuery('review-sources.sites', {});
  const list = usePagedList('reviews.list', { limit: 50, ...useListFilters(search), ...(search.rating ? { minRating: search.rating, maxRating: search.rating } : {}) });
  const contacts = useContactPage((list.data?.reviews ?? []).flatMap(review => review.contactId ? [review.contactId] : []));
  const filtered = search.site !== undefined || search.rating !== undefined || search.replied !== undefined || search.q !== undefined || search.from !== undefined || search.to !== undefined;
  return (
    <ReadState
      query={list}
      empty={(d) => d.reviews.length === 0}
      icon={MessageSquareX}
      emptyTitle={filtered ? t('reputation.noneMatch') : t('reputation.empty')}
      {...(filtered
        ? {}
        : {
            emptyAction: (
              <TabButton variant="primary" tab="settings" search={{ section: 'integrations' }} testId="reviews-empty-connect">
                {t('reputation.startCollecting')}
              </TabButton>
            ),
          })}
      testId="reviews"
    >
      {(d) => (
        <div className="flex flex-col gap-6" data-testid="reviews-list">
          <p className="sr-only">{t('reputation.count', { count: d.count })}</p>
          {d.reviews.map((r) => (
            <ReviewCard
              key={r.id}
              review={r}
              contact={r.contactId ? contacts.rows.get(r.contactId) : undefined}
              loadingContacts={contacts.loading}
              reasons={sites.data?.sites.find((s) => s.name === r.site)?.reportReasons ?? []}
            />
          ))}
          {list.pager}
        </div>
      )}
    </ReadState>
  );
}

function ReviewCard({ review: r, reasons, contact, loadingContacts }: { review: Review; reasons: string[]; contact: ListedContact | undefined; loadingContacts: boolean }) {
  const { t, format } = useApp();
  const act = useAct();
  const [replying, setReplying] = useState(false);
  const [text, setText] = useState(r.replyDraft ?? '');
  const textNow = useRef(text);
  const replyBox = useRef<HTMLTextAreaElement>(null);
  textNow.current = text;
  const [editingReply, setEditingReply] = useState(false);
  const [reporting, setReporting] = useState(false);
  const [linking, setLinking] = useState(false);
  const couldBe = useToolQuery('reviews.get', linking && !r.contactId ? { id: r.id } : null).data?.suggestedContacts ?? [];
  const [editing, setEditing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [gapsHeld, setGapsHeld] = useState(false);
  const refresh = [...REVIEW_READS];
  const fail = (e: ToolCallError) => {
    setError(e.message);
    return true;
  };
  const link = (contactId: string) => {
    setLinking(false);
    void act({ tool: 'reviews.link-contact', input: { id: r.id, contactId }, done: () => t('reputation.linked'), refresh });
  };
  const suggest = async () => {
    const out = await act({ tool: 'reviews.reply.suggest', input: { id: r.id }, done: () => t('reputation.suggested'), refresh, undoable: false, onError: fail });
    if (out?.replyDraft) setText(out.replyDraft);
  };
  const post = async (gapsChecked = false) => {
    if (!gapsChecked && GAP_MARKER.test(text)) {
      setGapsHeld(true);
      return;
    }
    setGapsHeld(false);
    const out = await act({ tool: editingReply ? 'reviews.reply.update' : 'reviews.reply', input: { id: r.id, body: text.trim() }, done: () => t('reputation.replyPosted'), refresh, undoable: false, onError: fail });
    if (out) {
      setReplying(false);
      setEditingReply(false);
    }
  };
  const outcome = (status: 'reported-outside' | 'removed' | 'kept') => void act({ tool: 'reviews.report.update', input: { id: r.id, status }, done: () => t('reputation.reportRecorded'), refresh, onError: fail });
  const open = replying || editingReply;
  const name = r.author || t('reputation.anonymous');
  const reportable = !r.addedByHand && !r.removed && (r.report.status === 'none' || r.report.status === 'kept');
  const reported = r.report.status === 'to-report-outside' || r.report.status === 'reported' || r.report.status === 'reported-outside';
  return (
    <article className="flex flex-col gap-4 rounded-lg border border-border bg-surface px-6 py-5" data-testid={`review-${r.author || r.id}`}>
      <div className="flex items-start gap-3">
        <span className="relative shrink-0">
          <Avatar name={name} size={34} src={r.photoUrl} />
          {r.addedByHand ? (
            <span className="absolute -end-1 -bottom-1 inline-flex size-4 items-center justify-center rounded-full border border-border bg-surface text-text-muted" role="img" aria-label={t('reputation.addedByHand')} data-testid="review-hand-badge">
              <Icon icon={Pencil} size="xs" />
            </span>
          ) : null}
        </span>
        <div className="flex min-w-0 flex-1 flex-col gap-1">
          <div className="flex flex-wrap items-center gap-x-4 gap-y-1">
            <span className="truncate text-title-sm text-text">{name}</span>
            <span className="flex items-center gap-2">
              <Stars rating={r.rating} size="md" />
              <span className="text-title-sm text-text tabular-nums">{format.number(r.rating)}</span>
              <Sentiment sentiment={r.sentiment} />
            </span>
          </div>
          <div className="flex flex-wrap items-center gap-2 text-small text-text-muted">
            <span>{r.addedByHand ? (r.platform ?? t('reputation.addedByHand')) : r.siteLabel}</span>
            {r.spam ? (
              <Badge tone="danger" title={r.spamReason ?? undefined} data-testid="review-spam-badge">
                {t('reputation.spam.badge')}
              </Badge>
            ) : null}
            {r.edited ? <Badge>{t('reputation.edited')}</Badge> : null}
            {r.removed ? <Badge tone="danger">{t('reputation.removedAtSite')}</Badge> : null}
            {r.report.status !== 'none' ? <Badge tone="warning">{t(`reputation.report.${r.report.status}` as MessageKey)}</Badge> : null}
            {r.contactId ? (
              <span>
                <ContactLabel id={r.contactId} row={contact} loading={loadingContacts} />
              </span>
            ) : null}
          </div>
        </div>
        <time className="shrink-0 pt-1 text-body text-text-muted max-sm:hidden" dateTime={r.leftAt}>
          {format.dateTime(new Date(r.leftAt))}
        </time>
        <Menu>
          <MenuTrigger asChild>
            <Button size="icon-sm" variant="ghost" aria-label={t('marketing.actions')} data-testid="review-menu">
              <Icon icon={EllipsisVertical} size="sm" />
            </Button>
          </MenuTrigger>
          <MenuContent>
            {reportable ? <MenuItem onSelect={() => setReporting(true)}>{t('reputation.report')}</MenuItem> : null}
            {r.report.status === 'to-report-outside' ? <MenuItem onSelect={() => outcome('reported-outside')}>{t('reputation.reportedOutside')}</MenuItem> : null}
            {reported ? (
              <>
                <MenuItem onSelect={() => outcome('removed')}>{t('reputation.siteRemoved')}</MenuItem>
                <MenuItem onSelect={() => outcome('kept')}>{t('reputation.siteKept')}</MenuItem>
              </>
            ) : null}
            <MenuItem onSelect={() => setLinking(true)}>{t('reputation.linkContact')}</MenuItem>
            <MenuItem onSelect={() => void act({ tool: 'reviews.update', input: { id: r.id, spam: !r.spam }, done: () => (r.spam ? t('reputation.spam.unmarked') : t('reputation.spam.marked')), refresh })} data-testid="review-spam">
              {r.spam ? t('reputation.spam.unmark') : t('reputation.spam.mark')}
            </MenuItem>
            {r.addedByHand ? (
              <>
                <MenuItem onSelect={() => setEditing(true)} data-testid="review-edit">
                  {t('reputation.editReview')}
                </MenuItem>
                <MenuSeparator />
                <MenuItem className="text-danger" onSelect={() => void act({ tool: 'reviews.delete', input: { id: r.id }, done: () => t('reputation.deleted'), refresh })} data-testid="review-delete">
                  {t('reputation.delete')}
                </MenuItem>
              </>
            ) : null}
          </MenuContent>
        </Menu>
      </div>
      <time className="text-small text-text-muted sm:hidden" dateTime={r.leftAt}>
        {format.dateTime(new Date(r.leftAt))}
      </time>
      {r.body ? <p className="text-body-medium whitespace-pre-wrap text-text-secondary">{r.body}</p> : null}
      {r.reply && !editingReply ? (
        <div className="flex flex-col gap-1 rounded-md border-s-2 border-accent bg-surface-subtle px-3 py-2" data-testid="review-reply">
          <span className="text-small-medium text-text-muted">{t('reputation.yourReply', { when: format.date(new Date(r.reply.at)) })}</span>
          <p className="text-body whitespace-pre-wrap">{r.reply.body}</p>
          <div className="flex gap-1">
            <Button
              size="sm"
              variant="ghost"
              onClick={() => {
                setText(r.reply?.body ?? '');
                setEditingReply(true);
              }}
            >
              {t('reputation.editReply')}
            </Button>
            <Button size="sm" variant="ghost" onClick={() => void act({ tool: 'reviews.reply.delete', input: { id: r.id }, done: () => t('reputation.replyDeleted'), refresh, undoable: false, onError: fail })}>
              {t('reputation.deleteReply')}
            </Button>
          </div>
        </div>
      ) : null}
      {r.replyRefused !== null && !r.reply ? (
        <Notice
          tone="warning"
          title={r.replyRefused ? t('reputation.replyRefusedWhy', { site: r.siteLabel, why: r.replyRefused }) : t('reputation.replyRefused', { site: r.siteLabel })}
          {...(open || !r.replyDraft ? {} : { description: r.replyDraft })}
          data-testid="review-reply-refused"
        />
      ) : null}
      {!r.reply && !open && !r.removed ? (
        <div className="flex flex-wrap gap-2">
          <Button size="sm" onClick={() => setReplying(true)} data-testid="review-reply-open">
            <Icon icon={MessageSquareReply} size="sm" />
            {r.replyDraft ? t('reputation.continueReply') : t('reputation.reply')}
          </Button>
        </div>
      ) : null}
      {open ? (
        <div className="flex flex-col gap-2">
          <Textarea ref={replyBox} aria-label={t('reputation.reply')} rows={3} value={text} onChange={(e) => setText(e.target.value)} data-testid="review-reply-text" />
          {gapsHeld && GAP_MARKER.test(text) ? (
            <UnfilledGaps
              testId="review-reply-gaps"
              onFix={() => {
                setGapsHeld(false);
                replyBox.current?.focus();
              }}
              onSendAnyway={() => {
                setGapsHeld(false);
                void post(true);
              }}
            />
          ) : null}
          <div className="flex flex-wrap gap-2">
            <Button size="sm" onClick={() => void suggest()} data-testid="review-suggest">
              <Icon icon={Sparkles} size="sm" />
              {t('reputation.suggest')}
            </Button>
            <DictateButton
              testId="review-reply-dictate"
              read={() => textNow.current}
              field={() => replyBox.current}
              write={(next) => {
                textNow.current = next;
                setText(next);
              }}
              onProblem={setError}
            />
            <WriteWithAi
              adapter={textareaAdapter(
                () => replyBox.current,
                () => textNow.current,
                (next) => {
                  textNow.current = next;
                  setText(next);
                },
              )}
              context={{ reviewId: r.id }}
              place={{ kind: 'review-reply' }}
              example={t('reputation.writeAiExample')}
              testId="review-write-ai"
            />
            {!editingReply ? (
              <Button size="sm" disabled={!text.trim()} onClick={() => void act({ tool: 'reviews.reply.draft', input: { id: r.id, body: text.trim() }, done: () => t('reputation.draftSaved'), refresh, onError: fail })}>
                {t('reputation.saveDraft')}
              </Button>
            ) : null}
            <span className="flex-1" />
            <Button
              size="sm"
              variant="ghost"
              onClick={() => {
                setReplying(false);
                setEditingReply(false);
              }}
            >
              {t('records.cancel')}
            </Button>
            <Button size="sm" variant="primary" disabled={!text.trim()} onClick={() => void post()} data-testid="review-reply-post">
              {r.addedByHand ? t('reputation.saveReply') : t('reputation.postReply')}
            </Button>
          </div>
        </div>
      ) : null}
      {error ? <Notice tone="danger" title={error} /> : null}
      <ReportDialog open={reporting} onClose={() => setReporting(false)} review={r} reasons={reasons} />
      {r.addedByHand ? <EditReviewDialog open={editing} onClose={() => setEditing(false)} review={r} /> : null}
      <Dialog open={linking} onOpenChange={setLinking}>
        <DialogContent title={t('reputation.linkContact')} closeLabel={t('shell.close')}>
          <RecordPicker
            kind={contactKind}
            value={r.contactId}
            label={t('reputation.contact')}
            onChange={(id) => (id ? link(id) : setLinking(false))}
          />
          {couldBe.length > 0 ? (
            <div className="flex flex-wrap items-center gap-2" data-testid="review-could-be">
              <span className="text-body text-text-muted">{t('reputation.couldBe')}</span>
              {couldBe.map((c) => (
                <Button key={c.id} size="sm" onClick={() => link(c.id)}>
                  {c.name}
                  {c.email ? <span className="text-text-muted">{c.email}</span> : null}
                </Button>
              ))}
            </div>
          ) : null}
        </DialogContent>
      </Dialog>
    </article>
  );
}

function ReportDialog({ open, onClose, review, reasons }: { open: boolean; onClose: () => void; review: Review; reasons: string[] }) {
  const { t } = useApp();
  const act = useAct();
  const [reason, setReason] = useState('');
  const [outside, setOutside] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const send = async () => {
    const out = await act({
      tool: 'reviews.report',
      input: { id: review.id, reason: reason.trim() },
      done: () => t('reputation.reported'),
      refresh: [...REVIEW_READS],
      undoable: false,
      onError: (e) => {
        setError(e.message);
        return true;
      },
    });
    if (out?.reportUrl) setOutside(out.reportUrl);
    else if (out) onClose();
  };
  return (
    <Dialog
      open={open}
      onOpenChange={(o) => {
        if (!o) {
          setOutside(null);
          setError(null);
          onClose();
        }
      }}
    >
      <DialogContent title={t('reputation.report')} closeLabel={t('shell.close')}>
        <div className="flex flex-col gap-3">
          {reasons.length ? (
            <Select value={reason} onValueChange={setReason}>
              <SelectTrigger aria-label={t('reputation.reason')} data-testid="report-reason">
                <SelectValue placeholder={t('reputation.pickReason')} />
              </SelectTrigger>
              <SelectContent>
                {reasons.map((x) => (
                  <SelectItem key={x} value={x}>
                    {x}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          ) : (
            <>
              <Label htmlFor="report-reason-text">{t('reputation.reason')}</Label>
              <Input id="report-reason-text" value={reason} onChange={(e) => setReason(e.target.value)} />
            </>
          )}
          {outside ? (
            <Notice
              title={t('reputation.reportOutside')}
              action={
                <a href={outside} target="_blank" rel="noreferrer" className="text-body text-text-accent">
                  {t('reputation.openReportPage')}
                </a>
              }
            />
          ) : (
            <div className="flex justify-end">
              <Button variant="primary" disabled={!reason.trim()} onClick={() => void send()} data-testid="report-send">
                {t('reputation.report')}
              </Button>
            </div>
          )}
          {error ? <Notice tone="danger" title={error} /> : null}
        </div>
      </DialogContent>
    </Dialog>
  );
}

function EditReviewDialog({ open, onClose, review }: { open: boolean; onClose: () => void; review: Review }) {
  const { t } = useApp();
  const act = useAct();
  const [rating, setRating] = useState(review.rating);
  const [body, setBody] = useState(review.body);
  const [author, setAuthor] = useState(review.author);
  const [day, setDay] = useState(review.leftAt.slice(0, 10));
  const [platform, setPlatform] = useState<string | null>(review.platform);
  const [photo, setPhoto] = useState<Photo | null>(null);
  const [error, setError] = useState<string | null>(null);
  const save = async () => {
    const out = await act({
      tool: 'reviews.update',
      input: {
        id: review.id,
        rating,
        body: body.trim(),
        author: author.trim(),
        ...(day && day !== review.leftAt.slice(0, 10) ? { leftAt: `${day}T12:00:00.000Z` } : {}),
        ...(platform !== review.platform ? { platform } : {}),
        ...(photo ? { photo: { name: photo.name, contentType: photo.contentType, contentBase64: photo.contentBase64 } } : {}),
      },
      done: () => t('reputation.reviewSaved'),
      refresh: [...REVIEW_READS],
      onError: (e) => {
        setError(e.message);
        return true;
      },
    });
    if (out) onClose();
  };
  return (
    <Dialog open={open} onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={t('reputation.editReview')} closeLabel={t('shell.close')} data-testid="review-edit-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          <Label>{t('reputation.rating')}</Label>
          <StarPicker value={rating} onChange={setRating} label={t('reputation.rating')} />
          <Label htmlFor="edit-review-body">{t('reputation.manual.testimonial')}</Label>
          <Textarea id="edit-review-body" rows={4} value={body} onChange={(e) => setBody(e.target.value)} />
          <PhotoPicker value={photo} onChange={setPhoto} current={review.photoUrl} />
          <div className="grid gap-3 sm:grid-cols-2">
            <div className="flex flex-col gap-1.5">
              <Label htmlFor="edit-review-author">{t('reputation.manual.name')}</Label>
              <Input id="edit-review-author" value={author} onChange={(e) => setAuthor(e.target.value)} />
            </div>
            <div className="flex flex-col gap-1.5">
              <Label htmlFor="edit-review-day">{t('reputation.manual.date')}</Label>
              <Input id="edit-review-day" type="date" value={day} onChange={(e) => setDay(e.target.value)} />
            </div>
          </div>
          <Label htmlFor="edit-review-platform">{t('reputation.platform.label')}</Label>
          <PlatformSelect id="edit-review-platform" value={platform} onChange={setPlatform} />
          {error ? <Notice tone="danger" title={error} /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" type="submit" data-testid="review-edit-save">
              {t('reputation.settings.save')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
