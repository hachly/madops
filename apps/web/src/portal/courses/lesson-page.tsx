// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { sameValue } from '@mados/shared';
import { Button, Card, FieldRow, FileDrop, Icon, Input, Notice, PageHeader, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Textarea } from '@mados/ui';
import { Link, useNavigate, useParams } from '@tanstack/react-router';
import { ChevronLeft, ExternalLink, FileText, Paperclip, Plus, X } from 'lucide-react';
import { useRef, useState } from 'react';
import { useApi, useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useLeaveGuard } from '../../shared/leave-guard.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { MediaPicker } from '../../money/media-picker.tsx';
import { errorOf, fileToBase64, ReadState, useAct } from '../../money/common.tsx';
import { ModulePage } from '../../pages/module-page.tsx';
import { MarkdownText } from '../../shared/markdown.tsx';
import { MarkdownTools } from '../../shared/markdown-tools.tsx';
import { textareaAdapter, WriteWithAi } from '../../shared/write-with-ai.tsx';
import { COURSE_READS, LESSON_KINDS, type Course, type Lesson, type LessonKind, type Quiz, type Release } from '../types.ts';
import { LESSON_ICONS, type OutlineOperations } from './course-page.tsx';
import { LessonActivity } from './lesson-activity.tsx';
import { QuizEditor } from './quiz-editor.tsx';
import { lessonsOf, ReleaseEditor } from './release.tsx';
import { VideoPreview } from '../video-player.tsx';

export function LessonScreen() {
  const { subAccountId, courseId, lessonId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId || !courseId || !lessonId) return <ModulePage module="memberships" />;
  return <LessonLoader key={lessonId} subAccountId={subAccountId} courseId={courseId} lessonId={lessonId} />;
}

function LessonLoader({ subAccountId, courseId, lessonId }: { subAccountId: string; courseId: string; lessonId: string }) {
  const { t } = useApp();
  const course = useToolQuery('memberships.courses.get', { id: courseId });
  return (
    <div className="flex min-h-full flex-col" data-testid="lesson-page">
      <div className="px-4 pt-3 md:px-6">
        <Link
          to="/s/$subAccountId/memberships/courses/$courseId"
          params={{ subAccountId, courseId }}
          className="-ms-1 inline-flex items-center gap-1 rounded-sm px-1 text-body text-text-muted hover:text-text"
          data-testid="lesson-back"
        >
          <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
          {course.data?.name ?? t('portal.part.courses')}
        </Link>
      </div>
      <ReadState query={course} empty={(c) => !lessonsOf(c).some((l) => l.id === lessonId)} icon={FileText} emptyTitle={t('portal.lesson.missing')} testId="lesson">
        {(c) => {
          const lesson = lessonsOf(c).find((l) => l.id === lessonId);
          return lesson ? <LessonEditor key={`${lesson.id}-${c.version}`} subAccountId={subAccountId} course={c} lesson={lesson} /> : null;
        }}
      </ReadState>
    </div>
  );
}

interface Draft {
  name: string;
  kind: LessonKind;
  body: string;
  videoId: string | null;
  fileIds: string[];
  pageId: string | null;
  release: Release;
  quiz: Quiz | null;
  instructions: string;
  moduleId: string;
}

const draftOf = (l: Lesson): Draft => ({
  name: l.name,
  kind: l.kind,
  body: l.body,
  videoId: l.videoId,
  fileIds: l.fileIds,
  pageId: l.pageId,
  release: l.release,
  quiz: l.quiz,
  instructions: l.assignment?.instructions ?? '',
  moduleId: l.moduleId,
});

const EMPTY_QUIZ: Quiz = { questions: [{ key: 'q1', label: '', type: 'choice', options: [], correct: [] }], passPercent: 80, retakes: 2 };

