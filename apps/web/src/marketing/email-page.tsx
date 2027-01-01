// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Dialog, DialogContent, FieldRow, Icon, Input, Label, Mono, Notice, PageHeader, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea } from '@mados/ui';
import { sameValue } from '@mados/shared';
import { useNavigate, useParams } from '@tanstack/react-router';
import { ArrowLeft, Ban, CalendarClock, Eye, FlaskConical, Mail, Pause, PencilLine, Play, RotateCcw, Save, Send, Tags, Trash2 } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { DateTimeInput, ZoneNote } from '../shared/date-input.tsx';
import { useApi, useOptionalApi, useSession, useToolQuery } from '../api/api-context.tsx';
import { RecordPicker } from '../shared/record-picker.tsx';
import { MergeFieldPicker, UnknownMergeFields, useMergeCheck, withMergeField } from '../shared/merge-fields.tsx';
import type { ToolCallError } from '../api/tools.ts';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { ContactName, ReadState, blocksIn, errorOf, useAct, useIntent } from '../money/common.tsx';
import { TEMPLATE_READS, type Template } from '../money/email/templates-page.tsx';
import { ConfirmDialog } from '../money/payments/list-parts.tsx';
import { lineAdapter } from '../money/email/write-adapters.ts';
import { WriteWithAi, textareaAdapter } from '../shared/write-with-ai.tsx';
import { contactKind } from '../records/kinds.ts';
import { NotDone } from '../records/list/not-done.tsx';
import { BulkDialog } from '../records/list/bulk-actions.tsx';
import { ModulePage } from '../pages/module-page.tsx';
import { useDraft, useFormKey, withServer } from '../shared/drafts.ts';
import { EMAIL_LIST_READS } from './email-list.tsx';
import { ApprovalBadge, ApprovalCard, ApprovalRequired, EmailStatusBadge, useZone, useZonedFormat } from './common.tsx';
import { AudienceCard, SenderSelect, TemplateSelect, audienceDraft, audienceInput, emptyAudience, type AudienceDraft, type Named } from './email-parts.tsx';
import { CAMPAIGN_READS, NOT_GONE, type ApprovalRequest, type ApprovalState, type CampaignStatus, type SentTo } from './types.ts';
import { EMAIL_TEMPLATES, ListedPicker } from '../shared/listed-picker.tsx';

type JudgeBy = 'opens' | 'clicks' | 'replies';

const isPlain = (document: unknown): boolean => {
  const [only, ...more] = blocksIn(document);
  return more.length === 0 && only?.type === 'text' && only.props?.['plain'] === true;
};

interface AbTest {
  variant: { subject: string | null; previewText: string | null; templateId: string | null; templateName: string | null };
  testPercent: number;
  waitHours: number;
  judgeBy: JudgeBy;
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
  sentTo?: SentTo;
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
  at: string | null;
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
  at: null,
  batch: false,
  batchSize: 500,
  batchMinutes: 60,
};

const WEEK = [1, 2, 3, 4, 5, 6, 0] as const;

function draftOf(c: EmailCampaign): Draft {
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
    at: c.scheduledAt,
  };
}

const subjectOfTemplate = new Map<string, string>();

const GOING: readonly CampaignStatus[] = ['scheduled', 'sending', 'paused', 'publishing'];

export function EmailCampaignScreen() {
  const { subAccountId, campaignId } = useParams({ strict: false });
  const api = useOptionalApi();
  const { key, becomes } = useFormKey(`${String(subAccountId)}:${String(campaignId)}`);
  if (!api || !subAccountId || !campaignId) return <ModulePage module="marketing" />;
  return <EmailCampaignPage key={key} subAccountId={subAccountId} campaignId={campaignId} onMade={(id) => becomes(`${subAccountId}:${id}`)} />;
}

