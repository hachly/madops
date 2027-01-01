// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Button,
  Card,
  Combobox,
  Dialog,
  DialogContent,
  FieldRow,
  Icon,
  Input,
  Menu,
  MenuContent,
  MenuItem,
  MenuSeparator,
  MenuTrigger,
  Notice,
  PageHeader,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Skeleton,
  Switch,
  Textarea,
} from '@mados/ui';
import { Link, useNavigate, useParams } from '@tanstack/react-router';
import { AudioLines, BookOpen, ClipboardList, FileText, ListChecks, MoreHorizontal, PanelsTopLeft, Paperclip, Plus, Video, type LucideIcon } from 'lucide-react';
import { useState } from 'react';
import { useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useLeaveGuard } from '../../shared/leave-guard.tsx';
import { TemplateField } from '../../shared/templates/template-picker.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ModulePage } from '../../pages/module-page.tsx';
import { ReadState, useAct } from '../../money/common.tsx';
import { PictureInput } from '../../money/picture-input.tsx';
import { BackToPart, NameDialog, StatusBadge } from '../common.tsx';
import { COURSE_READS, LESSON_KINDS, type Course, type CourseModule, type Lesson, type LessonKind, type Release } from '../types.ts';
import { lessonsOf, ReleaseEditor, useReleaseText } from './release.tsx';

export const LESSON_ICONS: Record<LessonKind, LucideIcon> = {
  text: FileText,
  video: Video,
  audio: AudioLines,
  file: Paperclip,
  page: PanelsTopLeft,
  quiz: ListChecks,
  assignment: ClipboardList,
};

export function CourseScreen() {
  const { subAccountId, courseId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId || !courseId) return <ModulePage module="memberships" />;
  return <CoursePage key={courseId} subAccountId={subAccountId} courseId={courseId} />;
}

export type OutlineOperations = NonNullable<ToolInput<'memberships.courses.update'>['operations']>;

export function useOutlineChange(courseId: string) {
  const act = useAct();
  return (operations: OutlineOperations, done: string, onError?: (e: ToolCallError) => boolean) =>
    act({ tool: 'memberships.courses.update', input: { id: courseId, operations }, done: () => done, refresh: COURSE_READS, ...(onError ? { onError } : {}) });
}

function CoursePage({ subAccountId, courseId }: { subAccountId: string; courseId: string }) {
  const { t } = useApp();
  const act = useAct();
  const navigate = useNavigate();
  const course = useToolQuery('memberships.courses.get', { id: courseId });
  const change = useOutlineChange(courseId);
  const [addingModule, setAddingModule] = useState(false);
  const c = course.data;

  const publish = (published: boolean) =>
    void act({
      tool: 'memberships.courses.publish',
      input: { id: courseId, published },
      done: (x) => t(published ? 'portal.course.published' : 'portal.course.unpublished', { name: x.name }),
      refresh: COURSE_READS,
    });

  return (
    <div className="flex min-h-full flex-col" data-testid="course-page">
      <div className="px-4 pt-3 md:px-6">
        <BackToPart subAccountId={subAccountId} part="courses" />
      </div>
      <PageHeader
        title={c?.name ?? t('portal.part.courses')}
        actions={
          c ? (
            <>
              <StatusBadge status={c.status} />
              {c.status === 'draft' ? (
                <Button variant="primary" onClick={() => publish(true)} data-testid="course-publish">
                  {t('portal.publish')}
                </Button>
              ) : (
                <Button onClick={() => publish(false)} data-testid="course-unpublish">
                  {t('portal.unpublish')}
                </Button>
              )}
              <Menu>
                <MenuTrigger asChild>
                  <Button size="icon" variant="ghost" aria-label={t('portal.course.actions', { name: c.name })} data-testid="course-menu">
                    <Icon icon={MoreHorizontal} size="sm" />
                  </Button>
                </MenuTrigger>
                <MenuContent>
                  <MenuItem
                    onSelect={() =>
                      void act({ tool: 'memberships.courses.copy', input: { id: c.id, name: t('portal.course.copyName', { name: c.name }) }, done: (made) => t('portal.course.made', { name: made.name }), refresh: COURSE_READS }).then((made) => {
                        if (made) void navigate({ to: '/s/$subAccountId/memberships/courses/$courseId', params: { subAccountId, courseId: made.id } });
                      })
                    }
                  >
                    {t('portal.course.copy')}
                  </MenuItem>
                  <MenuItem
                    onSelect={() =>
                      void act({ tool: 'memberships.courses.delete', input: { id: c.id }, done: () => t('portal.course.deleted', { name: c.name }), refresh: COURSE_READS }).then((done) => {
                        if (done) void navigate({ to: '/s/$subAccountId/memberships/$part', params: { subAccountId, part: 'courses' }, ignoreBlocker: true });
                      })
                    }
                  >
                    {t('portal.delete')}
                  </MenuItem>
                </MenuContent>
              </Menu>
            </>
          ) : null
        }
      />
      <div className="px-4 py-4 md:px-6 md:py-5">
        <ReadState query={course} empty={() => false} icon={BookOpen} emptyTitle="" testId="course">
          {(d) => (
            <div className="grid grid-cols-1 gap-4 lg:grid-cols-3">
              <div className="flex min-w-0 flex-col gap-3 lg:col-span-2" data-testid="course-outline">
                {d.modules.map((m, i) => (
                  <ModuleCard key={m.id} subAccountId={subAccountId} course={d} module={m} index={i} />
                ))}
                <Button className="self-start" onClick={() => setAddingModule(true)} data-testid="module-add">
                  <Icon icon={Plus} size="sm" />
                  {t('portal.module.add')}
                </Button>
              </div>
              <CourseDetails course={d} />
            </div>
          )}
        </ReadState>
      </div>
      <NameDialog
        open={addingModule}
        title={t('portal.module.add')}
        nameLabel={t('portal.module.name')}
        submitLabel={t('portal.create')}
        onClose={() => setAddingModule(false)}
        onSubmit={async ({ name }) => {
          let refused: ToolCallError | null = null;
          const done = await change([{ op: 'add-module', name }], t('portal.module.added', { name }), (e) => {
            refused = e;
            return true;
          });
          if (done) setAddingModule(false);
          return refused;
        }}
        testId="module-add-dialog"
      />
    </div>
  );
}

