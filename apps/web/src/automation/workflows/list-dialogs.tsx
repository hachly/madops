// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, FieldRow, Icon, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { CreateFooter } from '../../shared/create-dialog.tsx';
import { Bell, CalendarCheck, CreditCard, type LucideIcon, Megaphone, MessageSquareReply, PhoneMissed, Star, Workflow as WorkflowIcon } from 'lucide-react';
import { useState } from 'react';
import { useApi, useScopedApi, useSession, useToolQuery } from '../../api/api-context.tsx';
import { ToolCallError } from '../../api/tools.ts';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { TemplateLibrary as TemplateLibrary_ } from '../../shared/templates/template-library.tsx';

export type Recipe = ToolOutput<'workflows.recipes.list'>['recipes'][number];
type FolderRow = ToolOutput<'workflows.list'>['folders'][number];

export function NameDialog({
  open,
  title,
  label,
  initial,
  submit,
  onClose,
  onDone,
  testId,
}: {
  open: boolean;
  title: string;
  label: string;
  initial: string;
  submit: string;
  onClose: () => void;
  onDone: (name: string) => Promise<ToolCallError | null>;
  testId: string;
}) {
  const { t } = useApp();
  const [name, setName] = useState(initial);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [seen, setSeen] = useState(open);
  if (open !== seen) {
    setSeen(open);
    if (open) {
      setName(initial);
      setError(null);
    }
  }
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={title} closeLabel={t('shell.close')} data-testid={testId}>
        <form
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            if (!name.trim()) return;
            setBusy(true);
            void onDone(name.trim()).then((refused) => {
              setBusy(false);
              setError(refused);
              if (!refused) onClose();
            });
          }}
        >
          {error && !error.fieldMessage('name') ? <Notice tone="danger" title={t('automation.list.refused')} description={error.message} /> : null}
          <FieldRow label={label} htmlFor={`${testId}-name`} error={error?.fieldMessage('name') ?? null}>
            <Input id={`${testId}-name`} autoFocus value={name} onChange={(e) => setName(e.target.value)} />
          </FieldRow>
          <CreateFooter onCancel={onClose} action={submit} disabled={!name.trim()} busy={busy} testId={`${testId}-submit`} />
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function MoveDialog({ names, folders, moving, onClose, onMove }: { names: string[] | null; folders: FolderRow[]; moving?: FolderRow | null; onClose: () => void; onMove: (folderId: string | null) => Promise<void> }) {
  const { t, format } = useApp();
  const [folderId, setFolderId] = useState('top');
  const [busy, setBusy] = useState(false);
  const title = names?.length === 1 ? t('automation.list.moveTitle', { name: names[0] ?? '' }) : t('automation.list.moveTitleMany', { count: format.number(names?.length ?? 0) });
  return (
    <Dialog open={names !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={title} closeLabel={t('shell.close')} data-testid="move-dialog">
        <div className="flex flex-col gap-4">
          <FieldRow label={t('automation.list.folder')} htmlFor="move-folder">
            <Select value={folderId} onValueChange={setFolderId}>
              <SelectTrigger id="move-folder">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="top">{t('automation.list.topLevel')}</SelectItem>
                {folders.filter((f) => !moving || !moving.path.every((name, i) => f.path[i] === name)).map((f) => (
                  <SelectItem key={f.id} value={f.id}>
                    {f.path.join(' / ')}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
          <div className="flex justify-end gap-2">
            <Button variant="secondary" size="lg" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button
              variant="primary"
              size="lg"
              disabled={busy}
              onClick={() => {
                setBusy(true);
                void onMove(folderId === 'top' ? null : folderId).finally(() => setBusy(false));
              }}
              data-testid="move-submit"
            >
              {t('automation.list.move')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

const INFORMATIONAL = 'informational:';

export function categoryOf(type: string): string {
  return type.startsWith(INFORMATIONAL) ? type.slice(INFORMATIONAL.length) : type;
}

const CATEGORIES: Record<string, { words: MessageKey; icon: LucideIcon }> = {
  'missed-calls': { words: 'automation.list.category.missed-calls', icon: PhoneMissed },
  'follow-up': { words: 'automation.list.category.follow-up', icon: MessageSquareReply },
  appointments: { words: 'automation.list.category.appointments', icon: CalendarCheck },
  reviews: { words: 'automation.list.category.reviews', icon: Star },
  payments: { words: 'automation.list.category.payments', icon: CreditCard },
  alerts: { words: 'automation.list.category.alerts', icon: Bell },
  marketing: { words: 'automation.list.category.marketing', icon: Megaphone },
};

export const PURPOSE_CATEGORIES: readonly string[] = Object.keys(CATEGORIES).filter((c) => c !== 'marketing');

export function categoryName(category: string, t: ReturnType<typeof useApp>['t']): string {
  const known = CATEGORIES[category];
  return known ? t(known.words) : category.replace(/-/g, ' ');
}

export function TemplateLibrary({ open, onClose, onDone }: { open: boolean; onClose: () => void; onDone: (name: string, recipe: Recipe) => Promise<ToolCallError | null> }) {
  const { t } = useApp();
  const recipes = useToolQuery('workflows.recipes.list', open ? {} : null);
  const [recipe, setRecipe] = useState<Recipe | null>(null);
  return (
    <>
      <TemplateLibrary_
        open={open && recipe === null}
        onClose={onClose}
        type="workflow"
        title={t('automation.list.templates.title')}
        testPrefix="workflow-template"
        art={(card) => {
          const kind = card.category === null ? '' : categoryOf(card.category);
          return (
            <span className="flex aspect-video w-full flex-col items-start justify-end gap-2 bg-avatar-3-bg p-4 text-start text-avatar-3-text">
              <Icon icon={CATEGORIES[kind]?.icon ?? WorkflowIcon} size="md" />
              <span className="truncate text-caption-medium">{categoryName(kind, t)}</span>
            </span>
          );
        }}
        onChoose={(card) => setRecipe(recipes.data?.recipes.find((r) => r.id === card.id) ?? null)}
      />
      <NameDialog
        open={open && recipe !== null}
        title={recipe?.name ?? t('automation.list.templates.title')}
        {...(recipe ? { description: recipe.description } : {})}
        label={t('automation.list.name')}
        initial={recipe?.name ?? ''}
        submit={t('automation.list.createSubmit')}
        onClose={() => setRecipe(null)}
        onDone={async (name) => {
          if (!recipe) return null;
          const refused = await onDone(name, recipe);
          if (!refused) {
            setRecipe(null);
            onClose();
          }
          return refused;
        }}
        testId="create-workflow-dialog"
      />
    </>
  );
}

export function ImportDialog({ open, onClose, onDone }: { open: boolean; onClose: () => void; onDone: (file: string, name: string) => Promise<ToolCallError | null> }) {
  const { t } = useApp();
  const [file, setFile] = useState<{ name: string; text: string } | null>(null);
  const [name, setName] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [seen, setSeen] = useState(open);
  if (open !== seen) {
    setSeen(open);
    if (open) {
      setFile(null);
      setName('');
      setError(null);
    }
  }
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('automation.list.importTitle')} closeLabel={t('shell.close')} data-testid="import-dialog">
        <form
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            if (!file) return;
            setBusy(true);
            void onDone(file.text, name.trim()).then((refused) => {
              setBusy(false);
              setError(refused);
              if (!refused) onClose();
            });
          }}
        >
          {error ? <Notice tone="danger" title={t('automation.list.refused')} description={error.message} /> : null}
          <FieldRow label={t('automation.list.importFile')} htmlFor="import-file">
            <Input
              id="import-file"
              type="file"
              accept=".json,application/json"
              onChange={(e) => {
                const chosen = e.target.files?.[0];
                if (!chosen) return setFile(null);
                void chosen.text().then((text) => setFile({ name: chosen.name, text }));
              }}
              data-testid="import-file"
            />
          </FieldRow>
          <FieldRow label={t('automation.list.importName')} htmlFor="import-name">
            <Input id="import-name" value={name} placeholder={t('automation.list.importNameHint')} onChange={(e) => setName(e.target.value)} />
          </FieldRow>
          <CreateFooter onCancel={onClose} action={t('automation.list.importSubmit')} disabled={!file} busy={busy} testId="import-submit" />
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function CopyToDialog({ workflow, onClose, onCopied }: { workflow: { id: string; name: string } | null; onClose: () => void; onCopied: (name: string, subAccountId: string) => void }) {
  const { t } = useApp();
  const api = useApi();
  const { session } = useSession();
  const account = useScopedApi(api.session, null);
  const places = session?.subAccounts ?? [];
  const [to, setTo] = useState(api.subAccountId);
  const [name, setName] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [seen, setSeen] = useState(workflow?.id ?? null);
  if ((workflow?.id ?? null) !== seen) {
    setSeen(workflow?.id ?? null);
    setTo(api.subAccountId);
    setName('');
    setError(null);
  }
  const copy = async () => {
    if (!workflow || !to) return;
    setBusy(true);
    setError(null);
    try {
      const named = name.trim() ? { name: name.trim() } : {};
      const { data } = to === api.subAccountId ? await api.change('workflows.copy', { id: workflow.id, ...named }) : await account.change('workflows.copy', { id: workflow.id, toSubAccountId: to, ...named });
      api.cache.invalidate('workflows.list');
      onCopied(data.name, to);
      onClose();
    } catch (caught) {
      setError(caught instanceof ToolCallError ? caught : new ToolCallError({ code: 'internal', message: String(caught) }));
    }
    setBusy(false);
  };
  return (
    <Dialog open={workflow !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('automation.list.copyToTitle', { name: workflow?.name ?? '' })} closeLabel={t('shell.close')} data-testid="copy-to-dialog">
        <form
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            void copy();
          }}
        >
          {error ? <Notice tone="danger" title={t('automation.list.refused')} description={error.message} /> : null}
          <FieldRow label={t('automation.list.copyToPlace')} htmlFor="copy-to-place">
            <Select value={to} onValueChange={setTo}>
              <SelectTrigger id="copy-to-place" data-testid="copy-to-place">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {places.map((p) => (
                  <SelectItem key={p.id} value={p.id}>
                    {p.id === api.subAccountId ? t('automation.list.copyToHere', { name: p.name }) : p.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
          <FieldRow label={t('automation.list.name')} htmlFor="copy-to-name">
            <Input id="copy-to-name" value={name} placeholder={t('automation.list.copyToNameHint', { name: workflow?.name ?? '' })} onChange={(e) => setName(e.target.value)} />
          </FieldRow>
          <div className="flex justify-end gap-2">
            <Button variant="secondary" size="lg" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" size="lg" type="submit" disabled={busy || !to} data-testid="copy-to-submit">
              {t('automation.list.copyToSubmit')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
