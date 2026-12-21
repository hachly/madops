// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Dialog, DialogContent, FieldRow, Icon, Input, Label, Mono, Notice, PageHeader, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea } from '@mados/ui';
import { useNavigate, useParams } from '@tanstack/react-router';
import { ArrowLeft, Ban, CalendarClock, Eye, FlaskConical, Mail, Pause, Play, RotateCcw, Save, Send, Tags, Trash2 } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useApi, useOptionalApi, useSession, useToolQuery } from '../api/api-context.tsx';
import { RecordPicker } from '../shared/record-picker.tsx';
import { MergeFieldPicker, UnknownMergeFields, useMergeCheck, withMergeField } from '../shared/merge-fields.tsx';
import type { ToolCallError } from '../api/tools.ts';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { fromZonedInput, toZonedInput } from '../i18n/format.ts';
import type { MessageKey } from '../i18n/translator.ts';
import { ContactName, ReadState, errorOf, useAct } from '../money/common.tsx';
import { lineAdapter } from '../money/email/write-adapters.ts';
import { WriteWithAi, textareaAdapter } from '../shared/write-with-ai.tsx';
import { contactKind } from '../records/kinds.ts';
import { BulkDialog } from '../records/list/bulk-actions.tsx';
import { ModulePage } from '../pages/module-page.tsx';
import { useDraft } from '../shared/drafts.ts';
import { PostalAddressNotice, useMissingAddress } from './postal-address.tsx';
import { ApprovalBadge, ApprovalCard, ApprovalRequired, StatusBadge, useZone, useZonedFormat } from './common.tsx';
import { AudienceCard, SenderSelect, TemplateSelect, audienceDraft, audienceInput, emptyAudience, useTemplates, type AudienceDraft, type Named } from './email-parts.tsx';
import { CAMPAIGN_READS, NOT_GONE, type ApprovalRequest, type ApprovalState, type CampaignStatus } from './types.ts';

interface AbTest {
  variant: { subject: string | null; previewText: string | null; templateId: string | null; templateName: string | null };
  testPercent: number;
  waitHours: number;
  judgeBy: 'opens' | 'clicks';
  status: 'draft' | 'testing' | 'decided' | 'cancelled' | 'failed';
  winner: 'a' | 'b' | null;
  decideAt: string | null;
}

interface EmailCampaign {
  id: string;
  name: string;
  status: CampaignStatus;
  scheduledAt: string | null;
  templateId: string;
  templateName: string;
  subject: string;
  previewText: string;
  from: string | null;
  fromName: string | null;
  replyTo: string | null;
  sendWindow: { days: number[]; from: string; to: string } | null;
  recipientTimeZone: boolean;
  audience: { smartLists: Named[]; tags: string[]; contactIds: string[]; exclude: { smartLists: Named[]; tags: string[]; contactIds: string[] } };
  purpose: string;
  abTest: AbTest | null;
  tags: string[];
  notes: string;
  approval: ApprovalState;
  approvalComment: string | null;
  contentVersion: number;
  approvalRequest?: ApprovalRequest | null;
}

interface Draft extends AudienceDraft {
  name: string;
  templateId: string;
  subject: string;
  previewText: string;
  from: string;
  fromName: string;
  replyTo: string;
  windowOn: boolean;
  days: number[];
  windowFrom: string;
  windowTo: string;
  recipientTimeZone: boolean;
  notes: string;
  at: string;
  batch: boolean;
  batchSize: number;
  batchMinutes: number;
}

const blank: Draft = {
  name: '',
  templateId: '',
  subject: '',
  previewText: '',
  from: '',
  fromName: '',
  replyTo: '',
  windowOn: false,
  days: [1, 2, 3, 4, 5],
  windowFrom: '09:00',
  windowTo: '17:00',
  recipientTimeZone: false,
  ...emptyAudience,
  notes: '',
  at: '',
  batch: false,
  batchSize: 500,
  batchMinutes: 60,
};

const WEEK = [1, 2, 3, 4, 5, 6, 0] as const;

function draftOf(c: EmailCampaign, zone: string): Draft {
  return {
    ...blank,
    name: c.name,
    templateId: c.templateId,
    subject: c.subject,
    previewText: c.previewText,
    from: c.from ?? '',
    fromName: c.fromName ?? '',
    replyTo: c.replyTo ?? '',
    windowOn: c.sendWindow !== null,
    days: c.sendWindow?.days ?? blank.days,
    windowFrom: c.sendWindow?.from ?? blank.windowFrom,
    windowTo: c.sendWindow?.to ?? blank.windowTo,
    recipientTimeZone: c.recipientTimeZone,
    ...audienceDraft(c.audience),
    notes: c.notes,
    at: c.scheduledAt ? toZonedInput(c.scheduledAt, zone) : '',
  };
}

const refusedOnSend = new Map<string, ToolCallError>();

const NONE = 'none';

const GOING: readonly CampaignStatus[] = ['scheduled', 'sending', 'paused', 'publishing'];

export function EmailCampaignScreen() {
  const { subAccountId, campaignId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId || !campaignId) return <ModulePage module="marketing" />;
  return <EmailCampaignPage key={`${subAccountId}:${campaignId}`} subAccountId={subAccountId} campaignId={campaignId} />;
}

