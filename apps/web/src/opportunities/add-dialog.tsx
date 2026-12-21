// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, FieldRow, Icon, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { SlidersHorizontal, UserPlus } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { parseMicros } from '../i18n/format.ts';
import { useBusiness } from '../money/payments/commerce-data.ts';
import { useMoneyProblem } from '../shared/money-input.tsx';
import { CreateFooter } from '../shared/create-dialog.tsx';
import { companyKind, contactKind, type OpportunityStatus } from '../records/kinds.ts';
import { searchFilter } from '../shared/list-search.ts';
import { Editable } from '../records/page/editable.tsx';
import { useChange } from '../records/page/side-cards.tsx';
import type { RecordRow } from '../records/types.ts';
import { PeoplePicker, PersonPicker } from '../shared/people.tsx';
import { StagePicker } from '../shared/pipeline-picker.tsx';
import { RecordPicker } from '../shared/record-picker.tsx';
import { TagsPicker } from '../shared/tag-picker.tsx';
import { AddPanelDialog, useFieldName, usePanel } from './add-panel.tsx';
import { oneOpenRefusal, OneOpenNotice, OPPORTUNITY_READS, type OneOpen, type Pipeline } from './shared.tsx';

interface NewPerson {
  firstName: string;
  lastName: string;
  email: string;
  phone: string;
}

function personFrom(text: string): NewPerson {
  const typed = text.trim();
  if (typed.includes('@')) return { firstName: '', lastName: '', email: typed, phone: '' };
  if (/^[+\d][\d\s().-]{5,}$/.test(typed)) return { firstName: '', lastName: '', email: '', phone: typed };
  const [first = '', ...rest] = typed.split(/\s+/);
  return { firstName: first, lastName: rest.join(' '), email: '', phone: '' };
}

const STATUSES = ['open', 'won', 'lost', 'abandoned'] as const satisfies readonly OpportunityStatus[];
const NO_REASON = 'none';

