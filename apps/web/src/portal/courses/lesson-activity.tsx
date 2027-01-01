// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Dialog, DialogContent, Icon, Mono, Notice, Stat, Textarea } from '@mados/ui';
import { EyeOff, MessageSquare } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { MemberNameRows } from '../common.tsx';
import { ContactName, useAct } from '../../money/common.tsx';
import { PersonName } from '../../shared/people.tsx';
import type { Attempt, Course, Lesson } from '../types.ts';
import { usePagedList } from '../../shared/pages.tsx';

export function LessonActivity({ course, lesson }: { course: Course; lesson: Lesson }) {
  return (
    <>
      {lesson.kind === 'quiz' || lesson.kind === 'assignment' ? <Attempts lessonId={lesson.id} /> : null}
      {lesson.kind === 'video' && lesson.videoId ? <WatchFigures lessonId={lesson.id} /> : null}
      {course.comments ? <Comments lessonId={lesson.id} /> : null}
    </>
  );
}

const STATUS_TONE: Record<Attempt['status'], 'neutral' | 'accent' | 'success' | 'danger' | 'warning'> = { marked: 'neutral', submitted: 'warning', approved: 'success', rejected: 'danger' };

export const ATTEMPT_READS = ['memberships.attempts.list', 'memberships.progress.get'] as const;

function Attempts({ lessonId }: { lessonId: string }) {
  const { t, format } = useApp();
  const act = useAct();
  const list = useToolQuery('memberships.attempts.list', { lessonId });
  const [reviewing, setReviewing] = useState<Attempt | null>(null);
  return (
    <Card title={t('portal.attempts')} data-testid="lesson-attempts">
      {list.data === undefined ? null : list.data.attempts.length === 0 ? (
        <p className="p-3 text-body text-text-muted">{t('portal.attempts.empty')}</p>
      ) : (
        <ul className="flex flex-col">
          <MemberNameRows rows={list.data.attempts}>{(a, name) => (
            <li key={a.id} className="flex flex-wrap items-center gap-2 border-b border-border px-3 py-2 last:border-b-0" data-testid="attempt-row">
              <span className="min-w-0 flex-1 truncate text-body text-text">
                {name}
              </span>
              <span className="text-small text-text-muted">{t('portal.attempts.number', { n: a.attempt })}</span>
              {a.scorePercent !== null ? <Mono>{`${a.scorePercent}%`}</Mono> : null}
              <Badge tone={STATUS_TONE[a.status]}>{t(`portal.attempts.status.${a.kind === 'quiz' && a.passed !== null ? (a.passed ? 'passed' : 'failed') : a.status}` as MessageKey)}</Badge>
              <span className="text-small text-text-muted">{format.dateTime(new Date(a.createdAt))}</span>
              {a.kind === 'assignment' ? (
                <Button size="sm" variant={a.status === 'submitted' ? 'primary' : 'secondary'} onClick={() => setReviewing(a)} data-testid="attempt-review">
                  {t('portal.attempts.review')}
                </Button>
              ) : a.passed === false && a.retakesLeft === 0 ? (
                <Button size="sm" onClick={() => void act({ tool: 'memberships.attempts.allow', input: { id: a.id }, done: () => t('portal.attempts.allowed'), refresh: ATTEMPT_READS })} data-testid="attempt-allow">
                  {t('portal.attempts.allow')}
                </Button>
              ) : null}
            </li>
          )}</MemberNameRows>
        </ul>
      )}
      <ReviewDialog attempt={reviewing} onClose={() => setReviewing(null)} />
    </Card>
  );
}

