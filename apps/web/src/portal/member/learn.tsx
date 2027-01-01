// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { own } from '@mados/shared';
import { Badge, Button, Card, FileDrop, Icon, Notice, Textarea } from '@mados/ui';
import { useNavigate, useParams } from '@tanstack/react-router';
import { Award, BookOpen, Check, ChevronLeft, Download, FileText, Lock } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { base64ToBlob, errorOf, fileToBase64, saveBlob, useAct } from '../../money/common.tsx';
import { MarkdownText } from '../../shared/markdown.tsx';
import { Cover, ProgressBar } from '../common.tsx';
import type { LessonKind } from '../types.ts';
import { VideoPlayer } from '../video-player.tsx';
import { MemberPageFrame } from './page.tsx';
import { MemberRead, MemberTitle, PausedOffers, PersonLine, PortalLink, useHome, usePortalHref } from './parts.tsx';
import { usePagedList } from '../../shared/pages.tsx';

export function MemberCoursesScreen() {
  const { t } = useApp();
  const home = useHome();
  return (
    <div data-testid="member-courses">
      <MemberTitle title={t('portal.portalPart.courses')} />
      <PausedOffers />
      <MemberRead query={home} empty={(h) => h.courses.length === 0 && h.paused.length === 0} icon={BookOpen} emptyTitle={t('portal.m.noCourses')}>
        {(h) => (
          <ul className="grid grid-cols-1 gap-3 md:grid-cols-2">
            {h.courses.map((c) => (
              <li key={c.id}>
                <PortalLink to={`courses/${c.id}`} className="flex flex-col gap-2 rounded-md border border-border bg-surface p-4 hover:bg-hover" testId="member-course">
                  <Cover url={c.coverUrl} icon={BookOpen} className="w-full" />
                  <span className="text-body-medium text-text">{c.name}</span>
                  {c.description ? <span className="line-clamp-2 text-body text-text-muted">{c.description}</span> : null}
                  <ProgressBar done={c.completed} of={c.lessons} label={c.name} />
                  <span className="text-small text-text-muted">{t('portal.m.progress', { done: c.completed, of: c.lessons })}</span>
                </PortalLink>
              </li>
            ))}
          </ul>
        )}
      </MemberRead>
    </div>
  );
}

export function MemberCourseScreen() {
  const { t, format } = useApp();
  const { courseId } = useParams({ strict: false });
  const outline = useToolQuery('memberships.progress.get', { courseId: courseId ?? '' });
  return (
    <div data-testid="member-course">
      <PortalLink to="courses" className="-ms-1 mb-2 inline-flex items-center gap-1 text-body text-text-muted hover:text-text">
        <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
        {t('portal.portalPart.courses')}
      </PortalLink>
      <MemberRead query={outline} empty={(o) => o.courses.length === 0} icon={BookOpen} emptyTitle={t('portal.m.noCourses')}>
        {(o) => {
          const c = o.courses[0];
          if (!c) return null;
          return (
            <>
              {c.coverUrl ? <Cover url={c.coverUrl} icon={BookOpen} className="mb-4 max-h-64 w-full" /> : null}
              <MemberTitle title={c.name} description={t('portal.m.progress', { done: c.completed, of: c.lessons })} />
              <div className="pb-4">
                <ProgressBar done={c.completed} of={c.lessons} label={c.name} />
              </div>
              <div className="flex flex-col gap-3">
                {c.modules.map((m) => (
                  <Card key={m.id} title={m.name}>
                    <ol className="flex flex-col">
                      {m.lessons.map((l) => (
                        <li key={l.id} className="border-b border-border last:border-b-0" data-testid="member-lesson-row">
                          {l.open ? (
                            <PortalLink to={`courses/${c.id}/lessons/${l.id}`} className="flex items-center gap-3 px-4 py-3 hover:bg-hover">
                              <Icon icon={l.completedAt ? Check : FileText} size="sm" className={l.completedAt ? 'text-success' : 'text-text-muted'} />
                              <span className="min-w-0 flex-1 truncate text-body text-text">{l.name}</span>
                            </PortalLink>
                          ) : (
                            <div className="flex items-center gap-3 px-4 py-3" aria-disabled="true">
                              <Icon icon={Lock} size="sm" className="text-text-muted" />
                              <span className="min-w-0 flex-1 truncate text-body text-text-muted">{l.name}</span>
                              {l.opensAt ? <span className="text-small text-text-muted">{t('portal.m.opensOn', { date: format.dateTime(new Date(l.opensAt)) })}</span> : null}
                            </div>
                          )}
                        </li>
                      ))}
                    </ol>
                  </Card>
                ))}
              </div>
            </>
          );
        }}
      </MemberRead>
    </div>
  );
}

