// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Button,
  Checkbox,
  Dialog,
  DialogContent,
  FieldRow,
  Icon,
  Input,
  Label,
  Menu,
  MenuContent,
  MenuItem,
  MenuTrigger,
  Mono,
  Notice,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from '@mados/ui';
import { Link, useNavigate } from '@tanstack/react-router';
import { BookOpen, MoreHorizontal, Plus, Sparkles } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { errorOf, ReadState, useAct, useMoney } from '../../money/common.tsx';
import { NameDialog, StatusBadge } from '../common.tsx';
import { COURSE_READS } from '../types.ts';
import { AiBox } from '../../shared/ai-box.tsx';

const ALL = 'all';
const STATUSES = ['draft', 'published'] as const;

export function CoursesPart({ subAccountId }: { subAccountId: string }) {
  const { t } = useApp();
  const act = useAct();
  const navigate = useNavigate();
  const [status, setStatus] = useState<(typeof STATUSES)[number] | typeof ALL>(ALL);
  const [making, setMaking] = useState(false);
  const [drafting, setDrafting] = useState(false);
  const list = useToolQuery('memberships.courses.list', status === ALL ? {} : { status });
  const openCourse = (id: string) => void navigate({ to: '/s/$subAccountId/memberships/courses/$courseId', params: { subAccountId, courseId: id } });

  const create = async ({ name, description }: { name: string; description: string }): Promise<ToolCallError | null> => {
    let refused: ToolCallError | null = null;
    const made = await act({
      tool: 'memberships.courses.create',
      input: { name, ...(description ? { description } : {}), modules: [{ name: t('portal.course.firstModule') }] },
      done: (c) => t('portal.course.made', { name: c.name }),
      refresh: COURSE_READS,
      onError: (e) => {
        refused = e;
        return true;
      },
    });
    if (made) {
      setMaking(false);
      openCourse(made.id);
    }
    return refused;
  };

  return (
    <div className="flex flex-col gap-3" data-testid="courses-part">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 flex-col">
          <h2 className="sr-only">{t('portal.part.courses')}</h2>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Button onClick={() => setDrafting(true)} data-testid="course-ai">
            <Icon icon={Sparkles} size="sm" />
            {t('portal.course.ai')}
          </Button>
          <Button variant="primary" onClick={() => setMaking(true)} data-testid="course-new">
            <Icon icon={Plus} size="sm" />
            {t('portal.course.new')}
          </Button>
        </div>
      </div>
      <div className="flex flex-wrap items-center gap-2" role="toolbar" aria-label={t('portal.filters')}>
        <Select value={status} onValueChange={(v) => setStatus(STATUSES.find((s) => s === v) ?? ALL)}>
          <SelectTrigger className="w-44" aria-label={t('portal.filter.status')} data-testid="courses-status">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ALL}>{t('portal.filter.anyStatus')}</SelectItem>
            <SelectItem value="draft">{t('portal.status.draft')}</SelectItem>
            <SelectItem value="published">{t('portal.status.published')}</SelectItem>
          </SelectContent>
        </Select>
      </div>
      <ReadState
        query={list}
        empty={(d) => d.courses.length === 0}
        icon={BookOpen}
        emptyTitle={t('portal.courses.empty')}
        emptyAction={
          <Button variant="primary" onClick={() => setMaking(true)}>
            {t('portal.course.new')}
          </Button>
        }
        testId="courses"
      >
        {(d) => (
          <Table phone={[1, 2, 5]} data-testid="courses-table">
            <TableHeader>
              <TableRow>
                <TableHead>{t('portal.course.name')}</TableHead>
                <TableHead>{t('portal.status')}</TableHead>
                <TableHead className="text-end">{t('portal.course.modules')}</TableHead>
                <TableHead className="text-end">{t('portal.course.lessons')}</TableHead>
                <TableHead className="w-12">
                  <span className="sr-only">{t('portal.actions')}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {d.courses.map((c) => (
                <TableRow key={c.id} data-testid="course-row">
                  <TableCell>
                    <Link to="/s/$subAccountId/memberships/courses/$courseId" params={{ subAccountId, courseId: c.id }} className="text-body-medium text-text hover:underline">
                      {c.name}
                    </Link>
                    {c.description ? <p className="line-clamp-1 text-small text-text-muted">{c.description}</p> : null}
                  </TableCell>
                  <TableCell>
                    <StatusBadge status={c.status} />
                  </TableCell>
                  <TableCell className="text-end">
                    <Mono>{c.modules.length}</Mono>
                  </TableCell>
                  <TableCell className="text-end">
                    <Mono>{c.lessonCount}</Mono>
                  </TableCell>
                  <TableCell className="text-end">
                    <Menu>
                      <MenuTrigger asChild>
                        <Button size="icon-sm" variant="ghost" aria-label={t('portal.course.actions', { name: c.name })}>
                          <Icon icon={MoreHorizontal} size="sm" />
                        </Button>
                      </MenuTrigger>
                      <MenuContent>
                        <MenuItem onSelect={() => openCourse(c.id)}>{t('portal.edit')}</MenuItem>
                        <MenuItem
                          onSelect={() =>
                            void act({ tool: 'memberships.courses.copy', input: { id: c.id, name: t('portal.course.copyName', { name: c.name }) }, done: (made) => t('portal.course.made', { name: made.name }), refresh: COURSE_READS })
                          }
                        >
                          {t('portal.course.copy')}
                        </MenuItem>
                        <MenuItem onSelect={() => void act({ tool: 'memberships.courses.delete', input: { id: c.id }, done: () => t('portal.course.deleted', { name: c.name }), refresh: COURSE_READS })}>
                          {t('portal.delete')}
                        </MenuItem>
                      </MenuContent>
                    </Menu>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
      </ReadState>
      <NameDialog
        open={making}
        title={t('portal.course.new')}
        nameLabel={t('portal.course.name')}
        description={t('portal.course.descriptionLabel')}
        submitLabel={t('portal.create')}
        onClose={() => setMaking(false)}
        onSubmit={create}
        testId="course-new-dialog"
      />
      <DraftWithAi open={drafting} onClose={() => setDrafting(false)} onMade={openCourse} />
    </div>
  );
}

const LEVELS = ['beginner', 'intermediate', 'advanced'] as const;

interface DraftPreview {
  outline: string;
  lessons: number;
  level: (typeof LEVELS)[number];
  quizzes: boolean;
  cost: { amountMicros: number; currency: string; description: string };
}

function DraftWithAi({ open, onClose, onMade }: { open: boolean; onClose: () => void; onMade: (id: string) => void }) {
  const { t } = useApp();
  const api = useApi();
  const act = useAct();
  const money = useMoney();
  const [seen, setSeen] = useState(false);
  const [description, setDescription] = useState('');
  const [lessons, setLessons] = useState('6');
  const [level, setLevel] = useState<(typeof LEVELS)[number]>('beginner');
  const [quizzes, setQuizzes] = useState(true);
  const [preview, setPreview] = useState<DraftPreview | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  if (open !== seen) {
    setSeen(open);
    if (open) {
      setPreview(null);
      setError(null);
    }
  }
  const ask = () => {
    const count = Number.parseInt(lessons, 10);
    return { description: description.trim(), ...(Number.isInteger(count) ? { lessons: count } : {}), level, quizzes };
  };
  const look = async () => {
    setBusy(true);
    setError(null);
    try {
      setPreview(await api.call('memberships.courses.generate.preview', ask()));
    } catch (caught) {
      setError(errorOf(caught));
    }
    setBusy(false);
  };
  const draft = async () => {
    setBusy(true);
    const made = await act({
      tool: 'memberships.courses.generate',
      input: ask(),
      done: (c) => t('portal.course.drafted', { name: c.name }),
      refresh: COURSE_READS,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    setBusy(false);
    if (made) {
      onClose();
      onMade(made.id);
    }
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('portal.course.ai')} closeLabel={t('shell.close')} data-testid="course-ai-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void (preview ? draft() : look());
          }}
        >
          {error?.beyond('description') ? <Notice tone="danger" title={t('portal.refused')} description={error.beyond('description')} /> : null}
          <FieldRow label={t('portal.course.aiAsk')} htmlFor="course-ai-ask" error={error?.fieldMessage('description') ?? null}>
            <AiBox
              id="course-ai-ask"
              autoFocus
              value={description}
              onValueChange={(next) => {
                setDescription(next);
                setPreview(null);
              }}
              placeholder={t('portal.course.aiPlaceholder')}
              inputTestId="course-ai-ask"
              testId="course-ai"
            />
          </FieldRow>
          <FieldRow label={t('portal.course.lessons')} htmlFor="course-ai-lessons">
            <Input
              id="course-ai-lessons"
              type="number"
              min={1}
              max={30}
              className="w-24"
              value={lessons}
              onChange={(e) => {
                setLessons(e.target.value);
                setPreview(null);
              }}
            />
          </FieldRow>
          <FieldRow label={t('portal.course.level')}>
            <Select
              value={level}
              onValueChange={(v) => {
                setLevel(v as (typeof LEVELS)[number]);
                setPreview(null);
              }}
            >
              <SelectTrigger className="w-44" aria-label={t('portal.course.level')}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {LEVELS.map((l) => (
                  <SelectItem key={l} value={l}>
                    {t(`portal.course.level.${l}` as MessageKey)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
          <div className="flex items-center gap-2">
            <Checkbox
              id="course-ai-quizzes"
              checked={quizzes}
              onCheckedChange={(v) => {
                setQuizzes(v === true);
                setPreview(null);
              }}
            />
            <Label htmlFor="course-ai-quizzes">{t('portal.course.aiQuizzes')}</Label>
          </div>
          {preview ? (
            <Notice tone="info" title={t('portal.course.aiCost', { cost: money(preview.cost) })} data-testid="course-ai-preview" />
          ) : null}
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={onClose}>
              {t('portal.notNow')}
            </Button>
            <Button variant="primary" type="submit" disabled={busy || !description.trim()} data-testid="course-ai-submit">
              {preview ? t('portal.course.aiCreate') : t('portal.course.aiPreview')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