export function ReviewDialog({ attempt, onClose }: { attempt: Attempt | null; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const [comment, setComment] = useState('');
  const [seen, setSeen] = useState<string | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  if ((attempt?.id ?? null) !== seen) {
    setSeen(attempt?.id ?? null);
    setComment(attempt?.comment ?? '');
    setError(null);
  }
  const decide = async (approve: boolean) => {
    if (!attempt) return;
    const done = await act({
      tool: 'memberships.assignments.review',
      input: { id: attempt.id, approve, ...(comment.trim() ? { comment: comment.trim() } : {}) },
      done: () => t(approve ? 'portal.attempts.approved' : 'portal.attempts.sentBack'),
      refresh: ATTEMPT_READS,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    if (done) onClose();
  };
  return (
    <Dialog open={attempt !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('portal.attempts.reviewTitle')} closeLabel={t('shell.close')} data-testid="review-dialog">
        {error ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
        {attempt ? (
          <div className="flex flex-col gap-2">
            <p className="text-body text-text">
              <ContactName id={attempt.contactId} />
            </p>
            <div className="max-h-60 overflow-y-auto whitespace-pre-wrap rounded-md border border-border bg-surface-subtle p-3 text-body text-text" data-testid="review-submission">
              {attempt.submission.text || t('portal.attempts.noText')}
            </div>
            {attempt.submission.fileIds.length ? <p className="text-small text-text-muted">{t('portal.attempts.files', { count: attempt.submission.fileIds.length })}</p> : null}
          </div>
        ) : null}
        <label className="flex flex-col gap-1 text-small text-text-muted" htmlFor="review-comment">
          {t('portal.attempts.comment')}
          <Textarea id="review-comment" value={comment} onChange={(e) => setComment(e.target.value)} data-testid="review-comment" />
        </label>
        <div className="flex flex-wrap justify-end gap-2">
          <Button onClick={() => void decide(false)} data-testid="review-send-back">
            {t('portal.attempts.sendBack')}
          </Button>
          <Button variant="primary" onClick={() => void decide(true)} data-testid="review-approve">
            {t('portal.attempts.approve')}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}

function WatchFigures({ lessonId }: { lessonId: string }) {
  const { t, format } = useApp();
  const figures = useToolQuery('memberships.videos.analytics.get', { lessonId });
  const d = figures.data;
  let worst: { fromPercent: number; lost: number } | null = null;
  for (const [i, x] of (d?.dropOff ?? []).entries()) {
    const next = d?.dropOff[i + 1];
    const lost = next ? x.viewers - next.viewers : 0;
    if (lost > 0 && (worst === null || lost > worst.lost)) worst = { fromPercent: x.fromPercent, lost };
  }
  return (
    <Card title={t('portal.video.figures')} data-testid="lesson-figures">
      <div className="grid grid-cols-2 gap-3 p-3 sm:grid-cols-4">
        <Stat label={t('portal.video.starts')} value={d ? format.number(d.starts) : ''} loading={!d} />
        <Stat label={t('portal.video.completions')} value={d ? format.number(d.completions) : ''} loading={!d} />
        <Stat label={t('portal.video.average')} value={d ? `${format.number(Math.round(d.averageWatchedPercent))}%` : ''} loading={!d} />
        <Stat label={t('portal.video.rewatches')} value={d ? format.number(d.rewatches) : ''} loading={!d} />
      </div>
      {worst ? <p className="px-3 pb-3 text-small text-text-muted">{t('portal.video.dropOff', { percent: worst.fromPercent })}</p> : null}
    </Card>
  );
}

interface Post {
  id: string;
  author: { kind: 'member' | 'user'; id: string };
  body: string;
  status: 'visible' | 'held' | 'hidden' | 'removed';
  createdAt: string;
  comments?: Post[];
}

function Author({ author }: { author: Post['author'] }) {
  return author.kind === 'member' ? <ContactName id={author.id} /> : <PersonName userId={author.id} />;
}

function Comments({ lessonId }: { lessonId: string }) {
  const { t, format } = useApp();
  const act = useAct();
  const list = usePagedList('memberships.posts.list', { lessonId });
  const [replying, setReplying] = useState<string | null>(null);
  const [reply, setReply] = useState('');
  const send = async (parentId: string) => {
    const done = await act({ tool: 'memberships.comments.create', input: { lessonId, parentId, body: reply.trim() }, done: () => t('portal.comments.replied'), refresh: ['memberships.posts.list'] });
    if (done) {
      setReply('');
      setReplying(null);
    }
  };
  const hide = (p: Post) => void act({ tool: 'memberships.posts.hide', input: { id: p.id }, done: () => t('portal.comments.hidden'), refresh: ['memberships.posts.list'] });
  const line = (p: Post, reply: boolean) => (
    <div className={reply ? 'ms-6 flex flex-col gap-1 border-s border-border ps-3' : 'flex flex-col gap-1'} data-testid="lesson-comment">
      <div className="flex items-center gap-2 text-small text-text-muted">
        <span className="text-body-medium text-text">
          <Author author={p.author} />
        </span>
        <span>{format.dateTime(new Date(p.createdAt))}</span>
        {p.status !== 'visible' ? <Badge tone="warning">{t(`portal.post.status.${p.status}` as MessageKey)}</Badge> : null}
        {p.status === 'visible' ? (
          <Button size="icon-sm" variant="ghost" className="ms-auto" aria-label={t('portal.comments.hide')} onClick={() => hide(p)}>
            <Icon icon={EyeOff} size="sm" />
          </Button>
        ) : null}
      </div>
      <p className="whitespace-pre-wrap text-body text-text">{p.body}</p>
    </div>
  );
  return (
    <Card title={t('portal.comments')} data-testid="lesson-comments">
      {list.data === undefined ? null : list.data.posts.length === 0 ? (
        <p className="p-3 text-body text-text-muted">{t('portal.comments.empty')}</p>
      ) : (
        <ul className="flex flex-col">
          {list.data.posts.map((p) => (
            <li key={p.id} className="flex flex-col gap-2 border-b border-border p-3 last:border-b-0">
              {line(p, false)}
              {(p.comments ?? []).map((c) => (
                <div key={c.id}>{line(c, true)}</div>
              ))}
              {replying === p.id ? (
                <form
                  className="ms-6 flex flex-col gap-2"
                  onSubmit={(e) => {
                    e.preventDefault();
                    void send(p.id);
                  }}
                >
                  <Textarea autoFocus aria-label={t('portal.comments.reply')} value={reply} onChange={(e) => setReply(e.target.value)} data-testid="comment-reply-text" />
                  <div className="flex justify-end gap-2">
                    <Button size="sm" variant="ghost" onClick={() => setReplying(null)}>
                      {t('records.cancel')}
                    </Button>
                    <Button size="sm" variant="primary" type="submit" disabled={!reply.trim()} data-testid="comment-reply-send">
                      {t('portal.comments.send')}
                    </Button>
                  </div>
                </form>
              ) : (
                <Button
                  size="sm"
                  variant="ghost"
                  className="self-start"
                  onClick={() => {
                    setReply('');
                    setReplying(p.id);
                  }}
                  data-testid="comment-reply"
                >
                  <Icon icon={MessageSquare} size="sm" />
                  {t('portal.comments.reply')}
                </Button>
              )}
            </li>
          ))}
        </ul>
      )}
      {list.pager}
    </Card>
  );
}