function EmailCampaignPage({ subAccountId, campaignId }: { subAccountId: string; campaignId: string }) {
  const { t, format } = useApp();
  const navigate = useNavigate();
  const act = useAct();
  const zone = useZone();
  const zf = useZonedFormat(zone);
  const isNew = campaignId === 'new';
  const campaign = useToolQuery('email-campaigns.get', isNew ? null : { id: campaignId });
  const templates = useTemplates();
  const kept = useDraft<Draft>('email-campaign-new');
  const [draft, setDraft] = useState<Draft>(() => (isNew ? (kept.start ?? blank) : blank));
  const [loaded, setLoaded] = useState<string | null>(null);
  const [error, setError] = useState<ToolCallError | null>(() => {
    const carried = refusedOnSend.get(campaignId) ?? null;
    refusedOnSend.delete(campaignId);
    return carried;
  });
  const [busy, setBusy] = useState(false);
  const [spam, setSpam] = useState<{ score: number; warnings: { message: string }[] } | null>(null);
  const merge = useMergeCheck();
  const pendingLater = useRef(false);
  const [made, setMade] = useState<string | null>(null);
  const [testing, setTesting] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const c = campaign.data;
  const deletable = c !== undefined && !GOING.includes(c.status) && c.status !== 'sent';
  useEffect(() => {
    if (!c) return;
    const key = `${c.id}:${String(c.contentVersion)}:${c.status}`;
    if (key !== loaded) {
      setDraft(draftOf(c, zone));
      setLoaded(key);
    }
  }, [c, zone, loaded]);
  const set = (change: Partial<Draft>) => setDraft((d) => ({ ...d, ...change }));
  useEffect(() => {
    if (isNew) kept.keep(draft);
  }, [isNew, kept, draft]);

  const draftNow = useRef(draft);
  draftNow.current = draft;
  const subjectField = useRef<HTMLInputElement | null>(null);
  const previewField = useRef<HTMLInputElement | null>(null);
  const notesField = useRef<HTMLTextAreaElement | null>(null);
  const writeTo = (key: 'subject' | 'previewText' | 'notes') => (next: string) => {
    const change: Partial<Draft> = key === 'subject' ? { subject: next } : key === 'previewText' ? { previewText: next } : { notes: next };
    draftNow.current = { ...draftNow.current, ...change };
    set(change);
  };
  const open = isNew || (c !== undefined && NOT_GONE.includes(c.status));
  const missingAddress = useMissingAddress(subAccountId, open && (c?.purpose ?? 'marketing') === 'marketing');
  const fail = (e: ToolCallError) => {
    setError(e);
    return true;
  };

  const input = (picked?: { templateId: string; subject?: string | undefined }) => ({
    templateId: picked?.templateId ?? draft.templateId,
    name: draft.name.trim(),
    subject: picked?.subject ?? draft.subject,
    previewText: draft.previewText,
    from: draft.from || null,
    fromName: draft.fromName.trim() || null,
    replyTo: draft.replyTo.trim() || null,
    sendWindow: draft.windowOn ? { days: draft.days, from: draft.windowFrom, to: draft.windowTo } : null,
    recipientTimeZone: draft.recipientTimeZone,
    audience: audienceInput(draft),
    notes: draft.notes,
  });

  const openCampaign = (id: string, refusal?: ToolCallError) => {
    if (refusal) refusedOnSend.set(id, refusal);
    void navigate({ to: '/s/$subAccountId/marketing/emails/$campaignId', params: { subAccountId, campaignId: id }, replace: true });
  };

  const save = async (openPage = true, picked?: { templateId: string; subject?: string | undefined }): Promise<string | null> => {
    setError(null);
    if (isNew && made === null) {
      const created = await act({ tool: 'email-campaigns.create', input: input(picked), done: () => t('marketing.email.saved'), refresh: [...CAMPAIGN_READS], onError: fail });
      if (!created) return null;
      kept.clear();
      if (openPage) openCampaign(created.id);
      else setMade(created.id);
      return created.id;
    }
    const id = isNew ? made : (c?.id ?? null);
    if (id === null) return null;
    if (!isNew && !open) return id;
    const done = await act({ tool: 'email-campaigns.update', input: { id, ...input(picked) }, done: () => t('marketing.email.saved'), refresh: [...CAMPAIGN_READS], onError: fail });
    if (done && isNew && openPage) openCampaign(id);
    return done ? id : null;
  };

  const openEditor = async (templateId: string, subject?: string) => {
    const id = open ? await save(false, { templateId, subject }) : (c?.id ?? null);
    if (!id) return;
    void navigate({
      to: '/s/$subAccountId/email-templates/$templateId',
      params: { subAccountId, templateId },
      state: (prev) => ({ ...prev, backTo: { href: `/s/${subAccountId}/marketing/emails/${id}`, label: t('marketing.email.backToCampaign') } }),
    });
  };

  const send = async (later: boolean, anyway = false) => {
    setBusy(true);
    try {
      const moveTo = later && c?.status === 'scheduled' && c.scheduledAt !== null ? fromZonedInput(draft.at, zone) : null;
      if (moveTo && c?.scheduledAt && Date.parse(c.scheduledAt) !== Date.parse(moveTo)) {
        await act({ tool: 'campaigns.reschedule', input: { id: c.id, scheduledAt: moveTo }, done: () => t('marketing.moved', { when: zf.dateTime(new Date(moveTo)) }), refresh: [...CAMPAIGN_READS], undoable: false, onError: fail });
        return;
      }
      const id = await save(false);
      if (!id) return;
      if (!anyway && (await merge.stops({ texts: [draft.subject, draft.previewText], ...(draft.templateId ? { emailTemplateId: draft.templateId } : {}) }))) {
        pendingLater.current = later;
        return;
      }
      merge.clear();
      const at = later ? fromZonedInput(draft.at, zone) : null;
      const caught: { refusal: ToolCallError | null } = { refusal: null };
      const sent = await act({
        tool: 'email-campaigns.schedule',
        input: { id, ...(at ? { at } : {}), ...(draft.batch ? { batch: { size: draft.batchSize, everyMinutes: draft.batchMinutes } } : {}) },
        done: () => (at ? t('marketing.email.scheduled') : t('marketing.email.sending')),
        refresh: [...CAMPAIGN_READS, 'email-campaigns.results.get'],
        undoable: false,
        onError: (e) => {
          caught.refusal = e;
          return fail(e);
        },
      });
      if (!sent) {
        if (isNew && caught.refusal) openCampaign(id, caught.refusal);
        return;
      }
      setSpam(sent.spam);
      if (isNew) openCampaign(id);
    } finally {
      setBusy(false);
    }
  };
  const cancel = () => void act({ tool: 'email-campaigns.cancel', input: { id: campaignId }, done: () => t('marketing.email.cancelled'), refresh: [...CAMPAIGN_READS], undoable: false, onError: fail });
  const pause = () => void act({ tool: 'email-campaigns.pause', input: { id: campaignId }, done: () => t('marketing.email.paused'), refresh: [...CAMPAIGN_READS, 'email-campaigns.results.get', 'email-campaigns.list'], undoable: false, onError: fail });
  const resume = () => void act({ tool: 'email-campaigns.resume', input: { id: campaignId }, done: () => t('marketing.email.resumed'), refresh: [...CAMPAIGN_READS, 'email-campaigns.results.get', 'email-campaigns.list'], undoable: false, onError: fail });
  const resend = () => void act({ tool: 'email-campaigns.resend', input: { id: campaignId }, done: () => t('marketing.email.resent'), refresh: [...CAMPAIGN_READS, 'email-campaigns.results.get'], undoable: false, onError: fail });
  const remove = async () => {
    setBusy(true);
    try {
      const done = await act({ tool: 'email-campaigns.delete', input: { id: campaignId }, done: () => t('marketing.email.deleted'), refresh: [...CAMPAIGN_READS, 'email-campaigns.list', 'email-campaigns.folders.list'], onError: fail });
      setDeleting(false);
      if (done) void navigate({ to: '/s/$subAccountId/marketing', params: { subAccountId }, search: { type: 'email' } });
    } finally {
      setBusy(false);
    }
  };
  const body = (
    <div className="grid gap-4 px-6 py-4 lg:grid-cols-3" data-testid="email-editor">
      <div className="flex min-w-0 flex-col gap-4 lg:col-span-2">
        <ApprovalRequired error={error} />
        {missingAddress ? <PostalAddressNotice subAccountId={subAccountId} missing={missingAddress} /> : null}
        {error && error.code !== 'approval_required' && !(missingAddress && 'setup' in error.body && error.body.setup === true) ? <Notice tone="danger" title={error.message} data-testid="email-error" /> : null}
        {spam && spam.warnings.length ? <Notice tone="warning" title={t('marketing.email.spam', { score: spam.score })} description={spam.warnings.map((w) => w.message).join(' · ')} /> : null}
        {merge.unknown ? (
          <UnknownMergeFields
            fields={merge.unknown}
            goAhead={t('shared.mergeFields.sendAnyway')}
            onGoAhead={() => {
              merge.clear();
              void send(pendingLater.current, true);
            }}
            onBack={merge.clear}
          />
        ) : null}
        {c && !open ? <ResultsCard id={c.id} sentAt={c.scheduledAt} /> : null}
        <Card title={t('marketing.email.details')}>
          <div className="grid gap-3 p-3 sm:grid-cols-2">
            <div className="flex flex-col gap-1 sm:col-span-2">
              <Label htmlFor="email-name">{t('marketing.email.name')}</Label>
              <Input id="email-name" value={draft.name} readOnly={!open} onChange={(e) => set({ name: e.target.value })} data-testid="email-name" />
            </div>
            <div className="flex flex-col gap-1 sm:col-span-2">
              <Label htmlFor="email-template">{t('marketing.email.template')}</Label>
              <TemplateSelect value={draft.templateId} subject={draft.subject} name={draft.name} onChange={(picked) => set(picked)} onOpenEditor={(templateId, subject) => void openEditor(templateId, subject)} disabled={!open} id="email-template" testId="email-template" />
            </div>
            <div className="flex flex-col gap-1">
              <Label htmlFor="email-subject">{t('marketing.email.subject')}</Label>
              <div className="flex items-center gap-1">
                <Input ref={subjectField} id="email-subject" className="flex-1" value={draft.subject} readOnly={!open} onChange={(e) => set({ subject: e.target.value })} data-testid="email-subject" />
                {open ? <WriteWithAi compact adapter={lineAdapter(() => subjectField.current, () => draftNow.current.subject, writeTo('subject'))} example={t('marketing.email.writeAiSubject')} place={{ kind: 'email-subject' }} testId="email-subject-write-ai" /> : null}
              </div>
              {open ? <MergeFieldPicker onPick={(field) => set({ subject: withMergeField(draft.subject, field) })} /> : null}
            </div>
            <div className="flex flex-col gap-1">
              <Label htmlFor="email-preview-text">{t('marketing.email.previewText')}</Label>
              <div className="flex items-center gap-1">
                <Input ref={previewField} id="email-preview-text" className="flex-1" value={draft.previewText} readOnly={!open} onChange={(e) => set({ previewText: e.target.value })} />
                {open ? <WriteWithAi compact adapter={lineAdapter(() => previewField.current, () => draftNow.current.previewText, writeTo('previewText'))} example={t('marketing.email.writeAiPreviewText')} place={{ kind: 'email-preview-text' }} testId="email-preview-write-ai" /> : null}
              </div>
            </div>
            <div className="flex flex-col gap-1">
              <Label htmlFor="email-from">{t('marketing.email.from')}</Label>
              <SenderSelect value={draft.from} onChange={(from) => set({ from })} disabled={!open} id="email-from" />
            </div>
            <div className="flex flex-col gap-1">
              <Label htmlFor="email-from-name">{t('marketing.email.fromName')}</Label>
              <Input id="email-from-name" value={draft.fromName} readOnly={!open} onChange={(e) => set({ fromName: e.target.value })} />
            </div>
            <div className="flex flex-col gap-1 sm:col-span-2">
              <Label htmlFor="email-reply-to">{t('marketing.email.replyTo')}</Label>
              <Input
                id="email-reply-to"
                type="email"
                value={draft.replyTo}
                readOnly={!open}
                placeholder={t('marketing.email.replyToTracked')}
                onChange={(e) => set({ replyTo: e.target.value })}
                data-testid="email-reply-to"
              />
            </div>
          </div>
        </Card>
        <AudienceCard value={draft} onChange={(a) => set(a)} open={open} />
        {c && !isNew ? <Preview id={c.id} /> : null}
        {c && !isNew && (open || c.abTest) ? <AbTestCard campaign={c} open={open} onError={fail} templates={templates.data?.templates ?? []} /> : null}
      </div>
      <div className="flex min-w-0 flex-col gap-4">
        <Card title={t('marketing.post.when')}>
          <div className="flex flex-col gap-2 p-3">
            {c?.scheduledAt && !open ? <p className="text-body">{format.dateTime(new Date(c.scheduledAt))}</p> : null}
            {open ? (
              <>
                <Label htmlFor="email-at">{t('marketing.post.time', { zone })}</Label>
                <Input id="email-at" type="datetime-local" value={draft.at} onChange={(e) => set({ at: e.target.value })} data-testid="email-at" />
                <label className="flex items-center gap-2 text-body text-text-secondary">
                  <Switch checked={draft.batch} onCheckedChange={(on) => set({ batch: on })} />
                  {t('marketing.email.batch')}
                </label>
                {draft.batch ? (
                  <div className="flex items-center gap-2 text-body">
                    <Input className="w-24" type="number" min={1} aria-label={t('marketing.email.batchSize')} value={draft.batchSize} onChange={(e) => set({ batchSize: Number(e.target.value) || 1 })} />
                    <span className="text-text-muted">{t('marketing.email.every')}</span>
                    <Input className="w-20" type="number" min={1} aria-label={t('marketing.email.batchMinutes')} value={draft.batchMinutes} onChange={(e) => set({ batchMinutes: Number(e.target.value) || 1 })} />
                    <span className="text-text-muted">{t('marketing.email.minutes')}</span>
                  </div>
                ) : null}
              </>
            ) : null}
            <label className="flex items-center gap-2 text-body text-text-secondary">
              <Switch checked={draft.windowOn} disabled={!open} onCheckedChange={(on) => set({ windowOn: on })} data-testid="email-window-on" />
              {t('marketing.email.window')}
            </label>
            {draft.windowOn ? (
              <div className="flex flex-col gap-2" data-testid="email-window">
                <div className="flex flex-wrap gap-1" role="group" aria-label={t('marketing.email.windowDays')}>
                  {(open ? WEEK : WEEK.filter((d) => draft.days.includes(d))).map((day) => {
                    const on = draft.days.includes(day);
                    return (
                      <Button
                        key={day}
                        size="sm"
                        variant={on ? 'secondary' : 'ghost'}
                        aria-pressed={on}
                        disabled={open && on && draft.days.length === 1}
                        onClick={() => (open ? set({ days: on ? draft.days.filter((d) => d !== day) : [...draft.days, day].sort((a, b) => a - b) }) : undefined)}
                        data-testid={`email-window-day-${day}`}
                      >
                        {t(`marketing.email.day.${day}` as MessageKey)}
                      </Button>
                    );
                  })}
                </div>
                <div className="flex items-center gap-2 text-body">
                  <Input className="w-28" type="time" aria-label={t('marketing.email.windowFrom')} value={draft.windowFrom} readOnly={!open} onChange={(e) => set({ windowFrom: e.target.value })} data-testid="email-window-from" />
                  <span className="text-text-muted">{t('marketing.email.windowTo')}</span>
                  <Input className="w-28" type="time" aria-label={t('marketing.email.windowToLabel')} value={draft.windowTo} readOnly={!open} onChange={(e) => set({ windowTo: e.target.value })} data-testid="email-window-to" />
                </div>
                {open ? null : <p className="text-small text-text-muted">{t('marketing.zone', { zone })}</p>}
              </div>
            ) : null}
            <label className="flex items-center gap-2 text-body text-text-secondary">
              <Switch checked={draft.recipientTimeZone} disabled={!open} onCheckedChange={(on) => set({ recipientTimeZone: on })} data-testid="email-recipient-zone" />
              {t('marketing.email.recipientZone')}
            </label>
          </div>
        </Card>
        {c && !isNew ? <ApprovalCard campaignId={c.id} request={c.approvalRequest} contentVersion={c.contentVersion} open={open} beforeAsk={async () => (await save()) !== null} /> : null}
        <Card title={t('marketing.post.notes')}>
          <div className="flex items-start gap-1 p-3">
            <Textarea ref={notesField} aria-label={t('marketing.post.notes')} rows={3} className="flex-1" value={draft.notes} readOnly={!open} onChange={(e) => set({ notes: e.target.value })} />
            {open ? <WriteWithAi compact adapter={textareaAdapter(() => notesField.current, () => draftNow.current.notes, writeTo('notes'))} place={{ kind: 'campaign-notes' }} testId="email-notes-write-ai" /> : null}
          </div>
        </Card>
      </div>
    </div>
  );

  return (
    <div className="flex min-h-full flex-col" data-testid="email-page">
      <PageHeader
        title={
          <span className="flex items-center gap-2">
            <Button size="icon-sm" variant="ghost" onClick={() => void navigate({ to: '/s/$subAccountId/marketing', params: { subAccountId }, search: { type: 'email' } })} aria-label={t('marketing.back')}>
              <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
            </Button>
            {isNew ? t('marketing.email.new') : c?.name || t('marketing.email.title')}
            {c ? <StatusBadge status={c.status} /> : null}
            {c && c.status !== 'waiting-approval' ? <ApprovalBadge approval={c.approval} /> : null}
          </span>
        }
        actions={
          <>
            {c && !isNew ? (
              <Button variant="ghost" disabled={busy} onClick={() => setDeleting(true)} aria-label={t('marketing.email.delete')} title={t('marketing.email.delete')} data-testid="email-delete">
                <Icon icon={Trash2} size="sm" />
              </Button>
            ) : null}
            {c && !isNew ? (
              <Button
                disabled={busy || !draft.templateId}
                onClick={() => {
                  if (!open) return setTesting(true);
                  void save(false).then((id) => (id ? setTesting(true) : undefined));
                }}
                data-testid="email-test"
              >
                <Icon icon={FlaskConical} size="sm" />
                {t('marketing.email.sendTest')}
              </Button>
            ) : null}
            {open ? (
              <>
                <Button disabled={busy || !draft.templateId} onClick={() => void save()} data-testid="email-save">
                  <Icon icon={Save} size="sm" />
                  {t('marketing.post.saveDraft')}
                </Button>
                <Button disabled={busy || !draft.templateId || missingAddress !== null} onClick={() => void send(false)} data-testid="email-send-now">
                  <Icon icon={Send} size="sm" />
                  {t('marketing.email.sendNow')}
                </Button>
                <Button variant="primary" disabled={busy || !draft.templateId || !draft.at || missingAddress !== null} onClick={() => void send(true)} data-testid="email-schedule">
                  <Icon icon={CalendarClock} size="sm" />
                  {t('marketing.post.schedule')}
                </Button>
              </>
            ) : null}
            {c && (c.status === 'scheduled' || c.status === 'sending') ? (
              <Button onClick={pause} data-testid="email-pause">
                <Icon icon={Pause} size="sm" />
                {t('marketing.email.pause')}
              </Button>
            ) : null}
            {c && c.status === 'paused' ? (
              <Button variant="primary" onClick={resume} data-testid="email-resume">
                <Icon icon={Play} size="sm" />
                {t('marketing.email.resume')}
              </Button>
            ) : null}
            {c && (c.status === 'scheduled' || c.status === 'sending' || c.status === 'paused') ? (
              <Button variant="danger" onClick={cancel} data-testid="email-cancel">
                <Icon icon={Ban} size="sm" />
                {t('marketing.email.cancel')}
              </Button>
            ) : null}
            {c && c.status === 'sent' ? (
              <Button onClick={resend} data-testid="email-resend">
                <Icon icon={RotateCcw} size="sm" />
                {t('marketing.email.resend')}
              </Button>
            ) : null}
          </>
        }
      />
      {isNew ? (
        body
      ) : (
        <ReadState query={campaign} empty={() => false} icon={Mail} emptyTitle="" testId="email">
          {() => body}
        </ReadState>
      )}
      {c && !isNew ? <TestSendDialog open={testing} campaignId={c.id} onClose={() => setTesting(false)} /> : null}
      {c && !isNew ? (
        <Dialog open={deleting} onOpenChange={setDeleting}>
          <DialogContent
            title={deletable ? t('marketing.email.delete') : t('marketing.email.cantDelete')}
            description={deletable ? t('marketing.email.deleteDraft') : c.status === 'paused' ? t('marketing.email.cantDeletePaused') : GOING.includes(c.status) ? t('marketing.email.cantDeleteGoing') : t('marketing.email.cantDeleteSent')}
            closeLabel={t('shell.close')}
          >
            <div className="flex justify-end gap-2">
              {deletable ? (
                <>
                  <Button variant="ghost" onClick={() => setDeleting(false)}>
                    {t('records.cancel')}
                  </Button>
                  <Button variant="danger" disabled={busy} onClick={() => void remove()} data-testid="email-delete-confirm">
                    {t('marketing.email.delete')}
                  </Button>
                </>
              ) : (
                <Button onClick={() => setDeleting(false)} data-testid="email-delete-close">
                  {t('shell.close')}
                </Button>
              )}
            </div>
          </DialogContent>
        </Dialog>
      ) : null}
    </div>
  );
}