interface Lesson {
  id: string;
  courseId: string;
  name: string;
  kind: LessonKind;
  body: string;
  videoId: string | null;
  quiz: { questions: { id: string; text: string; choices: string[]; multiple: boolean }[]; passPercent: number; retakes: number; attemptsLeft: number } | null;
  assignment: { instructions: string } | null;
  completedAt: string | null;
  comments: boolean;
  attempt: { attempt: number; kind: 'quiz' | 'assignment'; status: string; scorePercent: number | null; passed: boolean | null; comment: string | null } | null;
  toFinish: ('quiz' | 'assignment')[];
  page: { url: string; expiresAt: string } | null;
  files: { id: string; name: string; contentType: string; url: string }[];
}

const LESSON_READS = ['memberships.lessons.get', 'memberships.progress.get', 'memberships.portal.home'] as const;

export function MemberLessonScreen() {
  const { t } = useApp();
  const act = useAct();
  const navigate = useNavigate();
  const href = usePortalHref();
  const api = useApi();
  const { courseId, lessonId } = useParams({ strict: false });
  const lesson = useToolQuery('memberships.lessons.get', { id: lessonId ?? '' });
  const openedId = lesson.data?.id;
  useEffect(() => {
    if (!openedId) return;
    void api.change('memberships.lessons.start', { lessonId: openedId }).then(
      () => undefined,
      () => undefined,
    );
  }, [api, openedId]);
  const complete = async (id: string) => {
    const done = await act({
      tool: 'memberships.progress.update',
      input: { lessonId: id, completed: true },
      done: (r) => t(r.courseCompleted ? 'portal.m.courseDone' : 'portal.m.lessonDone'),
      refresh: LESSON_READS,
    });
    if (done?.nextLessonId) void navigate({ href: href(`courses/${courseId ?? ''}/lessons/${done.nextLessonId}`) });
  };
  return (
    <div data-testid="member-lesson">
      <PortalLink to={`courses/${courseId ?? ''}`} className="-ms-1 mb-2 inline-flex items-center gap-1 text-body text-text-muted hover:text-text">
        <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
        {t('portal.m.backToCourse')}
      </PortalLink>
      <MemberRead query={lesson} empty={() => false} icon={Lock} emptyTitle="">
        {(l) => (
          <div className="flex flex-col gap-4">
            <MemberTitle title={l.name} actions={l.completedAt ? <Badge tone="success">{t('portal.m.completed')}</Badge> : null} />
            {l.kind === 'video' && l.videoId ? <LessonVideo lessonId={l.id} videoId={l.videoId} /> : null}
            {l.page ? (
              <MemberPageFrame url={l.page.url} name={l.name} testId="member-lesson-page" />
            ) : l.kind === 'page' ? (
              <Notice title={t('portal.m.pageNotReady')} />
            ) : null}
            {l.kind === 'audio' && l.files[0] ? <audio controls src={l.files[0].url} className="w-full" data-testid="member-lesson-audio" /> : null}
            {l.body ? <MarkdownText text={l.body} className="gap-3 text-body text-text" /> : null}
            {l.files.length && l.kind !== 'audio' ? (
              <Card title={t('portal.lesson.files')}>
                <ul className="flex flex-col">
                  {l.files.map((f) => (
                    <li key={f.id} className="border-b border-border last:border-b-0">
                      <a href={f.url} target="_blank" rel="noreferrer" className="flex items-center gap-3 px-4 py-3 text-body text-text hover:bg-hover" data-testid="member-lesson-file">
                        <Icon icon={Download} size="sm" className="text-text-muted" />
                        {f.name}
                      </a>
                    </li>
                  ))}
                </ul>
              </Card>
            ) : null}
            {l.quiz ? <QuizForm lesson={l} /> : null}
            {l.assignment ? <AssignmentForm lesson={l} /> : null}
            {!l.completedAt && l.toFinish.length === 0 ? (
              <Button variant="primary" className="self-start" onClick={() => void complete(l.id)} data-testid="member-lesson-complete">
                <Icon icon={Check} size="sm" />
                {t('portal.m.markDone')}
              </Button>
            ) : null}
            {l.comments ? <LessonComments lessonId={l.id} /> : null}
          </div>
        )}
      </MemberRead>
    </div>
  );
}