function ModuleCard({ subAccountId, course, module, index }: { subAccountId: string; course: Course; module: CourseModule; index: number }) {
  const { t } = useApp();
  const act = useAct();
  const navigate = useNavigate();
  const change = useOutlineChange(course.id);
  const releaseText = useReleaseText();
  const [renaming, setRenaming] = useState(false);
  const [scheduling, setScheduling] = useState(false);
  const [adding, setAdding] = useState(false);
  const [unlocking, setUnlocking] = useState<{ id: string; name: string } | null>(null);
  const last = course.modules.length - 1;
  const firstLesson = module.lessons[0];
  const earlier = firstLesson ? lessonsOf(course).slice(0, lessonsOf(course).indexOf(firstLesson)) : lessonsOf(course);

  const moveLesson = (lesson: Lesson, at: number) => void change([{ op: 'move-lesson', id: lesson.id, position: at }], t('portal.lesson.moved', { name: lesson.name }));

  return (
    <Card
      title={module.name}
      data-testid={`module-${index}`}
      actions={
        <>
          {module.release.kind !== 'immediate' ? <span className="hidden text-small text-text-muted sm:inline">{releaseText(module.release, course)}</span> : null}
          <Menu>
            <MenuTrigger asChild>
              <Button size="icon-sm" variant="ghost" aria-label={t('portal.module.actions', { name: module.name })} data-testid={`module-${index}-menu`}>
                <Icon icon={MoreHorizontal} size="sm" />
              </Button>
            </MenuTrigger>
            <MenuContent>
              <MenuItem onSelect={() => setRenaming(true)}>{t('portal.rename')}</MenuItem>
              <MenuItem onSelect={() => setScheduling(true)}>{t('portal.module.schedule')}</MenuItem>
              <MenuItem onSelect={() => setUnlocking({ id: module.id, name: module.name })}>{t('portal.lesson.unlock')}</MenuItem>
              <MenuSeparator />
              <MenuItem disabled={index === 0} onSelect={() => void change([{ op: 'update-module', id: module.id, position: index - 1 }], t('portal.module.moved', { name: module.name }))}>
                {t('portal.moveUp')}
              </MenuItem>
              <MenuItem disabled={index === last} onSelect={() => void change([{ op: 'update-module', id: module.id, position: index + 1 }], t('portal.module.moved', { name: module.name }))}>
                {t('portal.moveDown')}
              </MenuItem>
              <MenuSeparator />
              <MenuItem onSelect={() => void act({ tool: 'memberships.courses.delete', input: { id: module.id }, done: () => t('portal.module.deleted', { name: module.name }), refresh: COURSE_READS })}>{t('portal.delete')}</MenuItem>
            </MenuContent>
          </Menu>
        </>
      }
    >
      {module.release.kind !== 'immediate' ? <p className="px-3 pt-2 text-small text-text-muted sm:hidden">{releaseText(module.release, course)}</p> : null}
      <ol className="flex flex-col">
        {module.lessons.map((l, j) => (
          <li key={l.id} className="flex items-center gap-2 border-b border-border px-3 py-2 last:border-b-0" data-testid="lesson-row">
            <Icon icon={LESSON_ICONS[l.kind]} size="sm" className="shrink-0 text-text-muted" />
            <div className="flex min-w-0 flex-1 flex-col">
              <Link
                to="/s/$subAccountId/memberships/courses/$courseId/lessons/$lessonId"
                params={{ subAccountId, courseId: course.id, lessonId: l.id }}
                className="truncate text-body text-text hover:underline"
                data-testid={`lesson-link-${l.name}`}
              >
                {l.name}
              </Link>
              {l.release.kind !== 'immediate' ? <span className="truncate text-small text-text-muted">{releaseText(l.release, course)}</span> : null}
            </div>
            <Menu>
              <MenuTrigger asChild>
                <Button size="icon-sm" variant="ghost" aria-label={t('portal.lesson.actions', { name: l.name })}>
                  <Icon icon={MoreHorizontal} size="sm" />
                </Button>
              </MenuTrigger>
              <MenuContent>
                <MenuItem onSelect={() => void navigate({ to: '/s/$subAccountId/memberships/courses/$courseId/lessons/$lessonId', params: { subAccountId, courseId: course.id, lessonId: l.id } })}>{t('portal.edit')}</MenuItem>
                <MenuItem onSelect={() => void change([{ op: 'duplicate-lesson', id: l.id }], t('portal.lesson.duplicated', { name: l.name }))}>{t('portal.duplicate')}</MenuItem>
                <MenuItem onSelect={() => setUnlocking({ id: l.id, name: l.name })}>{t('portal.lesson.unlock')}</MenuItem>
                <MenuSeparator />
                <MenuItem disabled={j === 0} onSelect={() => moveLesson(l, j - 1)}>
                  {t('portal.moveUp')}
                </MenuItem>
                <MenuItem disabled={j === module.lessons.length - 1} onSelect={() => moveLesson(l, j + 1)}>
                  {t('portal.moveDown')}
                </MenuItem>
                <MenuSeparator />
                <MenuItem onSelect={() => void act({ tool: 'memberships.courses.delete', input: { id: l.id }, done: () => t('portal.lesson.deleted', { name: l.name }), refresh: COURSE_READS })}>{t('portal.delete')}</MenuItem>
              </MenuContent>
            </Menu>
          </li>
        ))}
      </ol>
      <div className="px-3 py-2">
        <Button size="sm" variant="ghost" onClick={() => setAdding(true)} data-testid={`module-${index}-add-lesson`}>
          <Icon icon={Plus} size="sm" />
          {t('portal.lesson.add')}
        </Button>
      </div>
      <NameDialog
        open={renaming}
        title={t('portal.module.rename')}
        nameLabel={t('portal.module.name')}
        submitLabel={t('portal.save')}
        initial={{ name: module.name }}
        onClose={() => setRenaming(false)}
        onSubmit={async ({ name }) => {
          let refused: ToolCallError | null = null;
          const done = await change([{ op: 'update-module', id: module.id, name }], t('portal.module.renamed', { name }), (e) => {
            refused = e;
            return true;
          });
          if (done) setRenaming(false);
          return refused;
        }}
      />
      <ScheduleDialog open={scheduling} target={{ id: module.id, name: module.name, release: module.release }} earlier={earlier} onClose={() => setScheduling(false)} />
      <AddLessonDialog
        open={adding}
        onClose={() => setAdding(false)}
        onAdd={async (name, kind) => {
          let refused: ToolCallError | null = null;
          const done = await change([{ op: 'add-lesson', moduleId: module.id, name, kind }], t('portal.lesson.added', { name }), (e) => {
            refused = e;
            return true;
          });
          if (done) {
            setAdding(false);
            const made = done.modules.find((m) => m.id === module.id)?.lessons.find((l) => !module.lessons.some((old) => old.id === l.id));
            if (made) void navigate({ to: '/s/$subAccountId/memberships/courses/$courseId/lessons/$lessonId', params: { subAccountId, courseId: course.id, lessonId: made.id } });
          }
          return refused;
        }}
      />
      <UnlockDialog courseId={course.id} target={unlocking} onClose={() => setUnlocking(null)} />
    </Card>
  );
}

