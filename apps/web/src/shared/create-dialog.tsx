// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, ChoiceCards, type ChoiceCardOption } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { PencilLine, Sparkles } from 'lucide-react';
import type { ReactNode } from 'react';
import { useApp } from '../app-context.tsx';
import { CopyValue } from '../settings/section.tsx';

export type CreateWay = 'manual' | 'ai';

export const mcpAddress = (): string => `${window.location.origin}/mcp`;

export function CreateWays({ value, onValueChange, subAccountId }: { value: CreateWay | null; onValueChange: (way: CreateWay) => void; subAccountId: string }) {
  const { t } = useApp();
  const options: ChoiceCardOption[] = [
    { value: 'manual', icon: PencilLine, title: t('create.way.manual') },
    { value: 'ai', icon: Sparkles, title: t('create.way.ai') },
  ];
  return (
    <div className="flex flex-col gap-4">
      <ChoiceCards label={t('create.way.label')} options={options} value={value} onValueChange={(v) => onValueChange(v as CreateWay)} className="lg:grid-cols-2" data-testid="create-ways" />
      <OwnAssistantLine subAccountId={subAccountId} />
    </div>
  );
}

export function OwnAssistantLine({ subAccountId }: { subAccountId: string }) {
  const { t } = useApp();
  return (
    <div className="flex flex-col gap-1 border-t border-border pt-3 text-small text-text-muted" data-testid="create-own-assistant">
      <p>{t('create.ownAssistant')}</p>
      <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1">
        <CopyValue value={mcpAddress()} copyLabel={t('create.ownAssistant.copy')} copiedLabel={t('create.ownAssistant.copied')} className="min-w-0" data-testid="create-mcp-address" />
        <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: 'connected-assistants' }} className="text-small text-text-accent hover:underline" data-testid="create-own-assistant-link">
          {t('create.ownAssistant.manage')}
        </Link>
      </div>
    </div>
  );
}

export function CreateFooter({ onBack, onCancel, action, disabled, busy, testId, onAction, secondary, start, noCancel }: { onBack?: (() => void) | undefined; onCancel: () => void; action: string; disabled?: boolean; busy?: boolean; testId?: string; onAction?: () => void; secondary?: ReactNode; start?: ReactNode; noCancel?: boolean }) {
  const { t } = useApp();
  return (
    <div className="sticky -bottom-6 z-10 -mx-6 -mb-6 flex items-center gap-2 border-t border-border bg-surface px-6 py-4 max-sm:-bottom-4 max-sm:-mx-4 max-sm:-mb-4 max-sm:px-4" data-slot="create-footer">
      {onBack ? (
        <Button variant="ghost" onClick={onBack} data-testid="create-back">
          {t('create.back')}
        </Button>
      ) : (start ?? null)}
      <span className="flex-1" />
      {onBack || noCancel === true ? null : (
        <Button variant="ghost" onClick={onCancel} data-testid="create-cancel">
          {t('records.cancel')}
        </Button>
      )}
      {secondary}
      <Button variant="primary" type={onAction ? 'button' : 'submit'} onClick={onAction} disabled={disabled === true || busy === true} data-testid={testId}>
        {action}
      </Button>
    </div>
  );
}
