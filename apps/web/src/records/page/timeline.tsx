// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, EmptyState, Icon, Menu, MenuContent, MenuItem, MenuTrigger, Mono, Notice, Popover, PopoverContent, PopoverTrigger, Skeleton, Textarea, cn } from '@mados/ui';
import { ReadNotice } from '../../settings/access.tsx';
import { CalendarClock, Check, ClipboardList, CreditCard, FileText, Globe, History, ListChecks, ListFilter, MessageSquare, MoreHorizontal, NotebookPen, Pencil, Phone, Tag as TagIcon, Target, Trash2, type LucideIcon } from 'lucide-react';
import { Suspense, useEffect, useRef, useState } from 'react';
import { useApi, useLiveChange } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { type ToolCallError, errorOf } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { mayShow, useMay } from '../../shared/may.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { lazyPart } from '../../areas/lazy.ts';
import { textareaAdapter } from '../../shared/write-with-ai-adapters.ts';
import { useToast } from '../../shell/toasts.tsx';
import { useFieldLabel } from '../field-label.ts';
import type { RecordKindConfig } from '../types.ts';
import { FormAnswers, answers, signedDocument } from './form-answers.tsx';
import { useChange } from './side-cards.tsx';

const DocumentDetail = lazyPart(async () => (await import('../../money/payments/document-detail.tsx')).DocumentDetail);
const WriteWithAi = lazyPart(async () => (await import('../../shared/write-with-ai.tsx')).WriteWithAi);

type TimelineEntry = ToolOutput<'records.timeline.list'>['entries'][number];

const TYPES: { type: TimelineEntry['type']; icon: LucideIcon }[] = [
  { type: 'message', icon: MessageSquare },
  { type: 'call', icon: Phone },
  { type: 'note', icon: NotebookPen },
  { type: 'task', icon: ListChecks },
  { type: 'appointment', icon: CalendarClock },
  { type: 'payment', icon: CreditCard },
  { type: 'document', icon: FileText },
  { type: 'opportunity', icon: Target },
  { type: 'tag', icon: TagIcon },
  { type: 'field-change', icon: Pencil },
  { type: 'page-view', icon: Globe },
  { type: 'form', icon: ClipboardList },
];

const GROUNDED: ReadonlySet<string> = new Set(['contact', 'company', 'opportunity', 'task', 'project']);

const typeText = (type: TimelineEntry['type']) => `records.timeline.type.${type}` as MessageKey;

interface FullNote {
  id: string;
  body: string;
  version: number;
}

export interface TimelineProps {
  recordId: string;
  kind: RecordKindConfig;
  version?: number;
  title?: string;
  only?: readonly TimelineEntry['type'][];
  className?: string;
}