function ScheduleDialog({ open, target, earlier, onClose }: { open: boolean; target: { id: string; name: string; release: Release }; earlier: readonly Lesson[]; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const [seen, setSeen] = useState(false);
  const [release, setRelease] = useState<Release>(target.release);
  const [error, setError] = useState<ToolCallError | null>(null);
  if (open !== seen) {
    setSeen(open);
    if (open) {
      setRelease(target.release);
      setError(null);
    }
  }
  const save = async () => {
    const done = await act({
      tool: 'memberships.courses.schedule.update',
      input: { id: target.id, release },
      done: () => t('portal.module.scheduled', { name: target.name }),
      refresh: COURSE_READS,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    if (done) onClose();
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('portal.module.scheduleTitle', { name: target.name })} closeLabel={t('shell.close')} data-testid="schedule-dialog">
        {error ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
        <ReleaseEditor value={release} onChange={setRelease} before={earlier} idPrefix="module" />
        <div className="flex justify-end gap-2">
          <Button variant="ghost" onClick={onClose}>
            {t('records.cancel')}
          </Button>
          <Button variant="primary" onClick={() => void save()} data-testid="schedule-save">
            {t('portal.save')}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}

function AddLessonDialog({ open, onClose, onAdd }: { open: boolean; onClose: () => void; onAdd: (name: string, kind: LessonKind) => Promise<ToolCallError | null> }) {
  const { t } = useApp();
  const [kind, setKind] = useState<LessonKind>('text');
  return (
    <NameDialog open={open} title={t('portal.lesson.add')} nameLabel={t('portal.lesson.name')} submitLabel={t('portal.create')} onClose={onClose} onSubmit={({ name }) => onAdd(name, kind)} testId="lesson-add-dialog">
      <FieldRow label={t('portal.lesson.kind')}>
        <Select value={kind} onValueChange={(v) => setKind(v as LessonKind)}>
          <SelectTrigger className="w-full" aria-label={t('portal.lesson.kind')} data-testid="lesson-add-kind">
            <SelectValue />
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
    </NameDialog>
  );
}

function UnlockDialog({ courseId, target, onClose }: { courseId: string; target: { id: string; name: string } | null; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const members = useToolQuery('memberships.courses.members', target ? { id: courseId } : null);
  const [contactId, setContactId] = useState<string | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [seen, setSeen] = useState<string | null>(null);
  if ((target?.id ?? null) !== seen) {
    setSeen(target?.id ?? null);
    setContactId(null);
    setError(null);
  }
  const save = async () => {
    if (!target || !contactId) return;
    const done = await act({
      tool: 'memberships.lessons.unlock',
      input: { id: target.id, contactId },
      done: () => t('portal.lesson.unlocked', { name: target.name }),
      refresh: ['memberships.progress.get'],
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    if (done) onClose();
  };
  return (
    <Dialog open={target !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('portal.lesson.unlockTitle', { name: target?.name ?? '' })} closeLabel={t('shell.close')} data-testid="unlock-dialog">
        {error ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
        {members.error ? <Notice tone="danger" title={t('money.readError')} description={members.error.message} /> : null}
        <Combobox
          id="unlock-contact"
          options={(members.data?.members ?? []).map((m) => ({ id: m.contactId, label: m.name ?? t('shared.record.unnamed') }))}
          value={contactId}
          onValueChange={setContactId}
          loading={members.loading}
          text={{ label: t('portal.member'), placeholder: t('portal.lesson.unlockPick'), search: t('portal.lesson.unlockSearch'), empty: t('portal.lesson.unlockNobody'), loading: t('shared.loading') }}
        />
        <div className="flex justify-end gap-2">
          <Button variant="ghost" onClick={onClose}>
            {t('records.cancel')}
          </Button>
          <Button variant="primary" disabled={!contactId} onClick={() => void save()} data-testid="unlock-save">
            {t('portal.lesson.unlockNow')}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}

const NONE = 'none';

function CourseDetails({ course }: { course: Course }) {
  const { t } = useApp();
  const act = useAct();
  const templates = useToolQuery('memberships.certificates.templates.list', {});
  const [seen, setSeen] = useState<number | null>(null);
  const [name, setName] = useState(course.name);
  const [description, setDescription] = useState(course.description);
  const [cover, setCover] = useState(course.coverUrl ?? '');
  const [comments, setComments] = useState(course.comments);
  const [autoAdvance, setAutoAdvance] = useState(course.autoAdvance);
  const [certificate, setCertificate] = useState(course.certificateTemplateId ?? NONE);
  const [error, setError] = useState<ToolCallError | null>(null);
  if (course.version !== seen) {
    setSeen(course.version);
    setName(course.name);
    setDescription(course.description);
    setCover(course.coverUrl ?? '');
    setComments(course.comments);
    setAutoAdvance(course.autoAdvance);
    setCertificate(course.certificateTemplateId ?? NONE);
    setError(null);
  }
  const dirty =
    name.trim() !== course.name || description.trim() !== course.description || cover !== (course.coverUrl ?? '') || comments !== course.comments || autoAdvance !== course.autoAdvance || (certificate === NONE ? null : certificate) !== course.certificateTemplateId;
  const guard = useLeaveGuard(() => dirty);
  const save = () =>
    void act({
      tool: 'memberships.courses.update',
      input: { id: course.id, name: name.trim(), description: description.trim(), coverUrl: cover || null, comments, autoAdvance, certificateTemplateId: certificate === NONE ? null : certificate },
      done: (c) => t('portal.course.saved', { name: c.name }),
      refresh: COURSE_READS,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
  return (
    <Card title={t('portal.course.details')} className="self-start" data-testid="course-details">
      {guard.question}
      <form
        className="flex flex-col gap-3 p-3"
        onSubmit={(e) => {
          e.preventDefault();
          save();
        }}
      >
        {error && !error.fieldMessage('name') ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
        <label className="flex flex-col gap-1 text-small text-text-muted" htmlFor="course-name">
          {t('portal.course.name')}
          <Input id="course-name" value={name} onChange={(e) => setName(e.target.value)} data-testid="course-name" />
        </label>
        {error?.fieldMessage('name') ? <p className="text-small text-danger">{error.fieldMessage('name')}</p> : null}
        <label className="flex flex-col gap-1 text-small text-text-muted" htmlFor="course-description">
          {t('portal.course.descriptionLabel')}
          <Textarea id="course-description" value={description} onChange={(e) => setDescription(e.target.value)} />
        </label>
        <div className="flex flex-col gap-1 text-small text-text-muted">
          <label htmlFor="course-cover">{t('portal.cover')}</label>
          <PictureInput id="course-cover" value={cover} onChange={setCover} testId="course-cover" />
          {error?.fieldMessage('coverUrl') ? <p className="text-danger">{error.fieldMessage('coverUrl')}</p> : null}
        </div>
        <label htmlFor="course-comments" className="flex items-center justify-between gap-3 text-body text-text">
          {t('portal.course.comments')}
          <Switch id="course-comments" checked={comments} onCheckedChange={setComments} />
        </label>
        <label htmlFor="course-advance" className="flex items-center justify-between gap-3 text-body text-text">
          {t('portal.course.autoAdvance')}
          <Switch id="course-advance" checked={autoAdvance} onCheckedChange={setAutoAdvance} />
        </label>
        <div className="flex flex-col gap-1 text-small text-text-muted">
          {t('portal.course.certificate')}
          {templates.data || templates.error ? (
            <TemplateField
              type="certificate"
              value={templates.data?.cards.find((c) => c.id === certificate) ?? null}
              onChange={(card) => setCertificate(card?.id ?? NONE)}
              clearable
              placeholder={t('portal.course.noCertificate')}
              testId="course-certificate"
            />
          ) : (
            <Skeleton className="h-control w-full" />
          )}
        </div>
        <Button type="submit" variant="primary" className="self-end" disabled={!dirty || !name.trim()} data-testid="course-save">
          {t('portal.save')}
        </Button>
      </form>
    </Card>
  );
}