const MAX_TEST = 5;

function TestSendDialog({ open, campaignId, onClose }: { open: boolean; campaignId: string; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const { session } = useSession();
  const me = useToolQuery('users.get', open && session?.userId ? { id: session.userId } : null);
  const [to, setTo] = useState<string | null>(null);
  const [contactId, setContactId] = useState<string | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const shown = to ?? me.data?.email ?? '';
  const addresses = shown
    .split(/[\s,;]+/)
    .map((x) => x.trim())
    .filter(Boolean);
  const close = () => {
    setTo(null);
    setError(null);
    onClose();
  };
  const send = async () => {
    setError(null);
    const out = await act({
      tool: 'email-campaigns.send-test',
      input: { id: campaignId, ...(addresses.length ? { to: addresses } : {}), ...(contactId ? { contactId } : {}) },
      done: (r) => t('marketing.email.testSent', { count: r.emails.length }),
      refresh: [],
      undoable: false,
      onError: (caught) => {
        setError(caught);
        return true;
      },
    });
    if (out) close();
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : close())}>
      <DialogContent title={t('marketing.email.sendTest')} closeLabel={t('shell.close')} data-testid="email-test-dialog">
        <div className="flex flex-col gap-3">
          {error && !error.fieldMessage('to') ? <Notice tone="danger" title={error.message} /> : null}
          <FieldRow label={t('marketing.email.testTo')} htmlFor="email-test-to" error={addresses.length > MAX_TEST ? t('marketing.email.testTooMany', { count: MAX_TEST }) : (error?.fieldMessage('to') ?? null)}>
            <Input id="email-test-to" type="email" multiple autoFocus value={shown} placeholder={t('marketing.email.testToYou')} onChange={(e) => setTo(e.target.value)} data-testid="email-test-to" />
          </FieldRow>
          <FieldRow label={t('marketing.email.testAs')} htmlFor="email-test-contact">
            <RecordPicker id="email-test-contact" kind={contactKind} value={contactId} onChange={(id) => setContactId(id)} label={t('marketing.email.testAs')} clearable />
          </FieldRow>
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={close}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={addresses.length > MAX_TEST} onClick={() => void send()} data-testid="email-test-submit">
              <Icon icon={Send} size="sm" />
              {t('marketing.email.sendTestNow')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

function Preview({ id }: { id: string }) {
  const { t, format } = useApp();
  const api = useApi();
  const [device, setDevice] = useState<'desktop' | 'mobile'>('desktop');
  const [shown, setShown] = useState<{ html: string; recipients: number; subject: string; spam: { score: number; warnings: { message: string }[] } | null } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const load = async (d = device) => {
    setError(null);
    try {
      setShown(await api.call('email-campaigns.preview', { id, device: d }));
    } catch (caught) {
      setError(errorOf(caught).message);
    }
  };
  return (
    <Card
      title={t('marketing.email.preview')}
      actions={
        <>
          <Select
            value={device}
            onValueChange={(v) => {
              setDevice(v as 'desktop' | 'mobile');
              if (shown) void load(v as 'desktop' | 'mobile');
            }}
          >
            <SelectTrigger className="w-28" aria-label={t('marketing.email.device')}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="desktop">{t('marketing.email.desktop')}</SelectItem>
              <SelectItem value="mobile">{t('marketing.email.mobile')}</SelectItem>
            </SelectContent>
          </Select>
          <Button size="sm" onClick={() => void load()} data-testid="email-preview">
            <Icon icon={Eye} size="sm" />
            {t('marketing.email.showPreview')}
          </Button>
        </>
      }
    >
      {error || shown ? (
        <div className="flex flex-col gap-2 p-3">
          {error ? <Notice tone="danger" title={error} /> : null}
          {shown ? (
            <>
              <p className="text-body text-text-muted">
                {t('marketing.email.recipients', { count: format.number(shown.recipients) })} · <span className="text-text">{shown.subject}</span>
              </p>
              {shown.spam?.warnings.length ? <Notice tone="warning" title={t('marketing.email.spam', { score: shown.spam.score })} description={shown.spam.warnings.map((w) => w.message).join(' · ')} /> : null}
              <iframe title={t('marketing.email.preview')} sandbox="" srcDoc={shown.html} className={device === 'mobile' ? 'h-160 w-full max-w-sm self-center rounded-md border border-border bg-surface' : 'h-160 w-full rounded-md border border-border bg-surface'} data-testid="email-preview-frame" />
            </>
          ) : null}
        </div>
      ) : null}
    </Card>
  );
}

function AbTestCard({ campaign, open, onError, templates }: { campaign: EmailCampaign; open: boolean; onError: (e: ToolCallError) => boolean; templates: Named[] }) {
  const { t } = useApp();
  const act = useAct();
  const ab = campaign.abTest;
  const [on, setOn] = useState(ab !== null);
  const [subject, setSubject] = useState(ab?.variant.subject ?? '');
  const subjectField = useRef<HTMLInputElement | null>(null);
  const subjectNow = useRef(subject);
  subjectNow.current = subject;
  const [templateId, setTemplateId] = useState(ab?.variant.templateId ?? '');
  const [percent, setPercent] = useState(ab?.testPercent ?? 20);
  const [hours, setHours] = useState(ab?.waitHours ?? 4);
  const [judgeBy, setJudgeBy] = useState<'opens' | 'clicks'>(ab?.judgeBy ?? 'opens');
  const apply = (variant: object | null) =>
    void act({
      tool: 'email-campaigns.ab-test.set',
      input: variant === null ? { id: campaign.id, variant: null } : { id: campaign.id, variant, testPercent: percent, waitHours: hours, judgeBy },
      done: () => (variant === null ? t('marketing.ab.removed') : t('marketing.ab.saved')),
      refresh: [...CAMPAIGN_READS],
      onError,
    });
  return (
    <Card title={t('marketing.ab.title')} actions={ab ? <Badge tone={ab.status === 'failed' ? 'danger' : 'accent'}>{t(`marketing.ab.status.${ab.status}` as MessageKey)}</Badge> : null}>
      <div className="flex flex-col gap-3 p-3" data-testid="ab-test">
        <label className="flex items-center gap-2 text-body text-text-secondary">
          <Switch
            checked={on}
            disabled={!open}
            onCheckedChange={(next) => {
              setOn(next);
              if (!next && ab) apply(null);
            }}
            data-testid="ab-on"
          />
          {t('marketing.ab.describe')}
        </label>
        {on ? (
          <div className="grid gap-3 sm:grid-cols-2">
            <div className="flex flex-col gap-1">
              <Label htmlFor="ab-subject">{t('marketing.ab.subject')}</Label>
              <div className="flex items-center gap-1">
                <Input ref={subjectField} id="ab-subject" className="flex-1" value={subject} readOnly={!open} onChange={(e) => setSubject(e.target.value)} data-testid="ab-subject" />
                {open ? (
                  <WriteWithAi
                    compact
                    adapter={lineAdapter(
                      () => subjectField.current,
                      () => subjectNow.current,
                      (next) => {
                        subjectNow.current = next;
                        setSubject(next);
                      },
                    )}
                    example={t('marketing.email.writeAiSubject')}
                    place={{ kind: 'email-subject' }}
                    testId="ab-subject-write-ai"
                  />
                ) : null}
              </div>
            </div>
            <div className="flex flex-col gap-1">
              <Label htmlFor="ab-template">{t('marketing.ab.template')}</Label>
              <Select value={templateId || NONE} disabled={!open} onValueChange={(v) => setTemplateId(v === NONE ? '' : v)}>
                <SelectTrigger id="ab-template">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value={NONE}>{t('marketing.ab.sameTemplate')}</SelectItem>
                  {templates.map((x) => (
                    <SelectItem key={x.id} value={x.id}>
                      {x.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
            <div className="flex flex-col gap-1">
              <Label htmlFor="ab-percent">{t('marketing.ab.percent')}</Label>
              <Input id="ab-percent" type="number" min={2} max={100} value={percent} readOnly={!open} onChange={(e) => setPercent(Number(e.target.value) || 2)} />
            </div>
            <div className="flex flex-col gap-1">
              <Label htmlFor="ab-hours">{t('marketing.ab.hours')}</Label>
              <Input id="ab-hours" type="number" min={1} value={hours} readOnly={!open} onChange={(e) => setHours(Number(e.target.value) || 1)} />
            </div>
            <div className="flex flex-col gap-1">
              <Label htmlFor="ab-judge">{t('marketing.ab.judgeBy')}</Label>
              <Select value={judgeBy} disabled={!open} onValueChange={(v) => setJudgeBy(v as 'opens' | 'clicks')}>
                <SelectTrigger id="ab-judge">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="opens">{t('marketing.ab.opens')}</SelectItem>
                  <SelectItem value="clicks">{t('marketing.ab.clicks')}</SelectItem>
                </SelectContent>
              </Select>
            </div>
            {open ? (
              <div className="flex items-end justify-end">
                <Button variant="primary" disabled={!subject.trim() && !templateId} onClick={() => apply({ ...(subject.trim() ? { subject: subject.trim() } : {}), ...(templateId ? { templateId } : {}) })} data-testid="ab-save">
                  {t('marketing.ab.save')}
                </Button>
              </div>
            ) : null}
            {ab?.winner ? <p className="text-body sm:col-span-2">{t('marketing.ab.winner', { version: ab.winner.toUpperCase() })}</p> : null}
          </div>
        ) : null}
      </div>
    </Card>
  );
}

type ResultEvent = 'opened' | 'clicked' | 'bounced' | 'unsubscribed' | 'not-opened';
const LISTED: readonly string[] = ['opened', 'clicked', 'bounced', 'unsubscribed'];

const IN_FLIGHT: readonly string[] = ['scheduled', 'queued', 'running'];
const COUNTING_FOR_MS = 60 * 60_000;
const RESULTS_POLL_MS = 4_000;
const RESULTS_POLL_FOR_MS = 15 * 60_000;

type Results = ToolOutput<'email-campaigns.results.get'>;

function resultsState(r: Results, sentAt: string | null): 'sending' | 'counting' | null {
  if (r.sends.some((s) => IN_FLIGHT.includes(s.status) && s.waitingFor === null)) return 'sending';
  const reported = (r.delivered.count ?? 0) + (r.bounced.count ?? 0);
  const recent = sentAt !== null && Date.now() - Date.parse(sentAt) < COUNTING_FOR_MS;
  return r.sent > reported && recent ? 'counting' : null;
}

const FIGURE_LABEL = { delivered: 'marketing.results.delivered', opened: 'marketing.results.opened', clicked: 'marketing.results.clicked', bounced: 'marketing.results.bounced', unsubscribed: 'marketing.results.unsubscribed', complained: 'marketing.results.complained' } as const;

function ResultsCard({ id, sentAt }: { id: string; sentAt: string | null }) {
  const { t, format } = useApp();
  const api = useApi();
  const results = useToolQuery('email-campaigns.results.get', { id });
  const [behind, setBehind] = useState<{ event: ResultEvent; url?: string } | null>(null);
  const state = results.data ? resultsState(results.data, sentAt) : null;
  const moving = state === 'sending' || (results.data?.sends.some((s) => s.status === 'waiting') ?? false);
  useEffect(() => {
    if (state === null && !moving) return;
    const began = Date.now();
    const timer = window.setInterval(() => {
      if (Date.now() - began > RESULTS_POLL_FOR_MS) return window.clearInterval(timer);
      api.cache.invalidate('email-campaigns.results.get', ...(moving ? CAMPAIGN_READS : []));
    }, RESULTS_POLL_MS);
    return () => window.clearInterval(timer);
  }, [api, state, moving]);
  const pct = (r: number | null) => (r === null ? t('marketing.results.notTracked') : `${format.number(Math.round(r * 1000) / 10)}%`);
  const figures = ['delivered', 'opened', 'clicked', 'bounced', 'unsubscribed', 'complained'] as const;
  const rateOf = (r: Results, f: (typeof figures)[number]): string => {
    if (f === 'delivered' && state !== null) return t(state === 'sending' ? 'marketing.results.sending' : 'marketing.results.counting');
    const rate = r[f].rate;
    if (rate !== null) return `${format.number(Math.round(rate * 1000) / 10)}%`;
    const untracked = r.delivered.count ? (f === 'opened' && !r.openTracking) || (f === 'clicked' && !r.clickTracking) : false;
    return untracked ? t('marketing.results.notTracked') : '—';
  };
  return (
    <Card title={t('marketing.results.title')}>
      <div className="p-3">
        <ReadState query={results} empty={() => false} icon={Mail} emptyTitle="" testId="email-results">
          {(r) => (
            <div className="flex flex-col gap-3">
              {state === 'counting' ? (
                <p className="text-small text-text-muted" data-testid="email-results-counting">
                  {t('marketing.results.waitingReports', { count: format.number(r.sent - (r.delivered.count ?? 0) - (r.bounced.count ?? 0)) })}
                </p>
              ) : null}
              <div className="grid grid-cols-2 gap-2 sm:grid-cols-3" data-testid="email-figures">
                {figures.map((f) => {
                  const inner = (
                    <>
                      <p className="text-small text-text-muted">{t(FIGURE_LABEL[f])}</p>
                      <p className="font-mono text-mono text-text">{r[f].count === null ? '—' : format.number(r[f].count)}</p>
                      <p className="text-small text-text-muted">{rateOf(r, f)}</p>
                    </>
                  );
                  return LISTED.includes(f) && r[f].count !== null ? (
                    <button key={f} type="button" className="rounded-md border border-border p-2 text-start hover:bg-hover" onClick={() => setBehind({ event: f as ResultEvent })} aria-label={t('marketing.results.whoLabel', { result: t(FIGURE_LABEL[f]) })} data-testid={`email-figure-${f}`}>
                      {inner}
                    </button>
                  ) : (
                    <div key={f} className="rounded-md border border-border p-2">
                      {inner}
                    </div>
                  );
                })}
              </div>
              {r.openTracking ? (
                <Button size="sm" variant="ghost" className="self-start" onClick={() => setBehind({ event: 'not-opened' })} data-testid="email-not-opened">
                  {t('marketing.results.notOpenedWho')}
                </Button>
              ) : null}
              {r.sends.map((s) => (
                <p key={s.jobId} className="text-small text-text-muted">
                  {t('marketing.results.send', { done: format.number(s.done), total: format.number(s.total), skipped: format.number(s.skipped), failed: format.number(s.failed) })}
                  {s.waitingFor ? ` · ${s.waitingFor.detail}` : ''}
                </p>
              ))}
              {r.versions.length ? (
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead>{t('marketing.results.version')}</TableHead>
                      <TableHead>{t('marketing.email.subject')}</TableHead>
                      <TableHead className="text-end">{t('marketing.results.opened')}</TableHead>
                      <TableHead className="text-end">{t('marketing.results.clicked')}</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {r.versions.map((v) => (
                      <TableRow key={v.version}>
                        <TableCell>
                          {v.version.toUpperCase()} {v.winner ? <Badge tone="success">{t('marketing.ab.won')}</Badge> : null}
                        </TableCell>
                        <TableCell>{v.subject}</TableCell>
                        <TableCell className="text-end">
                          <Mono>{pct(v.openRate)}</Mono>
                        </TableCell>
                        <TableCell className="text-end">
                          <Mono>{pct(v.clickRate)}</Mono>
                        </TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              ) : null}
              {r.links.length ? (
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead>{t('marketing.results.link')}</TableHead>
                      <TableHead className="text-end">{t('marketing.results.clicks')}</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {r.links.map((l) => (
                      <TableRow key={l.url} tabIndex={0} className="cursor-pointer" onClick={() => setBehind({ event: 'clicked', url: l.url })} onKeyDown={(e) => {
                        if (e.key === 'Enter') setBehind({ event: 'clicked', url: l.url });
                      }} data-testid={`email-link-${l.url}`}>
                        <TableCell>
                          <Mono>{l.url}</Mono>
                        </TableCell>
                        <TableCell className="text-end">
                          <Mono>{format.number(l.clicks)}</Mono>
                        </TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              ) : null}
            </div>
          )}
        </ReadState>
      </div>
      <ResultContacts id={id} behind={behind} onClose={() => setBehind(null)} />
    </Card>
  );
}

function ResultContacts({ id, behind, onClose }: { id: string; behind: { event: ResultEvent; url?: string } | null; onClose: () => void }) {
  const { t, format } = useApp();
  const navigate = useNavigate();
  const { subAccountId } = useParams({ strict: false });
  const found = useToolQuery('email-campaigns.results.contacts', behind ? { id, event: behind.event, ...(behind.url ? { url: behind.url } : {}) } : null);
  const [tagging, setTagging] = useState(false);
  const ids = found.data?.contactIds ?? [];
  const SHOWN = 200;
  return (
    <>
      <Dialog open={behind !== null && !tagging} onOpenChange={(o) => (o ? null : onClose())}>
        <DialogContent title={behind ? t(`marketing.results.who.${behind.event}` as MessageKey) : ''} {...(behind?.url ? { description: behind.url } : {})} closeLabel={t('shell.close')} data-testid="result-contacts">
          <ReadState query={found} empty={(d) => d.contactIds.length === 0 && !d.expired} icon={Mail} emptyTitle={t('marketing.results.noOne')} testId="result-contacts">
            {(d) => (
              <div className="flex flex-col gap-3">
                {d.expired ? <Notice title={t('marketing.results.detailExpired')} data-testid="result-contacts-expired" /> : null}
                {ids.length ? (
                  <>
                    <p className="text-small text-text-muted">{t('marketing.results.count', { count: format.number(ids.length) })}</p>
                    <ul className="flex max-h-80 flex-col divide-y divide-border overflow-y-auto rounded-md border border-border" data-testid="result-contacts-list">
                      {ids.slice(0, SHOWN).map((contactId) => (
                        <li key={contactId}>
                          <button
                            type="button"
                            className="flex h-row w-full items-center px-2 text-start text-body hover:bg-hover"
                            onClick={() => {
                              if (subAccountId) void navigate({ to: '/s/$subAccountId/contacts/$recordId', params: { subAccountId, recordId: contactId } });
                            }}
                          >
                            <ContactName id={contactId} />
                          </button>
                        </li>
                      ))}
                    </ul>
                    {ids.length > SHOWN ? <p className="text-small text-text-muted">{t('marketing.more', { count: ids.length - SHOWN })}</p> : null}
                    <div className="flex justify-end">
                      <Button onClick={() => setTagging(true)} data-testid="result-contacts-tag">
                        <Icon icon={Tags} size="sm" />
                        {t('marketing.results.tagThem')}
                      </Button>
                    </div>
                  </>
                ) : null}
              </div>
            )}
          </ReadState>
        </DialogContent>
      </Dialog>
      <BulkDialog
        kind={contactKind}
        choice={tagging ? 'tags.add' : null}
        selection={tagging ? { ids } : null}
        onClose={() => {
          setTagging(false);
          onClose();
        }}
      />
    </>
  );
}
