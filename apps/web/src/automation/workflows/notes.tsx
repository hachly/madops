// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Textarea } from '@mados/ui';
import { Plus, StickyNote as StickyIcon, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { useApp } from '../../app-context.tsx';
import { kindWords } from './steps.ts';
import { NoteField, PanelFrame } from './step-panel.tsx';
import type { Definition, StickyColour, StickyNote, WorkflowNotes } from './types.ts';

export interface NotesChange {
  workflow?: string | null;
  steps?: Record<string, string | null>;
  sticky?: { id?: string; text: string; nearStepId: string | null; color?: StickyColour }[];
}

const NOWHERE = 'none';

export const stickyInput = (notes: readonly StickyNote[]): NonNullable<NotesChange['sticky']> => notes.map((n) => ({ id: n.id, text: n.text, nearStepId: n.nearStepId, ...(n.color ? { color: n.color } : {}) }));

export const STICKY_FILL: Record<StickyColour, string> = {
  yellow: 'bg-warning-soft',
  blue: 'bg-avatar-1-bg',
  green: 'bg-avatar-2-bg',
  orange: 'bg-avatar-3-bg',
  teal: 'bg-avatar-4-bg',
  pink: 'bg-avatar-5-bg',
};

export function NotesPanel({ notes, definition, readOnly, onSave, onClose }: { notes: WorkflowNotes; definition: Definition; readOnly: boolean; onSave: (change: NotesChange) => void; onClose: () => void }) {
  const { t } = useApp();
  const saveSticky = (next: StickyNote[]) => onSave({ sticky: stickyInput(next) });
  return (
    <PanelFrame title={t('automation.notes.title')} icon={StickyIcon} onClose={onClose} testId="notes-panel">
      <NoteField key={notes.workflow ?? ''} id="workflow-note" label={t('automation.notes.workflowNote')} text={notes.workflow} readOnly={readOnly} onSave={(text) => onSave({ workflow: text })} testId="workflow-note" divided={false} />
      <div className="flex flex-col gap-2 border-t border-border pt-3">
        <h3 className="text-body-medium text-text">{t('automation.notes.sticky')}</h3>
        {notes.sticky.map((n) => (
          <StickyEditor
            key={`${n.id} ${n.text} ${n.nearStepId ?? ''}`}
            note={n}
            definition={definition}
            readOnly={readOnly}
            onSave={(next) => saveSticky(notes.sticky.map((m) => (m.id === n.id ? next : m)))}
            onDelete={() => saveSticky(notes.sticky.filter((m) => m.id !== n.id))}
          />
        ))}
        {readOnly ? null : (
          <Button
            size="sm"
            variant="secondary"
            className="self-start"
            onClick={() => onSave({ sticky: [...notes.sticky, { text: t('automation.notes.newSticky'), nearStepId: definition.steps[0]?.id ?? null }] })}
            data-testid="add-sticky-note"
          >
            <Icon icon={Plus} size="sm" />
            {t('automation.notes.addSticky')}
          </Button>
        )}
      </div>
    </PanelFrame>
  );
}

function StickyEditor({ note, definition, readOnly, onSave, onDelete }: { note: StickyNote; definition: Definition; readOnly: boolean; onSave: (note: StickyNote) => void; onDelete: () => void }) {
  const { t } = useApp();
  const [text, setText] = useState(note.text);
  return (
    <div className={`flex flex-col gap-2 rounded-md border border-border p-2 ${STICKY_FILL[note.color ?? 'yellow']}`} data-testid="sticky-note-editor" data-note={note.id}>
      <Textarea
        rows={3}
        aria-label={t('automation.notes.stickyText')}
        value={text}
        readOnly={readOnly}
        onChange={(e) => setText(e.target.value)}
        onBlur={() => (text.trim() !== '' && text !== note.text ? onSave({ ...note, text }) : undefined)}
        data-testid="sticky-note-text"
      />
      <div className="flex items-center gap-2">
        <Select value={note.nearStepId ?? NOWHERE} disabled={readOnly} onValueChange={(v) => onSave({ ...note, text, nearStepId: v === NOWHERE ? null : v })}>
          <SelectTrigger className="min-w-0 flex-1" aria-label={t('automation.notes.beside')} data-testid="sticky-note-step">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={NOWHERE}>{t('automation.notes.besideNothing')}</SelectItem>
            {definition.steps.map((s) => (
              <SelectItem key={s.id} value={s.id}>
                {t('automation.notes.besideStep', { step: s.name || t(kindWords(s)) })}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        {readOnly ? null : (
          <Button size="icon-sm" variant="ghost" aria-label={t('automation.notes.deleteSticky')} onClick={onDelete} data-testid="sticky-note-delete">
            <Icon icon={Trash2} size="sm" />
          </Button>
        )}
      </div>
    </div>
  );
}
