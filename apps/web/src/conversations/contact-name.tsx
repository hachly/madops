// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Skeleton, cn } from '@mados/ui';
import { useApi } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { contactKind } from '../records/kinds.ts';
import { RecordAvatar } from '../shared/contact-avatar.tsx';
import { useShownContact, type ListedContact } from '../shared/contact-page.ts';
import type { Author } from './types.ts';

export function ContactName({ contactId, className }: { contactId: string; className?: string }) {
  const contact = useShownContact(contactId);
  return <ContactLabel row={contact.data} loading={contact.loading} className={className} />;
}

export function networkUserKey(row: Readonly<Record<string, unknown>> | undefined): MessageKey | null {
  const handles = Array.isArray(row?.['handles']) ? (row['handles'] as { channel?: unknown }[]) : [];
  if (handles.some((h) => h.channel === 'instagram')) return 'conversations.contact.instagramUser';
  if (handles.some((h) => h.channel === 'facebook')) return 'conversations.contact.messengerUser';
  if (handles.some((h) => h.channel === 'live-chat')) return 'conversations.contact.chatVisitor';
  return null;
}

export function useContactLabel(): (row: ListedContact | undefined) => string {
  const { t } = useApp();
  return (row) => {
    const name = row ? contactKind.name(row) : '';
    if (name) return name;
    const network = networkUserKey(row);
    return network === null ? t('records.unnamed') : t(network);
  };
}

export function ContactLabel({ row, loading, className }: { row: ListedContact | undefined; loading: boolean; className?: string | undefined }) {
  const label = useContactLabel();
  if (loading) {
    return (
      <span className={cn('inline-flex h-lh items-center', className)}>
        <Skeleton className="w-24 max-w-full" />
      </span>
    );
  }
  return <span className={className}>{label(row)}</span>;
}

export function useSender(): (sent: { author?: Author | null; byAi?: boolean; aiAgentName?: string | null }) => { own: boolean; name: string | null } {
  const { t } = useApp();
  const { session } = useApi();
  return ({ author, byAi, aiAgentName }) => {
    if (author?.kind === 'user') return { own: author.id === session.userId, name: author.name ?? null };
    if (byAi) return { own: false, name: aiAgentName ?? t('conversations.message.aiAgent') };
    return { own: false, name: author?.kind.startsWith('workflow') ? t('conversations.message.workflow') : null };
  };
}

export function ContactAvatar({ contactId, size }: { contactId: string; size: 30 | 32 }) {
  const contact = useShownContact(contactId);
  return <ContactPhoto row={contact.data} size={size} />;
}

export function ContactPhoto({ row, size }: { row: ListedContact | undefined; size: 30 | 32 }) {
  const name = row ? contactKind.name(row) : '';
  return <RecordAvatar row={row} name={name || '?'} size={size} />;
}