export function AddOpportunityDialog({
  pipeline,
  subAccountId,
  open,
  onClose,
  contact: forContact,
  stageId: startStage,
}: {
  pipeline: Pipeline;
  subAccountId: string;
  open: boolean;
  onClose: () => void;
  contact?: { id: string; name: string };
  stageId?: string | undefined;
}) {
  const { t } = useApp();
  const moneyProblem = useMoneyProblem();
  const currency = useBusiness(subAccountId).currency ?? undefined;
  const api = useApi();
  const change = useChange();
  const [name, setName] = useState('');
  const [stageId, setStageId] = useState(pipeline.stages[0]?.id ?? '');
  const [value, setValue] = useState('');
  const [find, setFind] = useState('');
  const [contact, setContact] = useState<{ id: string; name: string } | null>(null);
  const [fresh, setFresh] = useState<NewPerson | null>(null);
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [oneOpen, setOneOpen] = useState<OneOpen | null>(null);
  const [busy, setBusy] = useState(false);
  const [ownerId, setOwnerId] = useState<string | null>(null);
  const [followerIds, setFollowerIds] = useState<string[]>([]);
  const [source, setSource] = useState('');
  const [companyId, setCompanyId] = useState<string | null>(null);
  const [closeDate, setCloseDate] = useState('');
  const [tags, setTags] = useState<string[]>([]);
  const [status, setStatus] = useState<OpportunityStatus>('open');
  const [lostReason, setLostReason] = useState(NO_REASON);
  const [fields, setFields] = useState<Record<string, unknown>>({});
  const [choosing, setChoosing] = useState(false);
  const panel = usePanel(open ? pipeline.id : null);
  const nameOf = useFieldName(panel.custom);

  useEffect(() => {
    if (!open) return;
    setName('');
    setValue('');
    setFind('');
    setContact(forContact ?? null);
    setFresh(null);
    setErrors({});
    setOneOpen(null);
    setStageId(startStage && pipeline.stages.some((s) => s.id === startStage) ? startStage : (pipeline.stages[0]?.id ?? ''));
    setOwnerId(null);
    setFollowerIds([]);
    setSource('');
    setCompanyId(null);
    setCloseDate('');
    setTags([]);
    setStatus('open');
    setLostReason(NO_REASON);
    setFields({});
  }, [open, pipeline.id, forContact?.id, startStage]);

  const asksStatus = panel.fields.some((f) => f.key === 'status');
  const reasons = useToolQuery('opportunities.lost-reasons.list', open && asksStatus && status === 'lost' ? {} : null).data?.reasons ?? [];

  const searched = searchFilter(contactKind, find);
  const contacts = useToolQuery('contacts.list', open && searched && !contact && !fresh ? { filter: searched, limit: 6 } : null);
  const newContact: Partial<NewPerson> | null = fresh
    ? Object.fromEntries((Object.entries(fresh) as [keyof NewPerson, string][]).map(([k, v]): [keyof NewPerson, string] => [k, v.trim()]).filter(([, v]) => v !== ''))
    : null;

  const save = async () => {
    const micros = value.trim() === '' ? null : parseMicros(value, currency);
    if (value.trim() !== '' && micros === null) {
      setErrors({ value: moneyProblem(value, currency) ?? t('opportunities.add.valueInvalid') });
      return;
    }
    setBusy(true);
    setErrors({});
    setOneOpen(null);
    const filled = Object.fromEntries(Object.entries(fields).filter(([, v]) => v !== null && v !== undefined && v !== ''));
    const input = {
      name: name.trim(),
      pipelineId: pipeline.id,
      stageId,
      ...(contact ? { contactId: contact.id } : {}),
      ...(!contact && newContact && Object.keys(newContact).length ? { newContact } : {}),
      ...(micros === null ? {} : { value: { amountMicros: micros } }),
      ...(status === 'open' ? {} : { status }),
      ...(status === 'lost' && lostReason !== NO_REASON ? { lostReason } : {}),
      ...(ownerId ? { ownerId } : {}),
      ...(followerIds.length ? { followerIds } : {}),
      ...(companyId ? { companyId } : {}),
      ...(source.trim() ? { source: source.trim() } : {}),
      ...(closeDate ? { expectedCloseDate: closeDate } : {}),
      ...(tags.length ? { tags } : {}),
      ...(Object.keys(filled).length ? { fields: filled } : {}),
    };
    const created = await change({
      tool: 'opportunities.create',
      input,
      done: t('opportunities.added', { name: input.name }),
      after: () => api.cache.invalidate(...OPPORTUNITY_READS),
      onError: async (error: ToolCallError) => {
        const refusal = await oneOpenRefusal(api, error, contact?.id ?? null, pipeline.id, null);
        if (refusal) {
          setOneOpen(refusal);
          return true;
        }
        const fields = error.fieldMessages();
        if (Object.keys(fields).length === 0) return false;
        setErrors(fields);
        return true;
      },
    });
    setBusy(false);
    if (created) onClose();
  };

  return (
    <Dialog open={open} onOpenChange={(next) => (next ? undefined : onClose())}>
      <DialogContent title={t('opportunities.add.title', { pipeline: pipeline.name })} closeLabel={t('shell.close')} data-testid="add-opportunity-dialog">
        <form
          className="flex flex-col gap-4"
          data-testid="add-opportunity"
          onSubmit={(e) => {
            e.preventDefault();
            if (name.trim()) void save();
          }}
        >
          {oneOpen ? <OneOpenNotice refusal={oneOpen} subAccountId={subAccountId} /> : null}
          <FieldRow label={t('records.field.name')} htmlFor="opportunity-name" error={errors['name']}>
            <Input id="opportunity-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('records.contact.one')} htmlFor="opportunity-contact" error={errors['contactId']}>
            {contact ? (
              <div className="flex min-h-control items-center justify-between gap-2 text-body text-text">
                <span className="truncate" data-testid="chosen-contact">
                  {contact.name}
                </span>
                <Button type="button" size="sm" variant="ghost" onClick={() => setContact(null)}>
                  {t('opportunities.add.changeContact')}
                </Button>
              </div>
            ) : fresh ? (
              <div className="flex flex-col gap-2" data-testid="new-contact">
                <div className="grid grid-cols-2 gap-2">
                  <Input aria-label={t('opportunities.add.firstName')} placeholder={t('opportunities.add.firstName')} value={fresh.firstName} onChange={(e) => setFresh({ ...fresh, firstName: e.target.value })} data-testid="new-contact-first" />
                  <Input aria-label={t('opportunities.add.lastName')} placeholder={t('opportunities.add.lastName')} value={fresh.lastName} onChange={(e) => setFresh({ ...fresh, lastName: e.target.value })} data-testid="new-contact-last" />
                  <Input type="email" aria-label={t('opportunities.add.email')} placeholder={t('opportunities.add.email')} value={fresh.email} onChange={(e) => setFresh({ ...fresh, email: e.target.value })} data-testid="new-contact-email" />
                  <Input type="tel" aria-label={t('opportunities.add.phone')} placeholder={t('opportunities.add.phone')} value={fresh.phone} onChange={(e) => setFresh({ ...fresh, phone: e.target.value })} data-testid="new-contact-phone" />
                </div>
                {Object.entries(errors)
                  .filter(([key]) => key.startsWith('newContact') || ['firstName', 'lastName', 'email', 'phone'].includes(key))
                  .map(([key, message]) => (
                    <p key={key} className="text-small text-danger">
                      {message}
                    </p>
                  ))}
                <Button type="button" size="sm" variant="ghost" className="self-start" onClick={() => setFresh(null)}>
                  {t('opportunities.add.findInstead')}
                </Button>
              </div>
            ) : (
              <div className="flex flex-col gap-1">
                <Input id="opportunity-contact" placeholder={t('opportunities.add.findContact')} value={find} onChange={(e) => setFind(e.target.value)} />
                {contacts.data?.contacts.length ? (
                  <ul className="flex flex-col rounded-md border border-border p-1" data-testid="contact-results">
                    {contacts.data.contacts.map((row) => {
                      const label = contactKind.name(row) || (typeof row['email'] === 'string' ? row['email'] : '') || t('records.unnamed');
                      return (
                        <li key={row.id}>
                          <button type="button" className="flex h-row w-full items-center rounded-sm px-2 text-start text-body text-text hover:bg-hover" onClick={() => setContact({ id: row.id, name: label })}>
                            {label}
                          </button>
                        </li>
                      );
                    })}
                  </ul>
                ) : null}
                {find.trim() ? (
                  <Button type="button" size="sm" variant="ghost" className="self-start" onClick={() => setFresh(personFrom(find))} data-testid="add-new-contact">
                    <Icon icon={UserPlus} size="sm" />
                    {t('opportunities.add.newContact', { name: find.trim() })}
                  </Button>
                ) : null}
              </div>
            )}
          </FieldRow>
          <FieldRow label={t('records.opportunity.field.stage')} htmlFor="opportunity-stage" error={errors['stageId']}>
            <StagePicker id="opportunity-stage" pipelineId={pipeline.id} value={stageId === '' ? null : stageId} onChange={(id) => setStageId(id ?? '')} label={t('records.opportunity.field.stage')} />
          </FieldRow>
          {panel.fields.map(({ key, required }) => {
            const label = required ? t('opportunities.panel.requiredLabel', { field: nameOf(key) }) : nameOf(key);
            const id = `opportunity-${key}`;
            if (key === 'value')
              return (
                <FieldRow key={key} label={label} htmlFor={id} error={errors[key]} data-testid="panel-input" data-key={key}>
                  <Input id={id} inputMode="decimal" value={value} onChange={(e) => setValue(e.target.value)} />
                </FieldRow>
              );
            if (key === 'status')
              return (
                <div key={key} className="flex flex-col gap-1">
                  <FieldRow label={label} htmlFor={id} error={errors[key]} data-testid="panel-input" data-key={key}>
                    <Select value={status} onValueChange={(next) => setStatus(next as OpportunityStatus)}>
                      <SelectTrigger id={id} aria-label={nameOf(key)}>
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {STATUSES.map((s) => (
                          <SelectItem key={s} value={s}>
                            {t(`records.opportunity.status.${s}`)}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </FieldRow>
                  {status === 'lost' ? (
                    <FieldRow label={t('records.opportunity.field.lostReason')} htmlFor="opportunity-lostReason" error={errors['lostReason']} data-testid="panel-input" data-key="lostReason">
                      <Select value={lostReason} onValueChange={setLostReason}>
                        <SelectTrigger id="opportunity-lostReason" aria-label={t('records.opportunity.field.lostReason')}>
                          <SelectValue />
                        </SelectTrigger>
                        <SelectContent>
                          <SelectItem value={NO_REASON}>{t('opportunities.add.noLostReason')}</SelectItem>
                          {reasons.map((r) => (
                            <SelectItem key={r} value={r}>
                              {r}
                            </SelectItem>
                          ))}
                        </SelectContent>
                      </Select>
                    </FieldRow>
                  ) : null}
                </div>
              );
            if (key === 'ownerId')
              return (
                <FieldRow key={key} label={label} htmlFor={id} error={errors[key]} data-testid="panel-input" data-key={key}>
                  <PersonPicker id={id} label={nameOf(key)} value={ownerId} onChange={setOwnerId} clearable />
                </FieldRow>
              );
            if (key === 'followerIds')
              return (
                <FieldRow key={key} label={label} htmlFor={id} error={errors[key] ?? Object.entries(errors).find(([path]) => path.startsWith('followerIds.'))?.[1]} data-testid="panel-input" data-key={key}>
                  <PeoplePicker id={id} label={nameOf(key)} value={followerIds} onChange={setFollowerIds} />
                </FieldRow>
              );
            if (key === 'source')
              return (
                <FieldRow key={key} label={label} htmlFor={id} error={errors[key]} data-testid="panel-input" data-key={key}>
                  <Input id={id} maxLength={300} value={source} onChange={(e) => setSource(e.target.value)} />
                </FieldRow>
              );
            if (key === 'companyId')
              return (
                <FieldRow key={key} label={label} htmlFor={id} error={errors[key]} data-testid="panel-input" data-key={key}>
                  <RecordPicker id={id} kind={companyKind} label={nameOf(key)} value={companyId} onChange={(next) => setCompanyId(next)} clearable />
                </FieldRow>
              );
            if (key === 'expectedCloseDate')
              return (
                <FieldRow key={key} label={label} htmlFor={id} error={errors[key]} data-testid="panel-input" data-key={key}>
                  <Input id={id} type="date" className="font-mono text-mono" value={closeDate} onChange={(e) => setCloseDate(e.target.value)} />
                </FieldRow>
              );
            if (key === 'tags')
              return (
                <FieldRow key={key} label={label} htmlFor={id} error={errors[key]} data-testid="panel-input" data-key={key}>
                  <TagsPicker id={id} value={tags} onChange={setTags} creatable text={{ label }} />
                </FieldRow>
              );
            const field = panel.custom.find((f) => f.key === key);
            if (!field) return null;
            const draft: RecordRow = { id: 'new', version: 0, ownerId: null, followerIds: [], tags: [], fields, createdAt: '', deletedAt: null };
            const problem = errors[`fields.${key}`] ?? errors[key];
            return (
              <FieldRow key={key} label={label} htmlFor={id} error={problem} data-testid="panel-input" data-key={key}>
                <Editable form of={{ source: 'custom', field }} row={draft} id={id} label={field.name} invalid={problem !== undefined} onSave={(v) => setFields((now) => ({ ...now, [key]: v }))} />
              </FieldRow>
            );
          })}
          {errors['pipelineId'] ? <Notice tone="danger" title={errors['pipelineId']} /> : null}
          <CreateFooter
            onCancel={onClose}
            action={t('opportunities.add.save')}
            disabled={!name.trim()}
            busy={busy}
            testId="add-opportunity-save"
            start={
              <Button type="button" variant="ghost" onClick={() => setChoosing(true)} data-testid="choose-panel">
                <Icon icon={SlidersHorizontal} size="sm" />
                {t('opportunities.panel.choose')}
              </Button>
            }
          />
        </form>
        {choosing ? <AddPanelDialog pipeline={pipeline} onClose={() => setChoosing(false)} /> : null}
      </DialogContent>
    </Dialog>
  );
}
