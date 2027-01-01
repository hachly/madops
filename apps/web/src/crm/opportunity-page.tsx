// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { addressLines } from '@mados/shared';
import { displayPhone } from '@mados/shared/phone';
import { Button, Card, FieldRow, Icon, MenuItem, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { Archive, MapPin, X } from 'lucide-react';
import { useMemo, useState, type ReactNode } from 'react';
import { useApi, useOptionalApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { LostDialog, StatusBadge, StatusButtons, useOpportunityChanges, usePipelines, type Opportunity, type Pipeline } from '../opportunities/shared.tsx';
import { contactKind, opportunityKind } from '../records/kinds.ts';
import { RecordPage } from '../records/page/record-page.tsx';
import { RecordLinkText, useChange } from '../records/page/side-cards.tsx';
import { RecordPicker } from '../shared/record-picker.tsx';
import type { RecordRow } from '../records/types.ts';
import { IfMay } from '../shared/may.tsx';
import { addressOf } from '../records/page/contact-general.tsx';
import { FilesCard } from '../records/page/files-card.tsx';
import { useCountryName } from '../shared/country-picker.tsx';
import { AppointmentsCard, EstimatesCard, PaymentsCard, useContactMay } from '../records/page/contact-parts.tsx';
import { mayShow } from '../shared/may.tsx';
import { MessageButton, RecordTasksCard } from './record-cards.tsx';
import { DocumentsCard } from '../money/payments/documents-card.tsx';
import { BookDialog } from '../automation/calendars/book-dialog.tsx';
import { ModulePage } from '../pages/module-page.tsx';

export function OpportunityScreen() {
  const { subAccountId, recordId } = useParams({ from: '/s/$subAccountId/opportunities/$recordId' });
  const api = useOptionalApi();
  if (!api) return <ModulePage module="opportunities" />;
  return <OpportunityPage key={recordId} subAccountId={subAccountId} recordId={recordId} />;
}

export function OpportunityPage({ subAccountId, recordId }: { subAccountId: string; recordId: string }) {
  const { t } = useApp();
  const api = useApi();
  const pipelines = usePipelines();
  const list = pipelines.data?.pipelines ?? [];
  const kind = useMemo(() => opportunityKind(list), [list]);
  const getKey = `opportunities.get ${JSON.stringify({ id: recordId })}`;
  const [lost, setLost] = useState<Opportunity | null>(null);
  const { move, setStatus } = useOpportunityChanges((result) => {
    if (result) api.cache.set(getKey, result);
  });

  return (
    <>
      <RecordPage
        kind={kind}
        subAccountId={subAccountId}
        recordId={recordId}
        headerActions={(row) => <StatusButtons opportunity={row as Opportunity} onLost={() => setLost(row as Opportunity)} setStatus={setStatus} />}
        menuItems={(row) =>
          (row as Opportunity).status === 'open' ? (
            <MenuItem onSelect={() => void setStatus(row as Opportunity, 'abandoned')} data-testid="mark-abandoned">
              <Icon icon={Archive} size="sm" />
              {t('opportunities.markAbandoned')}
            </MenuItem>
          ) : null
        }
        main={(row) => <PipelineCard opportunity={row as Opportunity} pipelines={list} move={move} />}
        side={(row) => {
          const { id, contactId } = row as Opportunity;
          return (
            <WorkCards recordId={id} contactId={contactId ?? null} opportunityId={id} subAccountId={subAccountId}>
              <FilesCard recordId={id} />
              <AdditionalContactsCard opportunity={row as Opportunity} subAccountId={subAccountId} />
            </WorkCards>
          );
        }}
      />
      <LostDialog opportunity={lost} onClose={() => setLost(null)} setStatus={setStatus} />
    </>
  );
}

const sameName = (a: string, b: string) => a.trim().toLowerCase() === b.trim().toLowerCase();

function PipelineCard({ opportunity, pipelines, move }: { opportunity: Opportunity; pipelines: readonly Pipeline[]; move: ReturnType<typeof useOpportunityChanges>['move'] }) {
  const { t, format } = useApp();
  const pipeline = pipelines.find((p) => p.id === opportunity.pipelineId);
  return (
    <Card title={pipeline?.name ?? t('records.opportunity.field.pipeline')} data-testid="pipeline-card">
      <div className="flex flex-col px-3 py-2">
        {pipelines.length > 1 ? (
          <FieldRow label={t('records.opportunity.field.pipeline')} htmlFor="opportunity-pipeline-move">
            <Select
              value={opportunity.pipelineId}
              onValueChange={(pipelineId) => {
                const to = pipelines.find((p) => p.id === pipelineId);
                const name = pipeline?.stages.find((s) => s.id === opportunity.stageId)?.name;
                const stage = to?.stages.find((s) => name !== undefined && sameName(s.name, name)) ?? to?.stages[0];
                if (to && stage) void move(opportunity, stage, to.id);
              }}
            >
              <SelectTrigger id="opportunity-pipeline-move" aria-label={t('opportunities.card.movePipeline')} data-testid="pipeline-move">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {pipelines.map((p) => (
                  <SelectItem key={p.id} value={p.id}>
                    {p.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
        ) : null}
        <FieldRow label={t('records.opportunity.field.stage')} htmlFor="opportunity-stage-move">
          {pipeline ? (
            <Select
              value={opportunity.stageId}
              onValueChange={(stageId) => {
                const stage = pipeline.stages.find((s) => s.id === stageId);
                if (stage) void move(opportunity, stage);
              }}
            >
              <SelectTrigger id="opportunity-stage-move" aria-label={t('opportunities.card.moveTo')} data-testid="stage-move">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {pipeline.stages.map((s) => (
                  <SelectItem key={s.id} value={s.id}>
                    {s.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          ) : (
            <span className="flex min-h-control items-center text-body text-text-muted">{t('opportunities.card.noPipeline')}</span>
          )}
        </FieldRow>
        <FieldRow label={t('records.opportunity.field.status')}>
          <span className="flex min-h-control items-center gap-2">
            <StatusBadge status={opportunity.status} />
            {opportunity.lostReason ? <span className="text-body text-text-secondary" data-testid="lost-reason">{opportunity.lostReason}</span> : null}
          </span>
        </FieldRow>
        {opportunity.closedOn ? (
          <FieldRow label={t('records.opportunity.field.closedOn')}>
            <span className="flex min-h-control items-center text-body text-text tabular-nums">{format.calendarDate(new Date(`${opportunity.closedOn}T12:00:00Z`))}</span>
          </FieldRow>
        ) : null}
      </div>
    </Card>
  );
}

export function WorkCards({ recordId, contactId, opportunityId, subAccountId, children }: { recordId: string; contactId: string | null; opportunityId?: string; subAccountId: string; children?: ReactNode }) {
  const { may, probe } = useContactMay();
  const [booking, setBooking] = useState(false);
  const deal = opportunityId ? { opportunityId } : {};
  return (
    <>
      {probe}
      {contactId ? <ContactCard contactId={contactId} subAccountId={subAccountId} /> : null}
      {children}
      <RecordTasksCard recordId={recordId} subAccountId={subAccountId} />
      {contactId && mayShow(may, 'calendars.bookings.list') ? <AppointmentsCard contactId={contactId} subAccountId={subAccountId} {...deal} onBook={() => setBooking(true)} /> : null}
      {opportunityId && mayShow(may, 'payments.estimates.list') ? <EstimatesCard opportunityId={opportunityId} contactId={contactId} subAccountId={subAccountId} canAdd={mayShow(may, 'payments.estimates.create')} /> : null}
      {contactId && mayShow(may, 'payments.invoices.list') ? <PaymentsCard contactId={contactId} subAccountId={subAccountId} /> : null}
      {opportunityId || contactId ? <DocumentsCard contactId={contactId} {...(opportunityId ? { recordId: opportunityId } : {})} /> : null}
      {booking ? <BookDialog open contactId={contactId} {...deal} onClose={() => setBooking(false)} /> : null}
    </>
  );
}

function ContactCard({ contactId, subAccountId }: { contactId: string; subAccountId: string }) {
  const { t } = useApp();
  const contact = useToolQuery('contacts.get', { id: contactId });
  const countryName = useCountryName();
  if (!contact.data) {
    if (contact.error?.code !== 'not_found' && contact.error?.code !== 'forbidden') return null;
    return (
      <Card title={t('records.contact.one')} data-testid="for-card">
        <p className="px-3 py-2 text-text-muted">{t('money.contactHidden')}</p>
      </Card>
    );
  }
  const row = contact.data;
  const name = [row['firstName'], row['lastName']].filter((v): v is string => typeof v === 'string' && v !== '').join(' ') || t('records.unnamed');
  const first = (list: unknown): string | null => {
    if (!Array.isArray(list)) return null;
    const items = list as { value?: unknown; primary?: unknown }[];
    const pick = items.find((i) => i.primary === true) ?? items[0];
    return typeof pick?.value === 'string' ? pick.value : null;
  };
  const email = first(row['emails']);
  const phone = first(row['phones']);
  const at = addressOf(row);
  const address = at && addressLines(at, countryName).join(', ');
  return (
    <Card title={t('records.contact.one')} data-testid="for-card">
      <div className="flex flex-col gap-1 px-3 py-2">
        <RecordLinkText kind="contact" id={row.id} name={name} subAccountId={subAccountId} />
        {email ? (
          <a href={`mailto:${email}`} className="truncate text-small text-text-secondary hover:underline" data-testid="for-card-email">
            {email}
          </a>
        ) : null}
        {phone ? (
          <a href={`tel:${phone}`} className="truncate text-small text-text-secondary tabular-nums hover:underline" dir="ltr" data-testid="for-card-phone">
            {displayPhone(phone)}
          </a>
        ) : null}
        {address ? (
          <a
            href={`https://www.google.com/maps/dir/?api=1&destination=${encodeURIComponent(address)}`}
            target="_blank"
            rel="noreferrer"
            aria-label={t('records.contact.directionsTo', { address })}
            className="flex min-h-control items-center gap-2 text-body text-text-accent hover:underline"
            data-testid="for-card-directions"
          >
            <Icon icon={MapPin} size="sm" className="shrink-0" />
            <span className="wrap-anywhere"><bdi>{address}</bdi></span>
          </a>
        ) : null}
        <div className="flex flex-wrap gap-2 pt-1">
          <MessageButton contactId={row.id} subAccountId={subAccountId} />
        </div>
      </div>
    </Card>
  );
}

const MAX_ADDITIONAL_CONTACTS = 10;

function AdditionalContactsCard({ opportunity, subAccountId }: { opportunity: Opportunity; subAccountId: string }) {
  const { t } = useApp();
  const api = useApi();
  const change = useChange();
  const links = useToolQuery('records.links.list', { recordId: opportunity.id });
  const refresh = () => api.cache.invalidate('records.links.list');
  if (links.error && !links.data) return null;
  const contacts = (links.data?.links ?? []).filter((link) => link.other.kind === 'contact' && link.other.id !== opportunity.contactId);
  const full = contacts.length >= MAX_ADDITIONAL_CONTACTS;
  const add = (contactId: string | null, row: RecordRow | null) => {
    if (contactId === null) return;
    const name = (row ? contactKind.name(row) : '') || t('records.unnamed');
    void change({ tool: 'opportunities.contacts.add', input: { id: opportunity.id, contactId }, done: t('opportunities.contacts.added', { name }), after: refresh });
  };
  return (
    <Card title={t('opportunities.contacts.title')} data-testid="additional-contacts">
      <div className="flex flex-col gap-2 p-3">
        {links.loading ? (
          <Skeleton className="w-1/2" />
        ) : contacts.length === 0 ? null : (
          <ul className="flex flex-col">
            {contacts.map((link) => (
              <li key={link.id} className="flex h-row items-center gap-2 rounded-sm px-1 hover:bg-hover" data-testid="additional-contact">
                <span className="flex min-w-0 flex-1">
                  <RecordLinkText kind="contact" id={link.other.id} name={link.other.name} subAccountId={subAccountId} />
                </span>
                <IfMay tool="records.links.remove">
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    aria-label={t('opportunities.contacts.remove', { name: link.other.name })}
                    onClick={() => void change({ tool: 'records.links.remove', input: { id: link.id }, done: t('opportunities.contacts.removed', { name: link.other.name }), after: refresh })}
                    data-testid="additional-contact-remove"
                  >
                    <Icon icon={X} size="sm" />
                  </Button>
                </IfMay>
              </li>
            ))}
          </ul>
        )}
        <IfMay tool="opportunities.contacts.add">
          {full ? (
            <p className="text-small text-text-muted" data-testid="additional-contacts-full">
              {t('opportunities.contacts.full')}
            </p>
          ) : (
            <RecordPicker
              kind={contactKind}
              value={null}
              onChange={add}
              label={t('opportunities.contacts.add')}
              id="additional-contact-add"
            />
          )}
        </IfMay>
      </div>
    </Card>
  );
}
