// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, EmptyState, Icon, Menu, MenuContent, MenuItem, MenuTrigger, Notice, cn } from '@mados/ui';
import { Link, useNavigate } from '@tanstack/react-router';
import { ArrowLeft, ChevronLeft, ChevronRight, MoreHorizontal, Trash2, UserX } from 'lucide-react';
import { Suspense, useEffect, useState, type ReactNode } from 'react';
import { useApi, useSession } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { InTheWayDialog, inTheWay } from '../../shared/in-the-way.tsx';
import { mayShow, useMay } from '../../shared/may.tsx';
import { recordSideParts } from '../../areas/index.ts';
import { ContactConversation } from '../../conversations/contact-conversation.tsx';
import { ContactProfiles } from '../../conversations/social-profile.tsx';
import { ContactGlance } from '../../crm/record-cards.tsx';
import { contactKind, kindWord } from '../kinds.ts';
import { readListSteps } from '../list-steps.ts';
import { touchRecentRecord } from '../recent.ts';
import type { RecordKindConfig, RecordRow } from '../types.ts';
import { choiceText, isEmpty, Value } from '../values.tsx';
import { contactPanels, contactTabs, useContactMay } from './contact-parts.tsx';
import { ConversationLinksCard } from './conversation-links.tsx';
import { DetailsColumn, useRecordEditing, type DetailsColumnProps, type RecordEditing } from './details.tsx';
import { RelatedCard } from './links.tsx';
import { RecordRail } from './rail.tsx';
import { FilesCard } from './files-card.tsx';
import { useNamedChange } from './side-cards.tsx';
import { Timeline } from './timeline.tsx';

export interface RecordPageSlots {
  headerExtra?: (row: RecordRow) => ReactNode;
  headerActions?: (row: RecordRow) => ReactNode;
  menuItems?: (row: RecordRow) => ReactNode;
  main?: (row: RecordRow) => ReactNode;
  wide?: (row: RecordRow) => ReactNode;
  side?: (row: RecordRow) => ReactNode;
}

export interface RecordPageProps extends RecordPageSlots {
  kind: RecordKindConfig;
  subAccountId: string;
  recordId: string;
}

function Meta({ kind, row, extra }: { kind: RecordKindConfig; row: RecordRow; extra: ReactNode }) {
  const { t } = useApp();
  const type = typeof row['type'] === 'string' ? kind.standardFields.find((f) => f.key === 'type') : undefined;
  return (
    <div className="flex min-w-0 flex-col gap-0.5 text-small text-text-secondary">
      {kind.headerFields.map((key) => {
        const field = kind.standardFields.find((f) => f.key === key);
        if (!field || isEmpty(row[key])) return null;
        return (
          <span key={key} className="min-w-0 truncate" data-testid={`header-${key}`}>
            <Value of={{ source: 'standard', field }} row={row} />
          </span>
        );
      })}
      {type || extra ? (
        <span className="flex flex-wrap items-center gap-x-2 gap-y-1 pt-0.5 empty:hidden">
          {type ? <Badge tone="accent">{choiceText(t, type.options?.find((o) => o.value === row['type'])?.label ?? kind.words.one)}</Badge> : null}
          {extra}
        </span>
      ) : null}
    </div>
  );
}

function ColumnTop({ kind, subAccountId, recordId }: { kind: RecordKindConfig; subAccountId: string; recordId?: string }) {
  const { t } = useApp();
  return (
    <div className="flex h-12 shrink-0 items-center gap-1 border-b border-border px-2">
      <Button asChild variant="ghost" size="icon-sm" className={kind.kind === 'contact' ? 'pointer-coarse:relative tap-area' : undefined} aria-label={t('records.page.backTo', { records: kindWord(t, kind, 'many') })}>
        <Link to="/s/$subAccountId/$module" params={{ subAccountId, module: kind.module }} data-testid="record-back">
          <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
        </Link>
      </Button>
      <span className="min-w-0 flex-1 truncate text-heading text-text">{kindWord(t, kind, 'details')}</span>
      {recordId ? <Steps kind={kind} subAccountId={subAccountId} recordId={recordId} /> : null}
    </div>
  );
}

function Steps({ kind, subAccountId, recordId }: { kind: RecordKindConfig; subAccountId: string; recordId: string }) {
  const { t, format } = useApp();
  const steps = readListSteps(kind.kind);
  const at = steps ? steps.ids.indexOf(recordId) : -1;
  if (!steps || at < 0) return null;
  const before = steps.ids[at - 1];
  const after = steps.ids[at + 1];
  const go = (id: string | undefined, label: string, icon: typeof ChevronLeft) =>
    id ? (
      <Button asChild variant="ghost" size="icon-sm" aria-label={label}>
        <Link to={kind.route} params={{ subAccountId, recordId: id }} data-testid={icon === ChevronLeft ? 'record-previous' : 'record-next'}>
          <Icon icon={icon} size="sm" className="rtl:-scale-x-100" />
        </Link>
      </Button>
    ) : (
      <Button variant="ghost" size="icon-sm" aria-label={label} disabled>
        <Icon icon={icon} size="sm" className="rtl:-scale-x-100" />
      </Button>
    );
  return (
    <div className="flex shrink-0 items-center gap-0.5" data-testid="record-steps">
      <span className="px-1 font-mono text-mono text-text-secondary">{t('records.page.steps', { at: format.number(steps.offset + at + 1), total: format.number(steps.total) })}</span>
      {go(before, t('records.page.previous'), ChevronLeft)}
      {go(after, t('records.page.next'), ChevronRight)}
    </div>
  );
}

