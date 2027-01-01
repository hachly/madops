// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { displayPhone } from '@mados/shared/phone';
import { Button, cn, Icon, Mono } from '@mados/ui';
import { GitMerge, X } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useAllowed } from '../api/boot.ts';
import { useApp } from '../app-context.tsx';
import { useChange } from '../records/page/side-cards.tsx';
import { useKeyboard } from '../shell/keyboard.ts';
import { SamePersonDialog } from './same-person.tsx';

const TOOLS = ['contacts.merge.apply', 'contacts.duplicates.dismiss'] as const;

export function MaybeSame({ contactId, conversationId, onMerged, className }: { contactId: string; conversationId?: string; onMerged?: (keptId: string) => void; className?: string }) {
  const { t } = useApp();
  const api = useApi();
  const change = useChange();
  const { allowed } = useAllowed(TOOLS);
  const { open: typing } = useKeyboard();
  const [comparing, setComparing] = useState<string | null>(null);
  const found = useToolQuery('contacts.duplicates.maybe', allowed?.has('contacts.merge.apply') ? { contactId, ...(conversationId ? { conversationId } : {}) } : null).data?.maybe;
  if (comparing) return <SamePersonDialog contactId={contactId} otherId={comparing} subAccountId={api.subAccountId} onClose={() => setComparing(null)} {...(onMerged ? { onMerged } : {})} />;
  if (!found || typing) return null;
  const dismiss = () =>
    void change({
      tool: 'contacts.duplicates.dismiss',
      input: { contactIds: [contactId, found.contactId] },
      done: t('crm.duplicates.dismissed'),
      after: () => api.cache.invalidate('contacts.duplicates.maybe', 'contacts.duplicates.list'),
    });
  return (
    <div className={cn('flex flex-wrap items-center gap-x-2 text-small text-text-secondary', className)} data-testid="maybe-same" data-field={found.field}>
      <span className="flex min-w-40 flex-1 items-center gap-2">
        <Icon icon={GitMerge} size="xs" className="shrink-0 text-text-accent" />
        <span>
          {t('crm.maybeSame.is', { name: found.name })}{' '}
          {found.field === 'email' || found.field === 'phone' ? <Mono className="whitespace-nowrap text-mono-meta text-text-muted" dir="ltr">{found.field === 'phone' ? displayPhone(found.value) : found.value}</Mono> : null}
        </span>
      </span>
      <span className="flex shrink-0 items-center">
        <Button size="sm" variant="ghost" className="text-text-accent" onClick={() => setComparing(found.contactId)} data-testid="maybe-same-open">
          {t('crm.maybeSame.compare')}
        </Button>
        {allowed?.has('contacts.duplicates.dismiss') ? (
          <Button size="icon-sm" variant="ghost" aria-label={t('crm.duplicates.dismiss')} onClick={dismiss} data-testid="maybe-same-dismiss">
            <Icon icon={X} size="sm" />
          </Button>
        ) : null}
      </span>
    </div>
  );
}