export function Timeline({ recordId, kind, version, title, only, className }: TimelineProps) {
  const { t, format } = useApp();
  const fieldLabel = useFieldLabel(kind);
  const { may, probe } = useMay(['records.notes.create', 'records.notes.get', 'records.notes.update', 'records.notes.delete'], { failedIsNone: true });
  const canEdit = mayShow(may, 'records.notes.get') && mayShow(may, 'records.notes.update');
  const canDelete = mayShow(may, 'records.notes.delete');
  const api = useApi();
  const toast = useToast();
  const [picked, setTypes] = useState<TimelineEntry['type'][]>([]);
  const types = only ? [...only] : picked;
  const [entries, setEntries] = useState<TimelineEntry[] | null>(null);
  const [cursor, setCursor] = useState<string | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [reload, setReload] = useState(0);
  const [note, setNote] = useState('');
  const noteBox = useRef<HTMLTextAreaElement>(null);
  const [noteError, setNoteError] = useState<string | null>(null);
  const [posting, setPosting] = useState(false);
  const [editing, setEditing] = useState<FullNote | null>(null);
  const [editError, setEditError] = useState<string | null>(null);
  const [answered, setAnswered] = useState<string | null>(null);
  const [signed, setSigned] = useState<string | null>(null);
  const change = useChange();

  const load = async (from: string | null) => {
    try {
      const page = await api.call('records.timeline.list', { recordId, limit: 25, ...(types.length ? { types } : {}), ...(from ? { cursor: from } : {}) });
      setEntries((current) => (from && current ? [...current, ...page.entries] : page.entries));
      setCursor(page.cursor);
      setError(null);
    } catch (caught) {
      setError(errorOf(caught));
    }
  };

  useEffect(() => {
    setEntries(null);
    void load(null);
  }, [recordId, types.join(','), reload]);

  const refresh = () => {
    void api
      .call('records.timeline.list', { recordId, limit: 25, ...(types.length ? { types } : {}) })
      .then((page) => setEntries((current) => (current ? [...page.entries, ...current.filter((e) => !page.entries.some((p) => p.id === e.id))] : page.entries)))
      .catch(() => {
      });
  };
  useLiveChange(refresh);
  const shown = useRef(version);
  useEffect(() => {
    if (shown.current === version) return;
    shown.current = version;
    refresh();
  }, [version]);

  const addNote = async () => {
    setPosting(true);
    setNoteError(null);
    await change({
      tool: 'records.notes.create',
      input: { recordIds: [recordId], body: note.trim() },
      done: t('records.notes.added'),
      after: (made) => {
        if (made) setNote('');
        setReload((n) => n + 1);
      },
      onError: (error) => {
        setNoteError(error.fieldMessage('body') ?? error.message);
        return true;
      },
    });
    setPosting(false);
  };

  const startEdit = async (noteId: string) => {
    setEditError(null);
    try {
      setEditing(await api.call('records.notes.get', { id: noteId }));
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };

  const saveEdit = async () => {
    if (!editing) return;
    setEditError(null);
    const saved = await change({
      tool: 'records.notes.update',
      input: { id: editing.id, body: editing.body.trim(), version: editing.version },
      done: t('records.notes.saved'),
      after: () => setReload((n) => n + 1),
      onError: (error) => {
        setEditError(error.fieldMessage('version') ?? error.fieldMessage('body') ?? error.message);
        return true;
      },
    });
    if (saved) setEditing(null);
  };

  const deleteNote = (noteId: string) =>
    void change({ tool: 'records.notes.delete', input: { id: noteId }, done: t('records.notes.deleted'), after: () => setReload((n) => n + 1) });

  const toggleType = (type: TimelineEntry['type']) => setTypes((current) => (current.includes(type) ? current.filter((x) => x !== type) : [...current, type]));

  const filter = only ? undefined : (
    <Popover>
      <PopoverTrigger asChild>
        <Button size="sm" variant={picked.length ? 'secondary' : 'ghost'} aria-label={t('records.timeline.filter')} data-testid="timeline-filter">
          <Icon icon={ListFilter} size="sm" />
          {picked.length ? <Badge tone="accent">{format.number(picked.length)}</Badge> : null}
        </Button>
      </PopoverTrigger>
      <PopoverContent align="end" className="flex w-56 flex-col gap-0.5 p-1" aria-label={t('records.timeline.filter')}>
        <div role="group" aria-label={t('records.timeline.filter')} className="flex flex-col">
          {TYPES.map(({ type, icon }) => {
            const on = picked.includes(type);
            return (
              <button
                key={type}
                type="button"
                aria-pressed={on}
                onClick={() => toggleType(type)}
                className="flex h-control items-center gap-2 rounded-sm px-2 text-start text-body text-text hover:bg-hover"
              >
                <Icon icon={icon} size="sm" className="text-text-muted" />
                <span className="flex-1">{t(typeText(type))}</span>
                {on ? <Icon icon={Check} size="sm" className="text-text-accent" /> : null}
              </button>
            );
          })}
        </div>
        {picked.length ? (
          <Button size="sm" variant="ghost" className="justify-start" onClick={() => setTypes([])}>
            {t('records.timeline.showAll')}
          </Button>
        ) : null}
      </PopoverContent>
    </Popover>
  );

  return (
    <Card title={title ?? t('records.timeline.title')} actions={filter} className={cn(className)} data-testid="timeline">
      {probe}
      {mayShow(may, 'records.notes.create') ? (
        <form
          className="flex flex-col gap-2 border-b border-border p-3"
          onSubmit={(e) => {
            e.preventDefault();
            if (note.trim()) void addNote();
          }}
        >
          <Textarea
            ref={noteBox}
            aria-label={t('records.notes.placeholder')}
            placeholder={t('records.notes.placeholder')}
            value={note}
            aria-invalid={noteError ? true : undefined}
            onChange={(e) => setNote(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && (e.metaKey || e.ctrlKey) && note.trim()) {
                e.preventDefault();
                void addNote();
              }
            }}
            data-testid="note-input"
          />
          {noteError ? <p className="text-small text-danger">{noteError}</p> : null}
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-1">
              <Suspense fallback={<span />}>
                <WriteWithAi key={reload} compact adapter={textareaAdapter(() => noteBox.current, () => note, setNote)} context={GROUNDED.has(kind.kind) ? { recordId } : {}} place={{ kind: 'note' }} testId="note-write-ai" />
              </Suspense>
            </div>
            <Button variant="primary" size="sm" type="submit" disabled={!note.trim() || posting}>
              {t('records.notes.add')}
            </Button>
          </div>
        </form>
      ) : null}
      {error ? (
        <div className="p-3">
          {error.code === 'forbidden' ? (
            <ReadNotice title={t('records.timeline.error')} error={error} />
          ) : (
            <Notice tone="danger" title={t('records.timeline.error')} description={error.message} action={<Button size="sm" onClick={() => void load(null)}>{t('records.retry')}</Button>} />
          )}
        </div>
      ) : entries === null ? (
        <div className="flex flex-col gap-3 p-3" aria-busy>
          <Skeleton className="w-3/4" />
          <Skeleton className="w-1/2" />
          <Skeleton className="w-2/3" />
        </div>
      ) : entries.length === 0 ? (
        only ? null : <EmptyState icon={History} title={t('records.timeline.empty')} className="py-10" />
      ) : (
        <ol className="flex flex-col">
          {entries
            .filter((entry) => entry.type !== 'field-change' || (!(entry.field !== null && kind.timelineTold?.includes(entry.field) === true) && !entries.some((own) => own.type !== 'field-change' && own.refId === recordId && own.field !== null && own.field === entry.field)))
            .map((entry) => {
            const known = TYPES.find((x) => x.type === entry.type);
            const icon = known?.icon ?? History;
            const noteId = entry.type === 'note' ? entry.refId : null;
            const open = canEdit && noteId !== null && editing?.id === noteId;
            return (
              <li key={entry.id} className="flex gap-3 border-b border-border px-3 py-2.5 last:border-b-0" data-testid="timeline-entry">
                <span className="mt-0.5 inline-flex size-6 shrink-0 items-center justify-center rounded-full bg-surface-subtle text-text-muted">
                  <Icon icon={icon} size="sm" />
                </span>
                <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                  {open && editing ? (
                    <form
                      className="flex flex-col gap-2"
                      onSubmit={(e) => {
                        e.preventDefault();
                        void saveEdit();
                      }}
                    >
                      <Textarea
                        autoFocus
                        aria-label={t('records.notes.editLabel')}
                        value={editing.body}
                        aria-invalid={editError ? true : undefined}
                        onChange={(e) => setEditing({ ...editing, body: e.target.value })}
                        onKeyDown={(e) => {
                          if (e.key === 'Escape') setEditing(null);
                          else if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) {
                            e.preventDefault();
                            void saveEdit();
                          }
                        }}
                        data-testid="note-edit-input"
                      />
                      {editError ? <p className="text-small text-danger">{editError}</p> : null}
                      <div className="flex justify-end gap-2">
                        <Button variant="ghost" size="sm" onClick={() => setEditing(null)}>
                          {t('records.cancel')}
                        </Button>
                        <Button variant="primary" size="sm" type="submit" data-testid="note-edit-save">
                          {t('records.notes.save')}
                        </Button>
                      </div>
                    </form>
                  ) : signedDocument(entry) ? (
                    <button type="button" className="text-start text-body text-text-accent hover:underline" onClick={() => setSigned(signedDocument(entry))} data-testid="timeline-document">
                      {entry.summary}
                    </button>
                  ) : answers(entry) ? (
                    <button type="button" className="text-start text-body text-text-accent hover:underline" onClick={() => setAnswered(answers(entry))} data-testid="timeline-form-answers">
                      {entry.summary}
                    </button>
                  ) : (
                    <p className="text-body whitespace-pre-wrap text-text">{entry.type === 'field-change' && entry.field ? t('records.timeline.fieldChanged', { field: fieldLabel(entry.field) }) : entry.summary}</p>
                  )}
                  <Mono className="whitespace-nowrap text-mono-meta text-text-muted">{format.dateTime(new Date(entry.at))}</Mono>
                </div>
                {noteId !== null && !open && (canEdit || canDelete) ? (
                  <Menu>
                    <MenuTrigger asChild>
                      <Button variant="ghost" size="icon-sm" aria-label={t('records.notes.actions')} data-testid="note-actions">
                        <Icon icon={MoreHorizontal} size="sm" />
                      </Button>
                    </MenuTrigger>
                    <MenuContent align="end">
                      {canEdit ? (
                        <MenuItem onSelect={() => void startEdit(noteId)} data-testid="note-edit">
                          <Icon icon={Pencil} size="sm" />
                          {t('records.notes.edit')}
                        </MenuItem>
                      ) : null}
                      {canDelete ? (
                        <MenuItem className="text-danger" onSelect={() => deleteNote(noteId)} data-testid="note-delete">
                          <Icon icon={Trash2} size="sm" />
                          {t('records.notes.delete')}
                        </MenuItem>
                      ) : null}
                    </MenuContent>
                  </Menu>
                ) : null}
              </li>
            );
          })}
        </ol>
      )}
      {cursor ? (
        <div className="flex justify-center p-2">
          <Button variant="ghost" size="sm" onClick={() => void load(cursor)}>
            {t('records.timeline.more')}
          </Button>
        </div>
      ) : null}
      <FormAnswers contactId={recordId} submissionId={answered} onClose={() => setAnswered(null)} />
      {signed ? (
        <Suspense fallback={null}>
          <DocumentDetail id={signed} onClose={() => setSigned(null)} />
        </Suspense>
      ) : null}
    </Card>
  );
}