function LessonVideo({ lessonId, videoId }: { lessonId: string; videoId: string }) {
  const { t } = useApp();
  const api = useApi();
  const stream = useToolQuery('memberships.videos.stream', { lessonId });
  const s = stream.data;
  if (stream.error?.code === 'invalid_input') return <Notice title={t('portal.m.videoNotReady')} data-testid="member-video-preparing" />;
  if (stream.error) return <Notice tone="danger" title={stream.error.message} />;
  return (
    <VideoPlayer
      stream={s}
      testId="member-lesson-video"
      onWatch={(kind, positionSeconds) => {
        if (!s) return;
        void api.change('memberships.videos.events', { videoId, session: s.session, events: [{ kind, positionSeconds }] }).then(
          () => (kind === 'ended' ? api.cache.invalidate(...LESSON_READS) : undefined),
          () => undefined,
        );
      }}
    />
  );
}

const unanswered = (given: number | number[] | undefined) => given === undefined || (Array.isArray(given) && given.length === 0);

function QuizForm({ lesson }: { lesson: Lesson }) {
  const { t } = useApp();
  const act = useAct();
  const [answers, setAnswers] = useState<Record<string, number | number[]>>({});
  const [error, setError] = useState<ToolCallError | null>(null);
  const quiz = lesson.quiz;
  const attempt = lesson.attempt?.kind === 'quiz' ? lesson.attempt : null;
  const passed = !lesson.toFinish.includes('quiz');
  if (!quiz || (passed && !attempt)) return null;
  const open = !passed && quiz.attemptsLeft > 0;
  const submit = () =>
    void act({
      tool: 'memberships.assessments.submit',
      input: { lessonId: lesson.id, answers },
      done: () => t('portal.m.quizSent'),
      refresh: LESSON_READS,
      undoable: false,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
  return (
    <Card title={t('portal.quiz')} data-testid="member-quiz">
      <div className="flex flex-col gap-4 p-4">
        {attempt ? (
          <Notice
            tone={passed ? 'success' : 'warning'}
            title={t(passed ? 'portal.m.quizPassed' : open ? 'portal.m.quizNotPassed' : 'portal.m.quizNoAttempts', { score: attempt.scorePercent ?? 0, pass: quiz.passPercent })}
            data-testid="member-quiz-result"
          />
        ) : null}
        {error ? <Notice tone="danger" title={error.message} /> : null}
        {open
          ? quiz.questions.map((q, i) => (
              <fieldset key={q.id} className="flex flex-col gap-2">
                <legend className="pb-1 text-body-medium text-text">{`${i + 1}. ${q.text}`}</legend>
                {q.multiple ? <p className="text-small text-text-muted">{t('portal.m.quizSeveral')}</p> : null}
                {q.choices.map((choice, c) => {
                  const given = own(answers, q.id);
                  const ticked = Array.isArray(given) ? given : [];
                  return (
                    <label key={c} className="flex items-center gap-3 rounded-md border border-border px-3 py-2.5 text-body text-text has-checked:border-accent">
                      {q.multiple ? (
                        <input
                          type="checkbox"
                          className="size-checkbox accent-accent"
                          checked={ticked.includes(c)}
                          onChange={(e) => setAnswers({ ...answers, [q.id]: e.target.checked ? [...ticked, c].sort((a, b) => a - b) : ticked.filter((x) => x !== c) })}
                        />
                      ) : (
                        <input type="radio" name={`q-${q.id}`} className="size-checkbox accent-accent" checked={given === c} onChange={() => setAnswers({ ...answers, [q.id]: c })} />
                      )}
                      {choice}
                    </label>
                  );
                })}
              </fieldset>
            ))
          : null}
        {open ? (
          <div className="flex flex-wrap items-center gap-3">
            <Button variant="primary" disabled={quiz.questions.some((q) => unanswered(own(answers, q.id)))} onClick={submit} data-testid="member-quiz-submit">
              {t('portal.m.submitQuiz')}
            </Button>
            <span className="text-small text-text-muted" data-testid="member-quiz-left">{t('portal.m.quizLeft', { count: quiz.attemptsLeft })}</span>
          </div>
        ) : null}
      </div>
    </Card>
  );
}

function AssignmentForm({ lesson }: { lesson: Lesson }) {
  const { t } = useApp();
  const api = useApi();
  const act = useAct();
  const [text, setText] = useState('');
  const [files, setFiles] = useState<{ id: string; name: string }[]>([]);
  const [problem, setProblem] = useState<string | null>(null);
  const attempt = lesson.attempt?.kind === 'assignment' ? lesson.attempt : null;
  if (!attempt && !lesson.toFinish.includes('assignment')) return null;
  const upload = async (picked: File[]) => {
    setProblem(null);
    for (const file of picked) {
      try {
        const { data } = await api.change('memberships.portal.files.upload', { name: file.name, contentType: file.type, contentBase64: await fileToBase64(file) });
        setFiles((f) => [...f, { id: data.fileId, name: data.name }]);
      } catch (caught) {
        setProblem(errorOf(caught).message);
      }
    }
  };
  const submit = () =>
    void act({
      tool: 'memberships.assessments.submit',
      input: { lessonId: lesson.id, text, fileIds: files.map((f) => f.id) },
      done: () => t('portal.m.assignmentSent'),
      refresh: LESSON_READS,
      undoable: false,
      onError: (e) => {
        setProblem(e.message);
        return true;
      },
    });
  return (
    <Card title={t('portal.lesson.kind.assignment')} data-testid="member-assignment">
      <div className="flex flex-col gap-3 p-4">
        {lesson.assignment?.instructions ? <MarkdownText text={lesson.assignment.instructions} className="text-body text-text" /> : null}
        {attempt ? (
          <Notice
            tone={attempt.status === 'approved' ? 'success' : attempt.status === 'rejected' ? 'warning' : 'info'}
            title={t(`portal.m.assignment.${attempt.status}` as MessageKey)}
            description={attempt.comment ?? undefined}
            data-testid="member-assignment-state"
          />
        ) : null}
        {problem ? <Notice tone="danger" title={problem} /> : null}
        {attempt?.status !== 'approved' && attempt?.status !== 'submitted' ? (
          <>
            <Textarea aria-label={t('portal.m.yourAnswer')} placeholder={t('portal.m.yourAnswer')} value={text} onChange={(e) => setText(e.target.value)} data-testid="member-assignment-text" />
            <FileDrop multiple onFiles={(picked) => void upload(picked)} text={{ choose: t('portal.m.attach') }} />
            {files.length ? <p className="text-small text-text-muted">{files.map((f) => f.name).join(', ')}</p> : null}
            <Button variant="primary" className="self-start" disabled={!text.trim() && files.length === 0} onClick={submit} data-testid="member-assignment-submit">
              {t('portal.m.handIn')}
            </Button>
          </>
        ) : null}
      </div>
    </Card>
  );
}

function LessonComments({ lessonId }: { lessonId: string }) {
  const { t, format } = useApp();
  const act = useAct();
  const list = usePagedList('memberships.posts.list', { lessonId });
  const [body, setBody] = useState('');
  const send = async () => {
    const done = await act({ tool: 'memberships.comments.create', input: { lessonId, body: body.trim() }, done: () => t('portal.comments.replied'), refresh: ['memberships.posts.list'] });
    if (done) setBody('');
  };
  return (
    <Card title={t('portal.comments')} data-testid="member-lesson-comments">
      <ul className="flex flex-col">
        {(list.data?.posts ?? []).map((p) => (
          <li key={p.id} className="flex flex-col gap-1 border-b border-border px-4 py-3 last:border-b-0">
            <PersonLine who={p.author} size={22} sub={format.dateTime(new Date(p.createdAt))} />
            <p className="whitespace-pre-wrap text-body text-text">{p.body}</p>
            {(p.comments ?? []).map((c) => (
              <div key={c.id} className="ms-4 flex flex-col gap-0.5 border-s border-border ps-3">
                <PersonLine who={c.author} size={22} />
                <p className="whitespace-pre-wrap text-body text-text">{c.body}</p>
              </div>
            ))}
          </li>
        ))}
      </ul>
      {list.pager}
      <form
        className="flex flex-col gap-2 p-4"
        onSubmit={(e) => {
          e.preventDefault();
          void send();
        }}
      >
        <Textarea aria-label={t('portal.m.comment')} placeholder={t('portal.m.comment')} value={body} onChange={(e) => setBody(e.target.value)} />
        <Button type="submit" className="self-end" disabled={!body.trim()}>
          {t('portal.comments.send')}
        </Button>
      </form>
    </Card>
  );
}

interface Certificate {
  id: string;
  number: string;
  title: string;
  status: 'valid' | 'expired' | 'revoked';
  issuedAt: string;
  expiresAt: string | null;
}

export function MemberCertificatesScreen() {
  const { t, format } = useApp();
  const api = useApi();
  const list = useToolQuery('memberships.certificates.list', {});
  const [problem, setProblem] = useState<string | null>(null);
  const download = async (c: Certificate) => {
    try {
      const pdf = await api.call('memberships.certificates.pdf', { id: c.id });
      saveBlob(base64ToBlob(pdf.pdfBase64, 'application/pdf'), pdf.fileName);
    } catch (caught) {
      setProblem(errorOf(caught).message);
    }
  };
  return (
    <div data-testid="member-certificates">
      <MemberTitle title={t('portal.part.certificates')} />
      {problem ? <Notice tone="danger" title={problem} /> : null}
      <MemberRead query={list} empty={(d) => d.certificates.length === 0} icon={Award} emptyTitle={t('portal.m.noCertificates')}>
        {(d) => (
          <ul className="flex flex-col gap-3">
            {d.certificates.map((c) => (
              <li key={c.id} className="flex flex-wrap items-center gap-3 rounded-md border border-border bg-surface p-4">
                <Icon icon={Award} className="text-text-accent" />
                <span className="flex min-w-0 flex-1 flex-col">
                  <span className="text-body-medium text-text">{c.title}</span>
                  <span className="text-small text-text-muted">
                    {c.number} · {format.date(new Date(c.issuedAt))}
                    {c.expiresAt ? ` – ${format.date(new Date(c.expiresAt))}` : ''}
                  </span>
                </span>
                {c.status !== 'valid' ? <Badge tone="neutral">{t(`portal.certificate.${c.status}` as MessageKey)}</Badge> : null}
                <Button size="sm" onClick={() => void download(c)} data-testid="member-certificate-pdf">
                  <Icon icon={Download} size="sm" />
                  {t('portal.m.pdf')}
                </Button>
              </li>
            ))}
          </ul>
        )}
      </MemberRead>
    </div>
  );
}