function EmailCampaignPage({ subAccountId, campaignId, onMade }: { subAccountId: string; campaignId: string; onMade: (id: string) => void }) {
  const { t, format } = useApp();
  const navigate = useNavigate();
  const api = useApi();
  const act = useAct();
  const zone = useZone();
  const zf = useZonedFormat(zone);
  const isNew = campaignId === 'new';
  const campaign = useToolQuery('email-campaigns.get', isNew ? null : { id: campaignId });
  const kept = useDraft<Draft>('email-campaign-new');
  const [draft, setDraft] = useState<Draft>(() => (isNew ? (kept.start ?? blank) : blank));
  const server = useRef(blank);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [scheduling, setScheduling] = useState(false);
  const [spam, setSpam] = useState<{ score: number; warnings: { message: string }[] } | null>(null);
  const merge = useMergeCheck();
  const [deadButton, setDeadButton] = useState<{ message: string; templateId: string | null } | null>(null);
  const pendingLater = useRef(false);
  const [made, setMade] = useState<string | null>(null);
  const [testing, setTesting] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [confirming, setConfirming] = useState<{ what: 'send' | 'resend'; id: string; count: number } | null>(null);
  const resending = useIntent();
  const [published, setPublished] = useState(0);
  const c = campaign.data;
  const scheduled = c?.status === 'scheduled';
  const open = isNew || (c !== undefined && NOT_GONE.includes(c.status) && !scheduled && !c.sentTo?.count);
  const variantTemplateId = c?.abTest?.variant.templateId ?? null;
  const template = useToolQuery('email-templates.get', open && draft.templateId ? { id: draft.templateId } : null).data;
  const variantTemplate = useToolQuery('email-templates.get', open && variantTemplateId ? { id: variantTemplateId } : null).data;
  const unpublished = [template, variantTemplate].filter((x) => x !== undefined).filter((x) => x.draft !== null);
  const deletable = c !== undefined && !GOING.includes(c.status) && c.status !== 'sent';
  useEffect(() => {
    if (!c) return;
    const was = server.current;
    const now = draftOf(c);
    server.current = now;
    setDraft((d) => {
      const next = withServer(d, was, now);
      return open ? next : { ...now, at: next.at };
    });
  }, [c, open]);
  const templateSubject = template?.subject;
  useEffect(() => {
    const was = subjectOfTemplate.get(campaignId);
    if (was === undefined || templateSubject === undefined || templateSubject === was || (!isNew && !c)) return;
    subjectOfTemplate.delete(campaignId);
    setDraft((d) => (d.subject === was ? { ...d, subject: templateSubject } : d));
  }, [campaignId, isNew, c, templateSubject]);
  const set = (change: Partial<Draft>) => (scheduling ? undefined : setDraft((d) => ({ ...d, ...change })));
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
  const fail = (e: ToolCallError) => {
    setError(e);
    return true;
  };

  const input = (d: Draft) => ({
    templateId: d.templateId,
    name: d.name.trim(),
    subject: d.subject,
    previewText: d.previewText,
    from: d.from || null,
    fromName: d.fromName.trim() || null,
    replyTo: d.replyTo.trim() || null,
    sendWindow: d.windowOn ? { days: d.days, from: d.windowFrom, to: d.windowTo } : null,
    recipientTimeZone: d.recipientTimeZone,
    audience: audienceInput(d),
    notes: d.notes,
    scheduledAt: d.at,
  });

  const openCampaign = (id: string) => {
    if (isNew) onMade(id);
    void navigate({ to: '/s/$subAccountId/marketing/emails/$campaignId', params: { subAccountId, campaignId: id }, replace: true });
  };

  const hold = (r: EmailCampaign) => api.cache.update<EmailCampaign>('email-campaigns.get', (held) => (held.id === r.id ? { ...held, ...r } : held));

  const save = async (openPage = true, picked?: { templateId: string; subject?: string | undefined }): Promise<string | null> => {
    setError(null);
    const sent: Draft = { ...draft, templateId: picked?.templateId ?? draft.templateId, subject: picked?.subject ?? draft.subject };
    const apply = () => {
      const { batch, batchSize, batchMinutes } = server.current;
      server.current = { ...sent, batch, batchSize, batchMinutes };
    };
    const took = (r: EmailCampaign) => {
      apply();
      hold(r);
    };
    if (isNew && made === null) {
      const created = await act({ tool: 'email-campaigns.create', input: input(sent), apply, done: () => t('marketing.email.saved'), refresh: [...CAMPAIGN_READS], onError: fail });
      if (!created) return null;
      kept.clear();
      api.cache.set(`email-campaigns.get ${JSON.stringify({ id: created.id })}`, created);
      if (openPage) openCampaign(created.id);
      else setMade(created.id);
      return created.id;
    }
    const id = isNew ? made : (c?.id ?? null);
    if (id === null) return null;
    if (!isNew && !open) return id;
    const done = await act({ tool: 'email-campaigns.update', input: { id, ...input(sent) }, apply: took, done: () => t('marketing.email.saved'), refresh: [...CAMPAIGN_READS], onError: fail });
    if (done && isNew && openPage) openCampaign(id);
    return done ? id : null;
  };

  const toEditor = async (id: string, templateId: string, subject: string | null) => {
    const before = await api.call('email-templates.get', { id: templateId }).catch(() => null);
    if (before && before.subject === subject) subjectOfTemplate.set(id, subject);
    else subjectOfTemplate.delete(id);
    void navigate({
      to: '/s/$subAccountId/email-templates/$templateId',
      params: { subAccountId, templateId },
      state: (prev) => ({ ...prev, backTo: { href: `/s/${subAccountId}/marketing/emails/${id}`, label: t('marketing.email.backToCampaign') } }),
    });
  };

  const openEditor = async (templateId: string, subject?: string) => {
    const id = open ? await save(false, { templateId, subject }) : (c?.id ?? null);
    if (id) await toEditor(id, templateId, subject ?? draft.subject);
  };

  const reviewChanges = async (templateId: string) => {
    const id = await save(false);
    if (id) await toEditor(id, templateId, templateId === draft.templateId ? draft.subject : null);
  };

  const publish = async (shown: Template) => {
    setBusy(true);
    try {
      const latest = await api.call('email-templates.get', { id: shown.id });
      if (latest.draft && latest.draft.version === latest.version) {
        if (latest.id === draft.templateId && latest.subject === draft.subject) subjectOfTemplate.set(campaignId, latest.subject);
        const { name, subject, document } = latest.draft;
        const done = await act({ tool: 'email-templates.update', input: { id: latest.id, name, subject, document: blocksIn(document) }, done: (r) => t('money.email.saved', { version: r.version }), refresh: TEMPLATE_READS, onError: fail });
        if (done) setPublished((n) => n + 1);
      } else api.cache.invalidate(...TEMPLATE_READS);
    } catch (caught) {
      setError(errorOf(caught));
    } finally {
      setBusy(false);
    }
  };

  const start = async (id: string, at: string | null) => {
    const sent = await act({
      tool: 'email-campaigns.schedule',
      input: { id, ...(at ? { at } : {}), ...(draft.batch ? { batch: { size: draft.batchSize, everyMinutes: draft.batchMinutes } } : {}) },
      done: (r) => t(r.approval === 'requested' ? 'marketing.approval.sent' : at ? 'marketing.email.scheduled' : 'marketing.email.sending'),
      refresh: [...CAMPAIGN_READS, 'email-campaigns.results.get'],
      undoable: false,
      apply: hold,
      onError: fail,
    });
    if (sent) setSpam(sent.spam);
    if (isNew) openCampaign(id);
  };

  const ask = async (what: 'send' | 'resend', id: string) => {
    setError(null);
    try {
      const count = what === 'send' ? (await api.call('email-campaigns.preview', { id })).recipients : (await api.call('email-campaigns.results.contacts', { id, event: 'not-opened' })).contactIds.length;
      setConfirming({ what, id, count });
    } catch (caught) {
      setError(errorOf(caught));
    }
  };

  const during = async (work: () => Promise<unknown>, schedules = false) => {
    setBusy(true);
    setScheduling(schedules);
    try {
      await work();
    } finally {
      setBusy(false);
      setScheduling(false);
    }
  };

  const send = (later: boolean, anyway = false) =>
    during(async () => {
      const id = await save(false);
      if (!id) return;
      if (!anyway && (await merge.stops({ texts: [draft.subject, draft.previewText], ...(draft.templateId ? { emailTemplateId: draft.templateId } : {}) }))) {
        pendingLater.current = later;
        return;
      }
      merge.clear();
      const checked = await Promise.all([draft.templateId, variantTemplateId].map(async (templateId) => (templateId ? api.call('email.spam-check', { templateId }).catch(() => null) : null)));
      const which = checked.findIndex((check) => check?.warnings.some((w) => w.code === 'button-link'));
      const dead = checked[which]?.warnings.find((w) => w.code === 'button-link');
      setDeadButton(dead ? { message: dead.message, templateId: which === 0 ? draft.templateId : null } : null);
      if (dead) return;
      if (!later) return ask('send', id);
      if (draft.at) await start(id, draft.at);
    }, later);

  const confirmed = () =>
    during(async () => {
      if (!confirming) return;
      if (confirming.what === 'send') {
        if (sameValue(input(draft), input(server.current)) || (await save(false)) !== null) await start(confirming.id, null);
      } else await act({ tool: 'email-campaigns.resend', input: { id: confirming.id }, intent: resending, done: (r) => t(r.approval === 'requested' ? 'marketing.approval.sent' : 'marketing.email.resent'), refresh: [...CAMPAIGN_READS, 'email-campaigns.results.get', 'email-campaigns.results.contacts'], undoable: false, onError: fail });
      setConfirming(null);
    });

  const move = (at: string) =>
    during(() => act({ tool: 'campaigns.reschedule', input: { id: campaignId, scheduledAt: at }, done: (r) => (r.approval === 'requested' ? t('marketing.approval.sent') : t('marketing.moved', { when: zf.dateTime(new Date(at)) })), refresh: [...CAMPAIGN_READS], undoable: false, onError: fail }));

  const editCopy = () =>
    during(async () => {
      const stopped = await act({ tool: 'email-campaigns.cancel', input: { id: campaignId }, done: () => t('marketing.email.cancelled'), refresh: [...EMAIL_LIST_READS], undoable: false, onError: fail });
      if (!stopped || stopped.sends.some((x) => x.done > 0)) return;
      const copy = await act({ tool: 'email-campaigns.duplicate', input: { id: campaignId }, done: () => t('marketing.emails.duplicated'), refresh: [...EMAIL_LIST_READS], undoable: false, onError: fail });
      if (copy) openCampaign(copy.id);
    });
  const cancel = () => void act({ tool: 'email-campaigns.cancel', input: { id: campaignId }, done: () => t('marketing.email.cancelled'), refresh: [...CAMPAIGN_READS], undoable: false, onError: fail });
  const pause = () => void act({ tool: 'email-campaigns.pause', input: { id: campaignId }, done: () => t('marketing.email.paused'), refresh: [...CAMPAIGN_READS, 'email-campaigns.results.get', 'email-campaigns.list'], undoable: false, onError: fail });
  const resume = () => void act({ tool: 'email-campaigns.resume', input: { id: campaignId }, done: () => t('marketing.email.resumed'), refresh: [...CAMPAIGN_READS, 'email-campaigns.results.get', 'email-campaigns.list'], undoable: false, onError: fail });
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
  const moveTo = scheduled && c.scheduledAt && draft.at !== c.scheduledAt ? draft.at : null;
  const body = (
    <div className="grid gap-4 px-6 py-4 lg:grid-cols-3" data-testid="email-editor">
      <div className="flex min-w-0 flex-col gap-4 lg:col-span-2">
        <ApprovalRequired error={error} />
        {error && error.code !== 'approval_required' ? <Notice tone="danger" title={error.message} data-testid="email-error" /> : null}
        {deadButton ? (
          <Notice
            tone="danger"
            title={deadButton.message}
            action={
              deadButton.templateId ? (
                <Button size="sm" onClick={() => void openEditor(draft.templateId)}>
                  {t('marketing.email.editEmail')}
                </Button>
              ) : undefined
            }
            data-testid="email-dead-button"
          />
        ) : null}
        {spam && spam.warnings.length ? <Notice tone="warning" title={t('marketing.email.spam', { score: spam.score })} description={spam.warnings.map((w) => w.message).join(' · ')} /> : null}
        {scheduled ? (
          <Notice
            tone="info"
            title={t('marketing.email.locked')}
            description={t('marketing.email.lockedHint')}
            data-testid="email-locked"
            action={
              <Button size="sm" disabled={busy} onClick={() => void editCopy()} data-testid="email-edit-copy">
                <Icon icon={PencilLine} size="sm" />
                {t('marketing.email.editCopy')}
              </Button>
            }
          />
        ) : null}
        {unpublished.map((x) => {
          const older = x.draft?.version !== x.version;
          return (
            <Notice
              key={x.id}
              tone="warning"
              title={t('marketing.email.unpublished', { name: x.name })}
              description={older ? t('marketing.email.unpublishedOlder') : t('money.email.unsavedDescription')}
              data-testid="email-unpublished"
              action={
                <Button size="sm" variant="primary" disabled={busy} onClick={() => void (older ? reviewChanges(x.id) : publish(x))} data-testid="email-publish">
                  {older ? t('marketing.email.editEmail') : t('marketing.email.publish')}
                </Button>
              }
            />
          );
        })}
        {merge.unknown ? (
          <UnknownMergeFields
            fields={merge.unknown}
            held={merge.held}
            goAhead={t('shared.mergeFields.sendAnyway')}
            onGoAhead={() => {
              merge.clear();
              void send(pendingLater.current, true);
            }}
            onBack={merge.clear}
          />
        ) : null}
        {c && !open && !scheduled ? <ResultsCard id={c.id} sentAt={c.scheduledAt} /> : null}
        {c?.status === 'failed' && open ? <NotSent id={c.id} /> : null}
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
        {c && !isNew ? <Preview key={published} id={c.id} before={async () => !open || (await save(false)) !== null} refused={error?.message ?? null} /> : null}
        {c && !isNew && (open || c.abTest) ? <AbTestCard campaign={c} open={open} onError={fail} /> : null}
      </div>
      <div className="flex min-w-0 flex-col gap-4">
        <Card title={t('marketing.post.when')}>
          <div className="flex flex-col gap-2 p-3">
            {c?.scheduledAt && !open && !scheduled ? <p className="text-body">{format.dateTime(new Date(c.scheduledAt))}</p> : null}
            {open || scheduled ? (
              <>
                <Label htmlFor="email-at">{t('marketing.post.time')}</Label>
                <DateTimeInput id="email-at" zone={zone} value={draft.at} onChange={(at) => set({ at })} data-testid="email-at" />
              </>
            ) : null}
            {open ? (
              <>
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
                {open ? null : <ZoneNote zone={zone} />}
              </div>
            ) : null}
            <label className="flex items-center gap-2 text-body text-text-secondary">
              <Switch checked={draft.recipientTimeZone} disabled={!open} onCheckedChange={(on) => set({ recipientTimeZone: on })} data-testid="email-recipient-zone" />
              {t('marketing.email.recipientZone')}
            </label>
          </div>
        </Card>
        {c && !isNew && (open || c.approvalRequest) ? <ApprovalCard campaignId={c.id} request={c.approvalRequest} contentVersion={c.contentVersion} open={open} beforeAsk={async () => (await save()) !== null} /> : null}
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
            {c ? <EmailStatusBadge item={c} /> : null}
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
                <Button disabled={busy || !draft.templateId} onClick={() => void send(false)} data-testid="email-send-now">
                  <Icon icon={Send} size="sm" />
                  {t('marketing.email.sendNow')}
                </Button>
                <Button variant="primary" disabled={busy || !draft.templateId || !draft.at} onClick={() => void send(true)} data-testid="email-schedule">
                  <Icon icon={CalendarClock} size="sm" />
                  {t('marketing.post.schedule')}
                </Button>
              </>
            ) : null}
            {scheduled ? (
              <Button variant="primary" disabled={busy || !moveTo} onClick={() => (moveTo ? void move(moveTo) : undefined)} data-testid="email-move">
                <Icon icon={CalendarClock} size="sm" />
                {t('marketing.email.move')}
              </Button>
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
              <Button disabled={busy} onClick={() => void during(() => ask('resend', campaignId))} data-testid="email-resend">
                <Icon icon={RotateCcw} size="sm" />
                {t('marketing.email.resend')}
              </Button>
            ) : null}
          </>
        }
      />
      {isNew || c ? (
        body
      ) : (
        <ReadState query={campaign} empty={() => false} icon={Mail} emptyTitle="" testId="email">
          {() => body}
        </ReadState>
      )}
      <ConfirmDialog
        open={confirming !== null}
        title={
          !confirming
            ? ''
            : confirming.count === 0
              ? t(confirming.what === 'send' ? 'marketing.email.sendNoOne' : 'marketing.email.resendNoOne')
              : t(confirming.what === 'send' ? 'marketing.email.sendConfirm' : 'marketing.email.resendConfirm', { count: format.number(confirming.count) })
        }
        {...(confirming?.count ? { description: t('marketing.email.skipsOptedOut') } : {})}
        confirm={confirming?.what === 'resend' ? t('marketing.email.resendNow') : t('marketing.email.sendNow')}
        keep={t('records.cancel')}
        tone="primary"
        busy={busy || !confirming?.count}
        onConfirm={() => void confirmed()}
        onClose={() => setConfirming(null)}
        testId="email-send"
      >
        {confirming?.what === 'send' && confirming.count > 0 ? unpublished.map((x) => <Notice key={x.id} tone="warning" title={t('marketing.email.unpublished', { name: x.name })} description={t('money.email.unsavedDescription')} />) : null}
      </ConfirmDialog>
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

