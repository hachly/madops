// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Menu, MenuContent, MenuGroup, MenuItem, MenuLabel, MenuTrigger, Mono, Notice } from '@mados/ui';
import { Braces } from 'lucide-react';
import { createContext, useCallback, useContext, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';

export type MergeFieldsFor = 'message' | 'email';

const GROUPS = ['contact', 'custom-field', 'custom-value', 'sender'] as const;

export const mergeFieldText = (name: string): string => `{{${name}}}`;

export function withMergeField(text: string, field: string): string {
  return text === '' || /\s$/.test(text) ? `${text}${field}` : `${text} ${field}`;
}

export function withMergeFieldAt(text: string, field: string, box: HTMLInputElement | HTMLTextAreaElement | null): { text: string; caret: number } {
  const start = box !== null && box.value === text ? box.selectionStart : null;
  if (box === null || start === null) return { text: `${text}${field}`, caret: text.length + field.length };
  const end = Math.max(start, box.selectionEnd ?? start);
  return { text: `${text.slice(0, start)}${field}${text.slice(end)}`, caret: start + field.length };
}

export function textBox(id: string): HTMLInputElement | HTMLTextAreaElement | null {
  const box = document.getElementById(id);
  return box instanceof HTMLInputElement || box instanceof HTMLTextAreaElement ? box : null;
}

export function caretAfter(box: HTMLInputElement | HTMLTextAreaElement | null, caret: number): void {
  if (box === null) return;
  window.requestAnimationFrame(() => {
    box.focus();
    box.setSelectionRange(caret, caret);
  });
}

export interface MergeFieldGroup {
  id: string;
  label: string;
  fields: readonly { name: string; label: string }[];
}

const ExtraMergeFields = createContext<readonly MergeFieldGroup[]>([]);
export const MergeFieldsExtra = ExtraMergeFields.Provider;

export function MergeFieldPicker({ for: kind = 'message', onPick, disabled = false, compact = false }: { for?: MergeFieldsFor; onPick: (text: string) => void; disabled?: boolean; compact?: boolean }) {
  const { t } = useApp();
  const list = useToolQuery('merge-fields.list', { for: kind });
  const fields = list.data?.fields ?? [];
  const extra = useContext(ExtraMergeFields).filter((group) => group.fields.length > 0);
  return (
    <Menu modal={false}>
      <MenuTrigger asChild>
        {compact ? (
          <Button size="icon-sm" variant="ghost" disabled={disabled} aria-label={t('shared.mergeFields.insert')} title={t('shared.mergeFields.insert')} data-testid="merge-fields-open">
            <Icon icon={Braces} size="sm" />
          </Button>
        ) : (
          <Button size="sm" variant="ghost" disabled={disabled} className="self-start pointer-coarse:h-control" data-testid="merge-fields-open">
            <Icon icon={Braces} size="sm" />
            {t('shared.mergeFields.insert')}
          </Button>
        )}
      </MenuTrigger>
      <MenuContent align="start" className="max-h-80 w-80 overflow-y-auto" onCloseAutoFocus={(e) => e.preventDefault()}>
        {list.error ? <p className="p-2 text-small text-danger">{list.error.message}</p> : null}
        {extra.map((group) => (
          <MenuGroup key={group.id}>
            <MenuLabel>{group.label}</MenuLabel>
            {group.fields.map((field) => (
              <MenuItem key={field.name} className="flex flex-col items-start gap-0.5" onSelect={() => onPick(mergeFieldText(field.name))} data-testid="merge-field-option">
                <span className="text-body-medium">{field.label}</span>
                <Mono className="text-mono-meta text-text-muted">{mergeFieldText(field.name)}</Mono>
              </MenuItem>
            ))}
          </MenuGroup>
        ))}
        {GROUPS.map((group) => {
          const shown = fields.filter((f) => f.group === group);
          if (shown.length === 0) return null;
          return (
            <MenuGroup key={group}>
              <MenuLabel>{t(`shared.mergeFields.group.${group}` as MessageKey)}</MenuLabel>
              {shown.map((field) => (
                <MenuItem key={field.name} className="flex flex-col items-start gap-0.5" onSelect={() => onPick(mergeFieldText(field.name))} data-testid="merge-field-option">
                  <span className="text-body-medium">{field.label}</span>
                  <Mono className="text-mono-meta text-text-muted">{mergeFieldText(field.name)}</Mono>
                </MenuItem>
              ))}
            </MenuGroup>
          );
        })}
      </MenuContent>
    </Menu>
  );
}

export interface MergeCheckInput {
  texts?: readonly string[];
  emailTemplateId?: string;
  for?: MergeFieldsFor;
}

export interface MergeCheck {
  unknown: readonly string[] | null;
  held: boolean;
  stops: (input: MergeCheckInput) => Promise<boolean>;
  clear: () => void;
}

export function useMergeCheck(): MergeCheck {
  const api = useApi();
  const [unknown, setUnknown] = useState<readonly string[] | null>(null);
  const [held, setHeld] = useState(false);
  const stops = useCallback(
    async (input: MergeCheckInput) => {
      const texts = (input.texts ?? []).filter((text) => text.includes('{{'));
      if (texts.length === 0 && input.emailTemplateId === undefined) {
        setUnknown(null);
        return false;
      }
      try {
        const found = await api.call('merge-fields.check', {
          ...(texts.length ? { texts } : {}),
          ...(input.emailTemplateId === undefined ? {} : { emailTemplateId: input.emailTemplateId }),
          for: input.for ?? 'message',
        });
        setUnknown(found.unknown.length ? found.unknown : null);
        setHeld(found.held.length > 0);
        return found.unknown.length > 0;
      } catch {
        setUnknown(null);
        return false;
      }
    },
    [api],
  );
  const clear = useCallback(() => setUnknown(null), []);
  return { unknown, held, stops, clear };
}

export function SavedWithUnknownFields({ fields, held, onDismiss, className }: { fields: readonly string[]; held: boolean; onDismiss: () => void; className?: string }) {
  const { t } = useApp();
  return (
    <Notice
      tone="warning"
      className={className}
      data-testid="merge-fields-warning"
      title={t('shared.mergeFields.saved', { fields: fields.map(mergeFieldText).join(', ') })}
      description={t(held ? 'shared.mergeFields.unknownWhy' : 'shared.mergeFields.unknownFallback')}
      action={
        <Button size="sm" variant="ghost" onClick={onDismiss} data-testid="merge-fields-dismiss">
          {t('shared.mergeFields.dismiss')}
        </Button>
      }
    />
  );
}

export function UnknownMergeFields({ fields, held, byHand = false, goAhead, onGoAhead, onBack }: { fields: readonly string[]; held: boolean; byHand?: boolean; goAhead: string; onGoAhead: (() => void) | null; onBack: () => void }) {
  const { t } = useApp();
  return (
    <Notice
      tone="warning"
      data-testid="merge-fields-warning"
      title={t('shared.mergeFields.unknown', { fields: fields.map(mergeFieldText).join(', ') })}
      description={t(!held ? 'shared.mergeFields.unknownFallback' : byHand ? 'shared.mergeFields.unknownNotSent' : 'shared.mergeFields.unknownWhy')}
      action={
        <div className="flex gap-2">
          <Button size="sm" variant="ghost" onClick={onBack} data-testid="merge-fields-back">
            {t('shared.mergeFields.back')}
          </Button>
          {onGoAhead ? (
            <Button size="sm" variant="secondary" onClick={onGoAhead} data-testid="merge-fields-go-ahead">
              {goAhead}
            </Button>
          ) : null}
        </div>
      }
    />
  );
}