type PhoneDetails = Pick<DetailsColumnProps, 'phoneSections' | 'phoneSummaryOnly'>;

function ContactColumns({ editing, subAccountId, details }: {
  editing: RecordEditing;
  subAccountId: string;
  details: (tabs: ReturnType<typeof contactTabs>, phone: PhoneDetails) => ReactNode;
}) {
  const { t } = useApp();
  const api = useApi();
  const { may, probe } = useContactMay();
  const row = editing.row;
  const conversations = mayShow(may, 'conversations.list');
  const [section, setSection] = useState<'details' | 'conversation' | 'activity'>('details');
  const sections = [
    { id: 'details', label: t('records.object.details') },
    { id: 'conversation', label: t('records.conversations.one') },
    { id: 'activity', label: t('records.rail.activity') },
  ] as const;
  const phoneSections = (
    <div role="group" aria-label={t('records.contact.sections')} className="hidden gap-1 border-b border-border max-sm:pointer-coarse:flex">
      {sections.filter(({ id }) => id !== 'conversation' || conversations).map(({ id, label }) => (
        <button
          key={id}
          type="button"
          aria-pressed={section === id}
          onClick={() => setSection(id)}
          className={cn('min-h-control min-w-0 flex-1 border-b-2 px-1 text-control-sm', section === id ? 'border-accent text-text-accent' : 'border-transparent text-text-secondary hover:text-text')}
        >
          {label}
        </button>
      ))}
    </div>
  );
  return (
    <div data-flat className="flex flex-col divide-y divide-border max-sm:pointer-coarse:h-full @5xl:h-full @5xl:flex-row @5xl:divide-x @5xl:divide-y-0 rtl:@5xl:divide-x-reverse">
      {probe}
      {details(row ? contactTabs(t, row, subAccountId, may, () => api.cache.invalidate('contacts.get', 'contacts.list')) : [], { phoneSections, phoneSummaryOnly: section !== 'details' })}
      {conversations ? (
        <div className={cn('flex h-160 min-w-0 flex-col @5xl:h-auto @5xl:min-h-0 @5xl:flex-1', section === 'conversation' ? 'max-sm:pointer-coarse:min-h-0 max-sm:pointer-coarse:flex-1' : 'max-sm:pointer-coarse:hidden')}>
          {row ? <ContactConversation contactId={row.id} subAccountId={subAccountId} /> : null}
        </div>
      ) : null}
      {row ? (
        <RecordRail
          key={row.id}
          panels={contactPanels(t, row, subAccountId, may)}
          initial="activity"
          label={t('records.rail.label')}
          testIdPrefix="contact-tab-"
          foldable={conversations}
          className={cn('@5xl:min-h-0', conversations ? '@5xl:shrink-0' : '@5xl:flex-1', section === 'activity' ? 'max-sm:pointer-coarse:flex-1' : 'max-sm:pointer-coarse:hidden')}
          panelClassName={cn(conversations && '@5xl:w-70 @6xl:w-86')}
          railClassName="@6xl:w-13 border-s border-border"
        />
      ) : null}
    </div>
  );
}