function Preview({ id, before, refused }: { id: string; before: () => Promise<boolean>; refused: string | null }) {
  const { t, format } = useApp();
  const api = useApi();
  const [device, setDevice] = useState<'desktop' | 'mobile'>('desktop');
  const [shown, setShown] = useState<{ html: string; recipients: number; subject: string; spam: { score: number; warnings: { message: string }[] } | null } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [stopped, setStopped] = useState(false);
  const problem = error ?? (stopped ? refused : null);
  const load = async (d = device) => {
    setError(null);
    const saved = await before();
    setStopped(!saved);
    if (!saved) return setShown(null);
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
      {problem || shown ? (
        <div className="flex flex-col gap-2 p-3">
          {problem ? <Notice tone="danger" title={problem} /> : null}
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

function AbTestCard({ campaign, open, onError }: { campaign: EmailCampaign; open: boolean; onError: (e: ToolCallError) => boolean }) {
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
  const [picked, setPicked] = useState<JudgeBy>(ab?.judgeBy ?? 'opens');
  const first = useToolQuery('email-templates.get', campaign.templateId ? { id: campaign.templateId } : null);
  const second = useToolQuery('email-templates.get', templateId ? { id: templateId } : null);
  const plain = open && [first.data, second.data].some((one) => one && isPlain(one.document));
  const judgeBy = plain ? 'replies' : open ? picked : (ab?.judgeBy ?? picked);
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
              <ListedPicker of={EMAIL_TEMPLATES} id="ab-template" label={t('marketing.ab.template')} value={templateId || null} none={t('marketing.ab.sameTemplate')} disabled={!open} onChange={(id) => setTemplateId(id ?? '')} />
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
              <Select value={judgeBy} disabled={!open} onValueChange={(v) => setPicked(v as JudgeBy)}>
                <SelectTrigger id="ab-judge" aria-describedby={plain ? 'ab-judge-plain' : undefined}>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="opens" disabled={plain}>
                    {t('marketing.ab.opens')}
                  </SelectItem>
                  <SelectItem value="clicks" disabled={plain}>
                    {t('marketing.ab.clicks')}
                  </SelectItem>
                  <SelectItem value="replies">{t('marketing.ab.replies')}</SelectItem>
                </SelectContent>
              </Select>
              {plain ? (
                <p id="ab-judge-plain" className="text-small text-text-muted">
                  {t('marketing.ab.plain')}
                </p>
              ) : null}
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

function useSendCounts(): (s: Results['sends'][number]) => string {
  const { t, format } = useApp();
  return (s) => t('marketing.results.send', { done: format.number(s.done), total: format.number(s.total), skipped: format.number(s.skipped), failed: format.number(s.failed) });
}

function NotSent({ id }: { id: string }) {
  const { t } = useApp();
  const counts = useSendCounts();
  const sends = useToolQuery('email-campaigns.results.get', { id }).data?.sends ?? [];
  const why = sends.find((s) => s.waitingFor)?.waitingFor?.detail;
  return sends.length ? <Notice tone="danger" title={why ?? t('marketing.email.notSent')} description={sends.map(counts).join(' · ')} action={sends.map((s) => <NotDone key={s.jobId} jobId={s.jobId} count={s.skipped + s.failed} />)} data-testid="email-not-sent" /> : null;
}

function ResultsCard({ id, sentAt }: { id: string; sentAt: string | null }) {
  const { t, format } = useApp();
  const api = useApi();
  const results = useToolQuery('email-campaigns.results.get', { id });
  const [behind, setBehind] = useState<{ event: ResultEvent; url?: string } | null>(null);
  const counts = useSendCounts();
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
                {r.sales ? (
                  <div className="col-span-2 rounded-md border border-border p-2 sm:col-span-3" data-testid="email-figure-sales">
                    <p className="text-small text-text-muted">{t('marketing.results.sales')}</p>
                    <p className="font-mono text-mono text-text">{format.micros(r.sales.amountMicros, r.sales.currency)}</p>
                  </div>
                ) : null}
              </div>
              {r.openTracking ? (
                <Button size="sm" variant="ghost" className="self-start" onClick={() => setBehind({ event: 'not-opened' })} data-testid="email-not-opened">
                  {t('marketing.results.notOpenedWho')}
                </Button>
              ) : null}
              {r.sends.map((s) => (
                <p key={s.jobId} className="text-small text-text-muted">
                  {counts(s)}
                  {s.waitingFor ? ` · ${s.waitingFor.detail}` : ''}
                  <NotDone jobId={s.jobId} count={s.skipped + s.failed} />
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
                      {r.versions.some((v) => v.replied !== null) ? <TableHead className="text-end">{t('marketing.ab.replies')}</TableHead> : null}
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
                        {r.versions.some((v) => v.replied !== null) ? (
                          <TableCell className="text-end">
                            <Mono>{v.replied === null ? '–' : format.number(v.replied)}</Mono>
                          </TableCell>
                        ) : null}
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
