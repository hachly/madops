// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, EmptyState, Notice, Skeleton } from '@mados/ui';
import type { LucideIcon } from 'lucide-react';
import { useCallback, type ReactNode } from 'react';
import { useApi, useToolQuery, type Query } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { errorOf } from '../shared/act.tsx';
import type { ListedContact } from '../shared/contact-page.ts';
import { useToast } from '../shell/toasts.tsx';

export interface Money {
  amountMicros: number;
  currency: string;
}

export { errorOf };

export function useCurrency(): string {
  const wallet = useToolQuery('wallet.get', {});
  return wallet.data?.subAccountWallet?.available.currency ?? wallet.data?.account?.balance.currency ?? 'USD';
}

export function useMoney(): (money: Money | null | undefined) => string {
  const { format } = useApp();
  return useCallback((money) => (money ? format.micros(money.amountMicros, money.currency) : '—'), [format]);
}

export function useLocalDate(): (day: string | null | undefined) => string {
  const { format } = useApp();
  return useCallback((day) => (day ? format.date(new Date(`${day}T12:00:00`)) : '—'), [format]);
}

export function todayIn(timeZone: string, plusDays = 0): string {
  const at = new Date(Date.now() + plusDays * 86_400_000);
  return new Intl.DateTimeFormat('en-CA', { timeZone, year: 'numeric', month: '2-digit', day: '2-digit' }).format(at);
}

export function LoadingRows({ testId }: { testId?: string | undefined }) {
  return (
    <div className="flex flex-col gap-2" aria-busy="true" data-testid={testId ? `${testId}-loading` : undefined}>
      <Skeleton className="h-row w-full" />
      <Skeleton className="h-row w-full" />
      <Skeleton className="h-row w-full" />
    </div>
  );
}

export function ReadState<T>({ query, empty, icon, emptyTitle, emptyDescription, emptyAction, children, testId }: {
  query: Query<T>;
  empty: (data: T) => boolean;
  icon: LucideIcon;
  emptyTitle: string;
  emptyDescription?: string;
  emptyAction?: ReactNode;
  children: (data: T) => ReactNode;
  testId?: string;
}) {
  const { t } = useApp();
  if (query.error && query.data === undefined)
    return (
      <Notice
        tone="danger"
        title={t('money.readError')}
        description={query.error.message}
        action={
          <Button size="sm" onClick={() => void query.refresh()}>
            {t('records.retry')}
          </Button>
        }
      />
    );
  if (query.data === undefined) return <LoadingRows testId={testId} />;
  if (empty(query.data)) return <EmptyState icon={icon} title={emptyTitle} {...(emptyDescription ? { description: emptyDescription } : {})} {...(emptyAction ? { action: emptyAction } : {})} data-testid={testId ? `${testId}-empty` : undefined} />;
  return <>{children(query.data)}</>;
}

export const contactName = (c: Pick<ToolOutput<'contacts.get'>, 'firstName' | 'lastName' | 'email' | 'phone'>): string => [c.firstName, c.lastName].filter(Boolean).join(' ') || c.email || c.phone || '';

export function ContactLabel({ id, row, loading }: { id: string | null; row: ListedContact | undefined; loading: boolean }) {
  const { t, format } = useApp();
  const erasure = useToolQuery('contacts.erasures.get', id && !row && !loading ? { id } : null);
  if (!id) return <span className="text-text-muted">—</span>;
  if (!row && (loading || (erasure.data === undefined && erasure.error === null))) return <Skeleton className="h-4 w-24" />;
  if (!row && erasure.data) return <span className="text-text-muted" title={t('money.contactErasedOn', { date: format.date(new Date(erasure.data.erasedAt)) })}>{t('privacy.erasure.gone')}</span>;
  if (!row) return <span className="text-text-muted">{t('money.contactHidden')}</span>;
  return <span>{contactName(row) || t('shared.record.unnamed')}</span>;
}

export function ContactName({ id }: { id: string | null }) {
  const found = useToolQuery('contacts.get', id ? { id } : null);
  return <ContactLabel id={id} row={found.error ? undefined : found.data} loading={!found.error && !found.data} />;
}

export { useAct, useIntent, type ActOptions } from '../shared/act.tsx';

type Change = (api: ReturnType<typeof useApi>) => Promise<unknown>;

export function useActTogether() {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  return useCallback(
    async (changes: readonly Change[], options: { done: string; undo: readonly Change[]; refresh: readonly string[] }): Promise<boolean> => {
      const putBack = async () => {
        for (const change of options.undo) await change(api);
        api.cache.invalidate(...options.refresh);
      };
      try {
        for (const change of changes) await change(api);
      } catch (caught) {
        await putBack().catch(() => undefined);
        toast({ message: errorOf(caught).message, tone: 'danger' });
        return false;
      }
      api.cache.invalidate(...options.refresh);
      toast({
        message: options.done,
        actionLabel: t('records.undo'),
        onAction: () => void putBack().then(() => toast({ message: t('records.undone') }), (caught: unknown) => toast({ message: errorOf(caught).message, tone: 'danger' })),
      });
      return true;
    },
    [api, t, toast],
  );
}

export interface DocumentBlock {
  type: string;
  props?: Record<string, unknown>;
  children?: DocumentBlock[];
}

const isBlock = (x: unknown): x is DocumentBlock =>
  typeof x === 'object' &&
  x !== null &&
  'type' in x &&
  typeof x.type === 'string' &&
  (!('props' in x) || x.props === undefined || (typeof x.props === 'object' && x.props !== null && !Array.isArray(x.props))) &&
  (!('children' in x) || x.children === undefined || (Array.isArray(x.children) && x.children.every(isBlock)));

export const blocksIn = (body: unknown): DocumentBlock[] => (Array.isArray(body) ? body.filter(isBlock) : []);

export async function fileToBase64(file: Blob): Promise<string> {
  const bytes = new Uint8Array(await file.arrayBuffer());
  let binary = '';
  const CHUNK = 0x8000;
  for (let i = 0; i < bytes.length; i += CHUNK) binary += String.fromCharCode(...bytes.subarray(i, i + CHUNK));
  return btoa(binary);
}

export function base64ToBlob(base64: string, type: string): Blob {
  const binary = atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  return new Blob([bytes], { type });
}

export function saveBlob(blob: Blob, name: string): void {
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 1_000);
}