export function RecordPage({ kind, subAccountId, recordId, headerExtra, headerActions, menuItems, main, wide, side }: RecordPageProps) {
  const { t } = useApp();
  const api = useApi();
  const change = useNamedChange();
  const [ahead, setAhead] = useState<{ lines: string[]; changed: boolean } | null>(null);
  const navigate = useNavigate();
  const editing = useRecordEditing(kind, recordId);
  const { record, row } = editing;
  const { may, probe } = useMay([kind.tools.delete], { failedIsNone: true });

  const { session } = useSession();
  const seenName = row ? kind.name(row) : null;
  useEffect(() => {
    if (session && seenName) touchRecentRecord(session.userId, subAccountId, { kind: kind.kind, id: recordId, name: seenName });
  }, [session, seenName, subAccountId, kind.kind, recordId]);
  const listPath = { to: '/s/$subAccountId/$module' as const, params: { subAccountId, module: kind.module } };

  if (record.error?.code === 'not_found') {
    return (
      <EmptyState
        size="page"
        data-testid="record-not-found"
        icon={UserX}
        title={t('records.page.notFound', { record: kindWord(t, kind, 'one') })}
        action={
          <Button asChild>
            <Link {...listPath}>{t('records.page.backTo', { records: kindWord(t, kind, 'many') })}</Link>
          </Button>
        }
      />
    );
  }
  if (record.error && !row) {
    return (
      <div className="p-4 md:p-6">
        <Notice
          tone="danger"
          title={t('records.page.error', { record: kindWord(t, kind, 'one') })}
          description={record.error.message}
          action={<Button size="sm" onClick={() => void record.refresh()}>{t('records.retry')}</Button>}
        />
      </div>
    );
  }

  const remove = async (shown?: string[]) => {
    if (!row) return;
    await change({
      tool: kind.tools.delete,
      input: { id: row.id, ...(shown ? { appointments: 'cancel', appointmentsShown: shown } : {}) },
      onError: (error) => {
        const lines = inTheWay(error, 'appointments');
        setAhead(lines && { lines, changed: shown !== undefined });
        return lines !== null;
      },
      done: t('records.page.deleted', { name: kind.name(row) }),
      after: (deleted) => {
        setAhead(null);
        api.cache.invalidate(kind.tools.list, ...(deleted ? [] : [kind.tools.get]));
        void navigate(deleted ? listPath : { to: kind.route, params: { subAccountId, recordId: row.id } });
      },
    });
  };

  const extras = row ? menuItems?.(row) : null;
  const canDelete = mayShow(may, kind.tools.delete);
  const menu = row && (extras || canDelete) ? (
    <Menu>
      <MenuTrigger asChild>
        <Button variant="ghost" size="icon-sm" className={kind.kind === 'contact' ? 'pointer-coarse:relative tap-area' : undefined} aria-label={t('records.page.more')} data-testid="record-menu">
          <Icon icon={MoreHorizontal} size="sm" />
        </Button>
      </MenuTrigger>
      <MenuContent align="end">
        {extras}
        {canDelete ? (
          <MenuItem className="text-danger" onSelect={() => void remove()} data-testid="record-delete">
            <Icon icon={Trash2} size="sm" />
            {t('records.page.delete')}
          </MenuItem>
        ) : null}
      </MenuContent>
    </Menu>
  ) : null;

  const contact = kind.kind === contactKind.kind;
  const details = (tabs: ReturnType<typeof contactTabs>, className: string, phone?: PhoneDetails) => (
    <DetailsColumn
      editing={editing}
      subAccountId={subAccountId}
      top={<ColumnTop kind={kind} subAccountId={subAccountId} recordId={recordId} />}
      nameActions={menu}
      meta={row ? <Meta kind={kind} row={row} extra={headerExtra?.(row)} /> : null}
      actions={row ? headerActions?.(row) : null}
      between={
        contact && row ? (
          <>
            <ContactProfiles contactId={row.id} />
            <ContactGlance contactId={row.id} subAccountId={subAccountId} />
          </>
        ) : null
      }
      tabs={tabs}
      {...phone}
      className={cn('overflow-hidden', className)}
    />
  );

  return (
    <div className={cn('@container', contact ? 'h-full' : 'flex min-h-full flex-col')} data-testid="record-page">
      {probe}
      <InTheWayDialog
        lines={ahead?.lines ?? null}
        changed={ahead?.changed}
        title={t('records.ahead.title', { name: row ? kind.name(row) : '' })}
        confirm={t('records.ahead.cancel')}
        keep={t('records.ahead.keep')}
        onConfirm={() => void remove(ahead?.lines)}
        onClose={() => setAhead(null)}
        testId="record-ahead"
      />
      {contact ? (
        <ContactColumns editing={editing} subAccountId={subAccountId} details={(tabs, phone) => details(tabs, cn('@5xl:w-70 @5xl:shrink-0 @6xl:w-80', phone.phoneSummaryOnly ? 'max-sm:pointer-coarse:shrink-0' : 'max-sm:pointer-coarse:flex-1'), phone)} />
      ) : (
        <div data-flat className="flex flex-1 flex-col divide-y divide-border @4xl:flex-row @4xl:divide-x @4xl:divide-y-0 rtl:@4xl:divide-x-reverse">
          {details([], '@4xl:w-70 @4xl:shrink-0 @6xl:w-80')}
          <div className="flex min-w-0 flex-1 flex-col divide-y divide-border @6xl:flex-row @6xl:divide-x @6xl:divide-y-0 rtl:@6xl:divide-x-reverse">
            <div className="contents min-w-0 flex-1 flex-col @6xl:flex">
              {row && wide ? wide(row) : null}
              {row ? main?.(row) : null}
              {row ? (
                <div className="order-1 @6xl:order-none">
                  <Timeline recordId={recordId} kind={kind} version={row.version} />
                </div>
              ) : null}
            </div>
            <div className="flex min-w-0 flex-col @6xl:w-80 @6xl:shrink-0">
                {row ? side?.(row) : null}
                {row
                  ? recordSideParts(kind.kind).map(({ component: Part }, i) => (
                      <Suspense key={i} fallback={null}>
                        <Part recordId={recordId} subAccountId={subAccountId} />
                      </Suspense>
                    ))
                  : null}
                {row ? <RelatedCard recordId={recordId} kind={kind.kind} subAccountId={subAccountId} leaveOut={kind.relatedShownElsewhere ?? []} /> : null}
                {row ? <ConversationLinksCard recordId={recordId} subAccountId={subAccountId} /> : null}
                {row && kind.kind !== 'opportunity' ? <FilesCard recordId={recordId} row={row} /> : null}
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