function LessonEditor({ subAccountId, course, lesson }: { subAccountId: string; course: Course; lesson: Lesson }) {
  const { t } = useApp();
  const act = useAct();
  const navigate = useNavigate();
  const [draft, setDraft] = useState<Draft>(() => draftOf(lesson));
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const set = (change: Partial<Draft>) => setDraft((d) => ({ ...d, ...change }));
  const bodyBox = useRef<HTMLTextAreaElement | null>(null);
  const bodyNow = useRef(draft.body);
  bodyNow.current = draft.body;
  const all = lessonsOf(course);
  const earlier = all.slice(0, all.findIndex((l) => l.id === lesson.id));
  const dirty = !sameValue(draft, draftOf(lesson));
  const guard = useLeaveGuard(() => dirty);

  const save = async () => {
    setBusy(true);
    setError(null);
    const quiz = draft.kind === 'quiz' ? (draft.quiz ?? EMPTY_QUIZ) : null;
    const operations: OutlineOperations = [
      {
        op: 'update-lesson',
        id: lesson.id,
        name: draft.name.trim(),
        kind: draft.kind,
        body: draft.body,
        videoId: draft.kind === 'video' ? draft.videoId : null,
        fileIds: draft.kind === 'file' || draft.kind === 'audio' || draft.kind === 'assignment' || draft.kind === 'text' ? draft.fileIds : [],
        pageId: draft.kind === 'page' ? draft.pageId : null,
        release: draft.release,
        quiz,
        assignment: draft.kind === 'assignment' ? { instructions: draft.instructions } : null,
      },
    ];
    if (draft.moduleId !== lesson.moduleId) operations.push({ op: 'move-lesson', id: lesson.id, moduleId: draft.moduleId, position: course.modules.find((m) => m.id === draft.moduleId)?.lessons.length ?? 0 });
    await act({
      tool: 'memberships.courses.update',
      input: { id: course.id, operations },
      done: () => t('portal.lesson.saved', { name: draft.name.trim() }),
      refresh: COURSE_READS,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    setBusy(false);
  };

  const fieldError = (field: string) => error?.fieldMessage(`operations.0.${field}`) ?? null;
  const Kind = LESSON_ICONS[draft.kind];

  return (
    <>
      {guard.question}
      <PageHeader
        title={lesson.name}
        actions={
          <>
            <Button
              variant="danger"
              onClick={() =>
                void act({ tool: 'memberships.courses.delete', input: { id: lesson.id }, done: () => t('portal.lesson.deleted', { name: lesson.name }), refresh: COURSE_READS }).then((done) => {
                  if (done) void navigate({ to: '/s/$subAccountId/memberships/courses/$courseId', params: { subAccountId, courseId: course.id }, ignoreBlocker: true });
                })
              }
              data-testid="lesson-delete"
            >
              {t('portal.delete')}
            </Button>
            <Button variant="primary" disabled={!dirty || busy || !draft.name.trim()} onClick={() => void save()} data-testid="lesson-save">
              {t('portal.save')}
            </Button>
          </>
        }
      />
      <div className="grid grid-cols-1 gap-4 px-4 py-4 md:px-6 md:py-5 lg:grid-cols-3">
        <div className="flex min-w-0 flex-col gap-4 lg:col-span-2">
          {error && !Object.keys(error.fieldMessages()).length ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
          <Card title={t('portal.lesson.content')} data-testid="lesson-content">
            <div className="flex flex-col gap-3 p-3">
              <FieldRow label={t('portal.lesson.name')} htmlFor="lesson-name" error={fieldError('name')}>
                <Input id="lesson-name" value={draft.name} onChange={(e) => set({ name: e.target.value })} data-testid="lesson-name" />
              </FieldRow>
              <FieldRow label={t('portal.lesson.kind')}>
                <Select value={draft.kind} onValueChange={(v) => set({ kind: v as LessonKind, ...(v === 'quiz' && !draft.quiz ? { quiz: EMPTY_QUIZ } : {}) })}>
                  <SelectTrigger className="w-full sm:w-56" aria-label={t('portal.lesson.kind')} data-testid="lesson-kind">
                    <span className="flex items-center gap-2">
                      <Icon icon={Kind} size="sm" />
                      <SelectValue />
                    </span>
                  </SelectTrigger>
                  <SelectContent>
                    {LESSON_KINDS.map((k) => (
                      <SelectItem key={k} value={k}>
                        {t(`portal.lesson.kind.${k}` as MessageKey)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FieldRow>
              {draft.kind === 'video' ? <VideoChoice value={draft.videoId} onChange={(videoId) => set({ videoId })} error={fieldError('videoId')} /> : null}
              {draft.kind === 'page' ? <PageChoice subAccountId={subAccountId} lessonName={draft.name} value={draft.pageId} onChange={(pageId) => set({ pageId })} error={fieldError('pageId')} /> : null}
              {draft.kind === 'file' || draft.kind === 'audio' || draft.kind === 'text' || draft.kind === 'assignment' ? (
                <FilesChoice accept={draft.kind === 'audio' ? 'audio/*' : undefined} value={draft.fileIds} onChange={(fileIds) => set({ fileIds })} />
              ) : null}
              <FieldRow label={draft.kind === 'text' ? t('portal.lesson.text') : t('portal.lesson.notes')} htmlFor="lesson-body" error={fieldError('body')}>
                <div className="flex flex-col gap-1.5">
                  <MarkdownTools field={() => bodyBox.current} onChange={(body) => set({ body })} />
                  <Textarea ref={bodyBox} id="lesson-body" className="min-h-40" value={draft.body} onChange={(e) => set({ body: e.target.value })} data-testid="lesson-body" />
                  {draft.body.trim() ? <MarkdownText text={draft.body} className="gap-3 rounded-md border border-border p-3 text-body text-text" /> : null}
                  <div>
                    <WriteWithAi
                      adapter={textareaAdapter(
                        () => bodyBox.current,
                        () => bodyNow.current,
                        (body) => {
                          bodyNow.current = body;
                          set({ body });
                        },
                      )}
                      example={t('portal.lesson.writeAiExample')}
                      place={{ kind: draft.kind === 'text' ? 'lesson-text' : 'lesson-notes' }}
                      testId="lesson-write-ai"
                    />
                  </div>
                </div>
              </FieldRow>
              {draft.kind === 'assignment' ? (
                <FieldRow label={t('portal.lesson.instructions')} htmlFor="lesson-instructions">
                  <Textarea id="lesson-instructions" value={draft.instructions} onChange={(e) => set({ instructions: e.target.value })} data-testid="lesson-instructions" />
                </FieldRow>
              ) : null}
            </div>
          </Card>
          {draft.kind === 'quiz' ? <QuizEditor value={draft.quiz ?? EMPTY_QUIZ} onChange={(quiz) => set({ quiz })} error={error} at="operations.0.quiz" /> : null}
          <LessonActivity course={course} lesson={lesson} />
        </div>
        <div className="flex min-w-0 flex-col gap-4">
          <Card title={t('portal.lesson.place')} data-testid="lesson-place">
            <div className="flex flex-col gap-3 p-3">
              <div className="flex flex-col gap-1 text-small text-text-muted">
                {t('portal.lesson.module')}
                <Select value={draft.moduleId} onValueChange={(moduleId) => set({ moduleId })}>
                  <SelectTrigger className="w-full" aria-label={t('portal.lesson.module')} data-testid="lesson-module">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {course.modules.map((m) => (
                      <SelectItem key={m.id} value={m.id}>
                        {m.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
              <div className="flex flex-col gap-1 text-small text-text-muted">
                {t('portal.release')}
                <ReleaseEditor value={draft.release} onChange={(release) => set({ release })} before={earlier} idPrefix="lesson" />
                {fieldError('release') ? <p className="text-small text-danger">{fieldError('release')}</p> : null}
              </div>
            </div>
          </Card>
        </div>
      </div>
    </>
  );
}

function VideoChoice({ value, onChange, error }: { value: string | null; onChange: (id: string | null) => void; error: string | null }) {
  const { t, format } = useApp();
  const api = useApi();
  const videos = useToolQuery('memberships.videos.list', {});
  const [uploading, setUploading] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const chosen = videos.data?.videos.find((v) => v.id === value);
  const [watching, setWatching] = useState<string | null>(null);
  const upload = async (files: File[]) => {
    const file = files[0];
    if (!file) return;
    setUploading(true);
    setProblem(null);
    try {
      const { data } = await api.change('memberships.videos.upload', { name: file.name, contentType: file.type || 'video/mp4', contentBase64: await fileToBase64(file) });
      api.cache.invalidate('memberships.videos.list');
      onChange(data.id);
    } catch (caught) {
      setProblem(errorOf(caught).message);
    }
    setUploading(false);
  };
  return (
    <FieldRow label={t('portal.lesson.video')} error={error ?? problem}>
      <div className="flex flex-col gap-2">
        {videos.data ? (
          <Select value={value ?? ''} onValueChange={(v) => onChange(v || null)}>
            <SelectTrigger className="w-full" aria-label={t('portal.lesson.video')} data-testid="lesson-video">
              <SelectValue placeholder={t('portal.lesson.pickVideo')} />
            </SelectTrigger>
            <SelectContent>
              {videos.data.videos
                .filter((v) => v.deletedAt === null)
                .map((v) => (
                  <SelectItem key={v.id} value={v.id}>
                    {v.name} · {t(`portal.video.status.${v.status}` as MessageKey)}
                  </SelectItem>
                ))}
            </SelectContent>
          </Select>
        ) : (
          <Skeleton className="h-control w-full" />
        )}
        {chosen ? (
          <p className="text-small text-text-muted" data-testid="lesson-video-state">
            {t(`portal.video.status.${chosen.status}` as MessageKey)}
            {chosen.durationSeconds !== null ? ` · ${format.number(Math.round(chosen.durationSeconds / 60))} ${t('portal.video.minutes')}` : ''}
            {chosen.failure ? ` · ${chosen.failure}` : ''}
          </p>
        ) : null}
        {chosen?.status === 'ready' ? (
          watching === chosen.id ? (
            <VideoPreview videoId={chosen.id} />
          ) : (
            <Button variant="secondary" size="sm" className="self-start" onClick={() => setWatching(chosen.id)} data-testid="lesson-video-preview">
              {t('portal.video.preview')}
            </Button>
          )
        ) : null}
        <FileDrop accept="video/mp4,video/quicktime,video/webm" disabled={uploading} onFiles={(files) => void upload(files)} text={{ choose: uploading ? t('portal.video.uploading') : t('portal.video.upload'), hint: t('portal.video.uploadHint') }} />
      </div>
    </FieldRow>
  );
}

function FileName({ id }: { id: string }) {
  const { t } = useApp();
  const file = useToolQuery('media.files.get', { id });
  if (file.error?.code === 'not_found') return <span className="text-text-muted">{t('portal.item.gone')}</span>;
  return <span className="truncate">{file.data?.name ?? '…'}</span>;
}

function FilesChoice({ value, onChange, accept }: { value: string[]; onChange: (ids: string[]) => void; accept: string | undefined }) {
  const { t } = useApp();
  const [picking, setPicking] = useState(false);
  return (
    <FieldRow label={t('portal.lesson.files')}>
      <div className="flex flex-col gap-1" data-testid="lesson-files">
        {value.map((id) => (
          <div key={id} className="flex items-center gap-2 text-body text-text">
            <Icon icon={Paperclip} size="sm" className="shrink-0 text-text-muted" />
            <FileName id={id} />
            <Button size="icon-sm" variant="ghost" className="ms-auto" aria-label={t('portal.lesson.removeFile')} onClick={() => onChange(value.filter((f) => f !== id))}>
              <Icon icon={X} size="sm" />
            </Button>
          </div>
        ))}
        <Button size="sm" variant="ghost" className="self-start" onClick={() => setPicking(true)} data-testid="lesson-add-file">
          <Icon icon={Plus} size="sm" />
          {t('portal.lesson.addFile')}
        </Button>
      </div>
      <MediaPicker open={picking} onOpenChange={setPicking} multiple {...(accept ? { accept } : {})} onPick={(files) => onChange([...value, ...files.map((f) => f.id).filter((id) => !value.includes(id))])} />
    </FieldRow>
  );
}

function PageChoice({ subAccountId, lessonName, value, onChange, error }: { subAccountId: string; lessonName: string; value: string | null; onChange: (id: string | null) => void; error: string | null }) {
  const { t } = useApp();
  const act = useAct();
  const pages = useToolQuery('memberships.pages.list', {});
  const chosen = pages.data?.pages.find((p) => p.id === value);
  const make = async () => {
    const made = await act({ tool: 'memberships.pages.create', input: { name: lessonName.trim() || t('portal.lesson.page') }, done: (p) => t('portal.page.made', { name: p.name }), refresh: ['memberships.pages.list'] });
    if (made) onChange(made.id);
  };
  return (
    <FieldRow label={t('portal.lesson.page')} error={error}>
      <div className="flex flex-col gap-2">
        {pages.data ? (
          <Select value={value ?? ''} onValueChange={(v) => onChange(v || null)}>
            <SelectTrigger className="w-full" aria-label={t('portal.lesson.page')} data-testid="lesson-page-pick">
              <SelectValue placeholder={t('portal.lesson.pickPage')} />
            </SelectTrigger>
            <SelectContent>
              {pages.data.pages.map((p) => (
                <SelectItem key={p.id} value={p.id}>
                  {p.name} · {t(p.status === 'published' ? 'portal.status.published' : 'portal.status.draft')}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        ) : (
          <Skeleton className="h-control w-full" />
        )}
        <div className="flex flex-wrap gap-2">
          <Button size="sm" onClick={() => void make()} data-testid="lesson-page-new">
            <Icon icon={Plus} size="sm" />
            {t('portal.page.new')}
          </Button>
          {chosen ? (
            <Button size="sm" variant="ghost" asChild>
              <a href={`/s/${subAccountId}/sites/${chosen.projectId}/editor?page=${chosen.pageId}`} data-testid="lesson-page-edit">
                <Icon icon={ExternalLink} size="sm" />
                {t('portal.page.edit')}
              </a>
            </Button>
          ) : null}
        </div>
        {chosen && chosen.status !== 'published' ? <p className="text-small text-text-muted">{t('portal.page.draftHint')}</p> : null}
      </div>
    </FieldRow>
  );
}
