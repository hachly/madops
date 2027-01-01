// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, cn, Icon, Input, Menu, MenuContent, MenuItem, MenuTrigger, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Sheet, SheetContent, Skeleton, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea } from '@mados/ui';
import type { TemplateCard } from '@mados/shared/templates';
import { useNavigate, useParams } from '@tanstack/react-router';
import { ArrowDown, ArrowUp, ChevronLeft, ChevronRight, FileSignature, FileText, Link2, MoreHorizontal, Plus, Send, Trash2, UserPlus } from 'lucide-react';
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { contactKind } from '../../records/kinds.ts';
import { undoEntry } from '../../records/undo.ts';
import { IfMay } from '../../shared/may.tsx';
import { RecordPicker } from '../../shared/record-picker.tsx';
import { TemplateField } from '../../shared/templates/template-picker.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { ContactName, errorOf, useAct, useLocalDate } from '../common.tsx';
import { ListBody, ListCard, openRowDetails, SearchBox, Segments, type Segment, DateRange, rangeInput, type DayRange } from './list-parts.tsx';
import { PAYMENT_READS, TONE } from './types.ts';
import { ReadNotice } from '../../settings/access.tsx';
import { useCopyDocument } from './document-copy.ts';
import { DocumentDetail, DocumentPdf, EmptyBlanks, WithdrawDialog } from './document-detail.tsx';
import { RoleChip } from './prose-view.tsx';
import { AddressPick, useEmailPick } from './send-to.tsx';

type DocStatus = 'draft' | 'sent' | 'completed' | 'declined' | 'withdrawn' | 'expired' | 'awaiting-payment';
const DOC_STATUSES: readonly DocStatus[] = ['draft', 'sent', 'awaiting-payment', 'completed', 'declined', 'withdrawn', 'expired'];
type Role = 'signer' | 'approver' | 'viewer';
const ROLES: readonly Role[] = ['signer', 'approver', 'viewer'];

type Doc = ToolOutput<'payments.documents.list'>['documents'][number];
type Read = ToolOutput<'payments.documents.get'>;
export type Draft = Read & { draft: NonNullable<Read['draft']> };

const SAVED_ONLY = ['saved', 'shared-item'] as const;

export const DOCUMENT_READS = [...PAYMENT_READS, 'payments.documents.list', 'payments.documents.get', 'payments.documents.templates.list', 'payments.documents.templates.get', 'payments.documents.pdf'] as const;

const ALL = 'all';

export function useSendDocument(): { send: (d: Pick<Doc, 'id' | 'title' | 'recipients'>) => void; picker: ReactNode } {
  const { t } = useApp();
  const act = useAct();
  const { pick, picker } = useEmailPick();
  const send = (d: Pick<Doc, 'id' | 'title' | 'recipients'>) => {
    const toSign = d.recipients.filter((r) => r.status !== 'signed' && r.status !== 'declined');
    void pick({
      title: t('money.docDetail.sendDocument'),
      contactIds: toSign.map((r) => r.contactId),
      made: Object.fromEntries(toSign.map((r) => [r.contactId, r.email])),
      send: (to) => void act({ tool: 'payments.documents.send', input: { ids: [d.id], channels: ['email'], ...(to.length > 0 ? { to } : {}) }, done: () => t('money.document.sent', { title: d.title }), refresh: DOCUMENT_READS, undoable: false }),
    });
  };
  return { send, picker };
}

export function useEditDraft(): (d: Pick<Doc, 'id' | 'status' | 'business'>) => (() => void) | null {
  const navigate = useNavigate();
  const { subAccountId } = useParams({ strict: false });
  return (d) => (subAccountId && d.status === 'draft' && !d.business?.signedAt ? () => void navigate({ to: '/s/$subAccountId/payments/documents/$documentId', params: { subAccountId, documentId: d.id } }) : null);
}

export function DocumentsList({ creating, onNew, onClosed }: { creating: boolean; onNew: () => void; onClosed: () => void }) {
  const { t, format } = useApp();
  const act = useAct();
  const localDate = useLocalDate();
  const [status, setStatus] = useState<typeof ALL | DocStatus>(ALL);
  const [query, setQuery] = useState('');
  const [range, setRange] = useState<DayRange>({ from: '', to: '' });
  const [viewing, setViewing] = useState<Doc | null>(null);
  const [detail, setDetail] = useState<string | null>(null);
  const [withdrawing, setWithdrawing] = useState<Doc | null>(null);
  const [cursors, setCursors] = useState<(string | undefined)[]>([undefined]);
  const cursor = cursors[cursors.length - 1];
  useEffect(() => setCursors([undefined]), [status, query, range]);
  const list = useToolQuery('payments.documents.list', {
    ...(status === ALL ? {} : { status }),
    ...(query === '' ? {} : { query }),
    ...rangeInput(range),
    ...(cursor === undefined ? {} : { cursor }),
  });
  const counts = list.data?.counts;
  const { send, picker } = useSendDocument();
  const remind = (d: Doc) => void act({ tool: 'payments.documents.remind', input: { id: d.id }, done: (out) => t('money.docDetail.reminded', { n: out.reminded }), refresh: DOCUMENT_READS, undoable: false });
  const copyDocument = useCopyDocument();
  const clone = (d: Doc) => void copyDocument(d.id);
  const editDraft = useEditDraft();
  const last = (d: Doc) => d.history.reduce<string | null>((at, h) => (at === null || h.at > at ? h.at : at), null);
  const views: readonly (typeof ALL | DocStatus)[] = [ALL, ...DOC_STATUSES];
  const segments: Segment<typeof ALL | DocStatus>[] = views.map((s) => ({
    id: s,
    label: s === ALL ? t('money.payments.all') : t(`money.document.status.${s}` as MessageKey),
    ...(counts ? { count: s === ALL ? Object.values(counts).reduce((a, b) => a + b, 0) : counts[s] } : {}),
  }));
  const filtered = status !== ALL || query !== '' || range.from !== '' || range.to !== '';
  return (
    <>
      <ListCard
        label={t('money.payments.filters')}
        toolbar={
          <>
            <Segments label={t('money.payments.status')} segments={segments} value={status} onChange={setStatus} testId="documents-status" />
            <DateRange value={range} onChange={setRange} testId="documents" />
            <SearchBox label={t('money.document.search')} onSearch={setQuery} testId="documents-search" />
          </>
        }
      >
        <ListBody
          query={list}
          empty={(d) => d.documents.length === 0}
          icon={FileSignature}
          emptyTitle={filtered ? t('money.payments.noMatch') : t('money.document.empty')}
          emptyAction={filtered ? undefined : <IfMay tool="payments.invoices.create"><Button variant="primary" onClick={onNew}>{t('money.document.new')}</Button></IfMay>}
          testId="documents"
        >
          {(d) => (
            <Table phone={[1, 2, 6]} data-testid="documents-table">
              <TableHeader>
                <TableRow>
                  <TableHead>{t('money.document.title')}</TableHead>
                  <TableHead>{t('money.payments.status')}</TableHead>
                  <TableHead>{t('money.document.recipients')}</TableHead>
                  <TableHead className="text-end">{t('money.docDetail.value')}</TableHead>
                  <TableHead>{t('money.document.updated')}</TableHead>
                  <TableHead className="w-12">
                    <span className="sr-only">{t('money.payments.actions')}</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {d.documents.map((doc) => {
                  const at = last(doc);
                  const edit = editDraft(doc);
                  return (
                    <TableRow
                      key={doc.id}
                      className="cursor-pointer"
                      {...openRowDetails(() => setDetail(doc.id))}
                      data-testid="document-row"
                      data-title={doc.title}
                    >
                      <TableCell>
                        <span className="flex items-center gap-2">
                          <span className="inline-flex size-7 shrink-0 items-center justify-center rounded-sm bg-chip text-text-muted">
                            <Icon icon={FileText} size="sm" />
                          </span>
                          <span className="flex min-w-0 flex-col">
                            <span className="text-body-medium text-text">{doc.title}</span>
                            {doc.expiresOn ? <span className="text-small text-text-muted">{t('money.document.expires', { date: localDate(doc.expiresOn) })}</span> : null}
                          </span>
                        </span>
                      </TableCell>
                      <TableCell>
                        <Badge tone={TONE[doc.status] ?? 'neutral'}>{t(`money.document.status.${doc.status}` as MessageKey)}</Badge>
                      </TableCell>
                      <TableCell>
                        <span className="flex flex-col gap-0.5">
                          {doc.recipients.map((r) => (
                            <span key={r.contactId} className="flex flex-wrap items-center gap-2">
                              <ContactName id={r.contactId} />
                              <span className="text-small text-text-muted">{t(`money.document.recipient.${r.status}` as MessageKey)}</span>
                            </span>
                          ))}
                        </span>
                      </TableCell>
                      <TableCell className="text-end">{doc.value ? <Mono>{format.micros(doc.value.amountMicros, doc.value.currency)}</Mono> : null}</TableCell>
                      <TableCell>{at ? format.dateTime(new Date(at)) : null}</TableCell>
                      <TableCell className="text-end" onClick={(e) => e.stopPropagation()}>
                        <Menu>
                          <MenuTrigger asChild>
                            <Button size="icon-sm" variant="ghost" aria-label={t('money.document.menu', { title: doc.title })} data-testid="document-menu">
                              <MoreHorizontal className="size-icon-sm" />
                            </Button>
                          </MenuTrigger>
                          <MenuContent>
                            <MenuItem onSelect={() => setDetail(doc.id)}>{t('money.docDetail.open')}</MenuItem>
                            {edit ? (
                              <IfMay tool="payments.documents.update">
                                <MenuItem onSelect={edit} data-testid="document-edit">
                                  {t('money.docDetail.edit')}
                                </MenuItem>
                              </IfMay>
                            ) : null}
                            <MenuItem onSelect={() => setViewing(doc)}>{t('money.document.view')}</MenuItem>
                            {doc.status === 'draft' || doc.status === 'sent' ? (
                              <MenuItem onSelect={() => send(doc)} data-testid="document-send">
                                {doc.status === 'draft' ? t('money.invoice.send') : t('money.invoice.sendAgain')}
                              </MenuItem>
                            ) : null}
                            {doc.status === 'sent' ? (
                              <MenuItem onSelect={() => remind(doc)} data-testid="document-remind">
                                {t('money.docDetail.remind')}
                              </MenuItem>
                            ) : null}
                            <MenuItem onSelect={() => clone(doc)} data-testid="document-clone">
                              {t('money.docDetail.clone')}
                            </MenuItem>
                            {doc.status === 'draft' || doc.status === 'sent' || doc.status === 'awaiting-payment' ? (
                              <MenuItem onSelect={() => setWithdrawing(doc)} data-testid="document-withdraw">
                                {t('money.document.withdraw')}
                              </MenuItem>
                            ) : null}
                          </MenuContent>
                        </Menu>
                      </TableCell>
                    </TableRow>
                  );
                })}
              </TableBody>
            </Table>
          )}
        </ListBody>
        {cursors.length > 1 || list.data?.cursor ? (
          <nav className="flex items-center justify-end gap-2 pt-3" aria-label={t('records.list.pages')}>
            <Button variant="ghost" size="icon-sm" aria-label={t('records.list.previous')} disabled={cursors.length === 1} onClick={() => setCursors((c) => c.slice(0, -1))} data-testid="documents-previous">
              <Icon icon={ChevronLeft} size="sm" strong className="rtl:-scale-x-100" />
            </Button>
            <Button variant="ghost" size="icon-sm" aria-label={t('records.list.next')} disabled={!list.data?.cursor} onClick={() => setCursors((c) => [...c, list.data?.cursor ?? undefined])} data-testid="documents-next">
              <Icon icon={ChevronRight} size="sm" strong className="rtl:-scale-x-100" />
            </Button>
          </nav>
        ) : null}
      </ListCard>
      <DocumentDialog open={creating} onClose={onClosed} templateId={null} />
      <DocumentPdf doc={viewing} onClose={() => setViewing(null)} />
      <DocumentDetail id={detail} onClose={() => setDetail(null)} />
      {withdrawing ? <WithdrawDialog open id={withdrawing.id} title={withdrawing.title} onClose={() => setWithdrawing(null)} /> : null}
      {picker}
    </>
  );
}

interface Person {
  contactId: string | null;
  label?: string;
  email?: string | undefined;
  kind: 'signer' | 'approver';
}

interface Extra {
  key: string;
  contactId: string | null;
  label?: string;
  email?: string | undefined;
  role: Role;
}

const NONE = '-';
const newExtra = (role: Role, contactId: string | null = null): Extra => ({ key: crypto.randomUUID(), contactId, role });

export function DocumentDialog({ open, onClose, templateId, contactId = null, recordId, draft = null, onSent = onClose }: { open: boolean; onClose: () => void; templateId: string | null; contactId?: string | null; recordId?: string; draft?: Draft | null; onSent?: () => void }) {
  const { t } = useApp();
  return (
    <Sheet open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <SheetContent title={t('money.document.requestTitle')} closeLabel={t('shell.close')} className="md:w-120" data-testid="document-dialog">
        {open ? <RequestSignature onClose={onClose} onSent={onSent} draft={draft} given={templateId} forContact={contactId} {...(recordId ? { recordId } : {})} /> : null}
      </SheetContent>
    </Sheet>
  );
}

function RequestSignature({ onClose, onSent, draft, given, forContact, recordId }: { onClose: () => void; onSent: () => void; draft: Draft | null; given: string | null; forContact: string | null; recordId?: string }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const templates = useToolQuery('payments.documents.templates.list', given || draft ? null : {});
  const navigate = useNavigate();
  const { subAccountId } = useParams({ strict: false });
  const [picked, setPicked] = useState<TemplateCard | null>(null);
  const templateId = given ?? picked?.id ?? null;
  const listedTemplate = templates.data?.templates.find((tp) => tp.id === templateId);
  const lookup = given ?? (!listedTemplate && !templates.loading ? templateId : null);
  const current = useToolQuery('payments.documents.templates.get', lookup ? { id: lookup } : null);
  const template = draft ? draft.draft : lookup ? current.data : listedTemplate;
  const readError = lookup ? current.error : templates.error;
  const roles = template?.roles ?? [];
  const [had] = useState(() => [...(draft?.recipients ?? [])].sort((a, b) => (a.order ?? 0) - (b.order ?? 0)));
  const [people, setPeople] = useState<Readonly<Record<string, Person>>>(() =>
    Object.fromEntries(had.flatMap((r) => (r.as && r.role !== 'viewer' ? [[r.as, { contactId: r.contactId, email: r.email ?? undefined, kind: r.role }]] : []))),
  );
  const [sequence, setSequence] = useState<readonly string[]>(() => had.flatMap((r) => r.as ?? []));
  const [extras, setExtras] = useState<readonly Extra[] | null>(() =>
    draft ? had.filter((r) => !r.as || !draft.draft.roles.includes(r.as)).map((r) => ({ ...newExtra(r.role, r.contactId), email: r.email ?? undefined })) : null,
  );
  const [ordered, setOrdered] = useState(had.some((r) => r.order !== null));
  const [expiresOn, setExpiresOn] = useState(draft?.expiresOn ?? '');
  const [message, setMessage] = useState('');
  const [remindEvery, setRemindEvery] = useState(String(draft?.remindEveryDays ?? 0));
  const [businessChoice, setBusinessRole] = useState<string | null>(draft ? (draft.business?.role ?? NONE) : null);
  const business = t('money.docEditor.business');
  const businessRole = businessChoice ?? (roles.includes(business) ? business : NONE);
  const [links, setLinks] = useState<{ contactId: string; url: string }[] | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [attempted, setAttempted] = useState(false);
  const [adding, setAdding] = useState<string | null>(null);
  const [chosenDeal, setChosenDeal] = useState<string | null>();
  const [made, setMade] = useState<{ id: string; title: string; entryId: string | null; choice: string; blanks: readonly string[]; refused?: boolean } | null>(null);
  const [warned, setWarned] = useState<string | null>(null);
  const discarding = useRef<{ id: string; done: Promise<boolean | ToolCallError> } | null>(null);
  const submitting = useRef(false);
  const form = useRef<HTMLFieldSetElement>(null);

  const orderedRoles = [...sequence.filter((r) => roles.includes(r)), ...roles.filter((r) => !sequence.includes(r))];
  const signerRoles = orderedRoles.filter((r) => r !== businessRole);
  const personOf = (role: string): Person => people[role] ?? { contactId: role === signerRoles[0] ? forContact : null, kind: 'signer' };
  const setPerson = (role: string, change: Partial<Person>) => setPeople((now) => ({ ...now, [role]: { ...(now[role] ?? personOf(role)), ...change } }));
  const plain = roles.length === 0;
  const [firstKey] = useState(() => crypto.randomUUID());
  const rows: readonly Extra[] = extras ?? (plain ? [{ key: firstKey, role: 'signer', contactId: forContact }] : []);
  const setRow = (key: string, change: Partial<Extra>) => setExtras((now) => (now ?? rows).map((r) => (r.key === key ? { ...r, ...change } : r)));
  const moveRole = (role: string, by: number) => setSequence(moved(orderedRoles, orderedRoles.indexOf(role), by));
  const moveRow = (key: string, by: number) => setExtras(moved(rows, rows.findIndex((r) => r.key === key), by));

  const listed: { key: string; contactId: string; role: Role; as: string | null; email: string | undefined }[] = [
    ...signerRoles.flatMap((role) => {
      const p = personOf(role);
      return p.contactId === null ? [] : [{ key: role, contactId: p.contactId, role: p.kind, as: role, email: p.email }];
    }),
    ...rows.flatMap((r) => (r.contactId === null ? [] : [{ key: r.key, contactId: r.contactId, role: r.role, as: null, email: r.email }])),
  ];
  const keys = [...signerRoles, ...rows.map((r) => r.key)];
  const whoId = (key: string) => `document-contact-${keys.indexOf(key)}`;
  const signers = listed.filter((r) => r.role !== 'viewer');
  const recipients = listed.map((r) => {
    const order = signers.indexOf(r);
    return { contactId: r.contactId, role: r.role, ...(r.as !== null ? { as: r.as } : {}), ...(ordered && order >= 0 ? { order } : {}), ...(r.email ? { email: r.email } : {}) };
  });

  const local = new Map<string, string>();
  for (const role of signerRoles) if (personOf(role).contactId === null) local.set(role, t('money.document.needsSomeone', { role }));
  listed.forEach((r, i) => {
    if (listed.findIndex((x) => x.contactId === r.contactId) < i) local.set(r.key, t('money.document.twice'));
  });
  const problems = new Map(local);
  listed.forEach((r, i) => {
    const said = error?.fieldMessage(`recipients.${i}.contactId`) ?? error?.fieldMessage(`recipients.${i}.as`) ?? error?.fieldMessage(`recipients.${i}.email`) ?? null;
    if (said && !problems.has(r.key)) problems.set(r.key, said);
  });
  const shownPaths = listed.flatMap((_, i) => [`recipients.${i}.contactId`, `recipients.${i}.as`, `recipients.${i}.email`]);
  const noSigner = signers.length === 0;
  const signerId = recordId ? null : (signers[0]?.contactId ?? null);
  const open = useToolQuery(
    'opportunities.list',
    signerId === null ? null : { filter: { all: [{ field: 'linked.contact', op: 'is', value: signerId }, { field: 'status', op: 'is', value: 'open' }] }, sort: [{ field: 'createdAt', direction: 'desc' }], limit: 50 },
  );
  const openDeals = open.data?.opportunities ?? [];
  const deal = chosenDeal === null ? null : (openDeals.find((d) => (chosenDeal !== undefined ? d.id === chosenDeal : draft ? d.id === draft.recordId : openDeals.length === 1))?.id ?? null);
  const about = recordId ?? (draft && chosenDeal === undefined ? draft.recordId : deal);
  const choosing = adding !== null && keys.includes(adding);
  const disabled = busy || !template || choosing || (signerId !== null && open.loading);

  const fields = {
    ...(about ? { recordId: about } : {}),
    recipients,
    ...(expiresOn ? { expiresOn } : {}),
    ...(remindEvery !== '0' ? { remindEveryDays: Number(remindEvery) } : {}),
    ...(businessRole !== NONE && roles.includes(businessRole) ? { businessRole } : {}),
  };
  const choice = JSON.stringify([templateId, fields]);

  const discard = (draft: NonNullable<typeof made>) => {
    if (discarding.current?.id === draft.id) return discarding.current.done;
    const undone = draft.entryId === null ? Promise.reject(new ToolCallError({ code: 'forbidden', message: t('records.nothingToUndo') })) : undoEntry(api, draft.entryId, 'payments.documents.create');
    const done = undone.then(
      ({ conflicts }) => {
        api.cache.invalidate(...DOCUMENT_READS);
        if (!conflicts.length) {
          setMade(null);
          return true;
        }
        toast({ message: t('records.undoConflict', { reason: conflicts.map((c) => c.reason).join(' ') }), tone: 'danger' });
        return false;
      },
      (caught: unknown) => {
        const reason = errorOf(caught);
        if (draft.refused && reason.code === 'forbidden') return reason;
        toast({ message: reason.message, tone: 'danger' });
        return false;
      },
    ).then((result) => {
      if (!result) discarding.current = null;
      return result;
    });
    discarding.current = { id: draft.id, done };
    return done;
  };

  useEffect(() => {
    if (!made || made.choice === choice || submitting.current || !template) return;
    setError(null);
    if (draft) setMade(null);
    else void discard(made);
  }, [made, choice]);

  const make = async (mode: 'send' | 'link' | 'draft') => {
    if (submitting.current || disabled) return;
    setAttempted(true);
    if (noSigner || local.size > 0) {
      const first = keys.find((k) => local.has(k));
      if (first) document.getElementById(whoId(first))?.focus();
      return;
    }
    submitting.current = true;
    setBusy(true);
    setError(null);
    let doc = draft && made?.choice !== choice ? null : made;
    try {
      if (doc && (doc.choice !== choice || discarding.current?.id === doc.id)) {
        const discarded = await discard(doc);
        if (!discarded) return;
        if (discarded === true) doc = null;
        else if (doc.choice === choice) discarding.current = null;
        else {
          const previous = await api.call('payments.documents.get', { id: doc.id });
          if (previous.status !== 'draft') throw discarded;
          toast({ message: t('money.document.made', { title: doc.title }) });
          setMade(null);
          doc = null;
        }
      }
      if (!doc) {
        const { data, entryId } = draft
          ? await api.change('payments.documents.update', { id: draft.id, recordId: null, expiresOn: null, remindEveryDays: null, businessRole: null, ...fields })
          : await api.change('payments.documents.create', { templateId: templateId ?? '', ...fields });
        doc = { id: data.id, title: data.title, entryId, choice, blanks: data.blanks };
      }
      if (mode !== 'draft' && doc.blanks.length > 0 && warned !== doc.id) {
        setMade(doc);
        setWarned(doc.id);
        api.cache.invalidate(...DOCUMENT_READS);
        return;
      }
      if (mode === 'link') {
        const out = await api.change('payments.documents.send', { ids: [doc.id], channels: ['link'] });
        api.cache.invalidate(...DOCUMENT_READS);
        setLinks((out.data.documents[0]?.recipients ?? []).flatMap((r) => (r.url ? [{ contactId: r.contactId, url: r.url }] : [])));
        return;
      }
      if (mode === 'send') await api.change('payments.documents.send', { ids: [doc.id], channels: ['email'], ...(message.trim() ? { message: message.trim() } : {}) });
      api.cache.invalidate(...DOCUMENT_READS);
      toast({ message: mode === 'send' ? t('money.document.sent', { title: doc.title }) : t('money.document.made', { title: doc.title }) });
      if (form.current) (mode === 'send' ? onSent : onClose)();
    } catch (caught) {
      const reason = errorOf(caught);
      if (doc && doc.choice === choice) setMade({ ...doc, refused: reason.code === 'invalid_input' && reason.fieldMessage('channels') !== null });
      setError(reason);
      api.cache.invalidate(...DOCUMENT_READS);
    } finally {
      submitting.current = false;
      setBusy(false);
    }
  };
  const copy = (url: string) =>
    void navigator.clipboard.writeText(url).then(
      () => toast({ message: t('money.docDetail.linkCopied') }),
      () => toast({ message: url }),
    );

  const none = templateId === null && templates.data !== undefined && templates.data.templates.length === 0;
  const notice = error ? error.beyond('expiresOn', ...shownPaths) : null;
  if (links) {
    return (
      <div className="flex flex-col gap-3" data-testid="document-links">
        <Notice tone="success" title={t('money.docDetail.linksReady')} description={t('money.docDetail.linksReadyHint')} />
        <ul className="flex flex-col divide-y divide-border">
          {links.map((l) => (
            <li key={l.contactId} className="flex items-center gap-2 py-2" data-testid="document-link">
              <span className="min-w-0 flex-1 truncate">
                <ContactName id={l.contactId} />
              </span>
              <Button size="sm" onClick={() => copy(l.url)}>
                <Icon icon={Link2} size="sm" />
                {t('money.docDetail.copyLink')}
              </Button>
            </li>
          ))}
        </ul>
        <div className="flex justify-end">
          <Button variant="primary" onClick={onSent} data-testid="document-links-done">
            {t('money.document.done')}
          </Button>
        </div>
      </div>
    );
  }
  return (
    <fieldset ref={form} className="flex min-w-0 flex-col gap-4" disabled={busy}>
      {notice ? <Notice tone="danger" title={made ? t('money.document.notSent') : t('money.document.refused')} description={notice} /> : null}
      {given || draft ? null : (
        <div className="flex flex-col gap-2">
          {none ? null : (
            <Stacked label={t('money.document.template')} htmlFor="document-template">
              <TemplateField
                id="document-template"
                type="document"
                value={picked}
                sources={SAVED_ONLY}
                onChange={setPicked}
                placeholder={t('money.document.pickTemplate')}
                testId="document-template"
              />
            </Stacked>
          )}
          <div className={none ? 'flex flex-wrap items-center justify-between gap-2 rounded-md border border-border p-3' : 'flex justify-end'}>
            {none ? <span className="text-small text-text-secondary">{t('money.docDetail.writeFirst')}</span> : null}
            <IfMay tool="payments.documents.templates.create">
              <Button
                size="sm"
                variant={none ? 'primary' : 'secondary'}
                onClick={() => {
                  onClose();
                  if (subAccountId) void navigate({ to: '/s/$subAccountId/payments/documents/templates/$templateId', params: { subAccountId, templateId: 'new' } });
                }}
                data-testid="document-write-new"
              >
                {t('money.docDetail.writeNew')}
              </Button>
            </IfMay>
          </div>
        </div>
      )}
      {readError ? <ReadNotice title={t('money.readError')} error={readError} /> : null}
      {templateId && !template && !readError ? <Skeleton className="h-40 w-full" /> : null}
      {template ? (
        <section className="flex flex-col gap-2" aria-labelledby="request-people">
          <div className="flex items-center justify-between gap-2">
            <h3 id="request-people" className="text-small-medium text-text-secondary">
              {plain ? t('money.document.recipients') : t('money.document.whoSigns')}
            </h3>
            {signers.length > 1 || signerRoles.length > 1 || (plain && rows.length > 1) ? (
              <label className="flex items-center gap-2 text-small text-text-secondary">
                {t('money.document.inOrder')}
                <Switch checked={ordered} onCheckedChange={setOrdered} data-testid="document-in-order" />
              </label>
            ) : null}
          </div>
          <ol className="flex flex-col gap-2" data-testid="request-roles">
            {signerRoles.map((role, i) => {
              const p = personOf(role);
              const problem = attempted || error ? problems.get(role) : undefined;
              return (
                <li key={role} className={cn('flex flex-col gap-2 rounded-md border p-3', problem ? 'border-danger' : 'border-border')} data-testid="request-role" data-role={role}>
                  <div className="flex items-center gap-2">
                    {ordered ? <Mono className="w-5 text-center text-text-muted">{format.number(i + 1)}</Mono> : null}
                    <RoleChip roles={roles} role={role} />
                    <span className="flex-1" />
                    {p.kind === 'approver' ? <Badge tone="neutral">{t('money.document.role.approver')}</Badge> : null}
                    {ordered ? <MoveButtons name={role} first={i === 0} last={i === signerRoles.length - 1} onMove={(by) => moveRole(role, by)} /> : null}
                    <Menu>
                      <MenuTrigger asChild>
                        <Button size="icon-sm" variant="ghost" aria-label={t('money.document.roleMenu', { role })} data-testid="request-role-menu">
                          <Icon icon={MoreHorizontal} size="sm" />
                        </Button>
                      </MenuTrigger>
                      <MenuContent>
                        <MenuItem onSelect={() => setPerson(role, { kind: p.kind === 'approver' ? 'signer' : 'approver' })}>{p.kind === 'approver' ? t('money.document.makeSigner') : t('money.document.makeApprover')}</MenuItem>
                        <MenuItem onSelect={() => setBusinessRole(role)} data-testid="request-business-signs">
                          {t('money.document.businessFills')}
                        </MenuItem>
                      </MenuContent>
                    </Menu>
                  </div>
                  <WhoPicker
                    id={whoId(role)}
                    label={t('money.document.whoFills', { role })}
                    value={p.contactId}
                    {...(p.label ? { valueLabel: p.label } : {})}
                    email={p.email ?? null}
                    onEmail={(email) => setPerson(role, { email })}
                    problem={problem ?? null}
                    adding={adding === role}
                    onAdding={(on) => setAdding(on ? role : null)}
                    onChange={(contactId, label) => setPerson(role, { contactId, label: label ?? '', email: undefined })}
                  />
                </li>
              );
            })}
            {plain
              ? rows.map((r, i) => {
                  const problem = attempted || error ? problems.get(r.key) : undefined;
                  return (
                    <li key={r.key} className={cn('flex flex-col gap-2 rounded-md border p-3', problem ? 'border-danger' : 'border-border')} data-testid="request-recipient">
                      <div className="flex items-center gap-2">
                        {ordered ? <Mono className="w-5 text-center text-text-muted">{format.number(i + 1)}</Mono> : null}
                        <Select value={r.role} onValueChange={(v) => setRow(r.key, { role: v as Role })}>
                          <SelectTrigger className="w-32" aria-label={t('money.document.roleN', { n: i + 1 })}>
                            <SelectValue />
                          </SelectTrigger>
                          <SelectContent>
                            {ROLES.map((role) => (
                              <SelectItem key={role} value={role}>
                                {t(`money.document.role.${role}` as MessageKey)}
                              </SelectItem>
                            ))}
                          </SelectContent>
                        </Select>
                        <span className="flex-1" />
                        {ordered ? <MoveButtons name={t('money.document.recipientN', { n: i + 1 })} first={i === 0} last={i === rows.length - 1} onMove={(by) => moveRow(r.key, by)} /> : null}
                        <Button size="icon-sm" variant="ghost" aria-label={t('money.document.removeN', { n: i + 1 })} disabled={rows.length === 1} onClick={() => setExtras(rows.filter((x) => x.key !== r.key))}>
                          <Icon icon={Trash2} size="sm" />
                        </Button>
                      </div>
                      <WhoPicker
                        id={whoId(r.key)}
                        label={t('money.document.recipientN', { n: i + 1 })}
                        value={r.contactId}
                        {...(r.label ? { valueLabel: r.label } : {})}
                        email={r.email ?? null}
                        onEmail={(email) => setRow(r.key, { email })}
                        problem={problem ?? null}
                        adding={adding === r.key}
                        onAdding={(on) => setAdding(on ? r.key : null)}
                        onChange={(contactId, label) => setRow(r.key, { contactId, label: label ?? '', email: undefined })}
                      />
                    </li>
                  );
                })
              : null}
          </ol>
          {businessRole !== NONE && roles.includes(businessRole) ? (
            <div className="flex flex-col gap-2 rounded-md border border-border bg-surface-subtle p-3" data-testid="request-business">
              <div className="flex items-center gap-2">
                <RoleChip roles={roles} role={businessRole} />
                <span className="flex-1" />
                <Badge tone="neutral">{t('money.document.yourTeam')}</Badge>
              </div>
              <Button size="sm" variant="ghost" className="self-start" onClick={() => setBusinessRole(NONE)} data-testid="request-business-contact">
                {t('money.document.sendInstead')}
              </Button>
            </div>
          ) : null}
          {attempted && noSigner && local.size === 0 ? <p className="text-small text-danger">{t('money.document.needsSigner')}</p> : null}
          {plain ? (
            <Button size="sm" variant="ghost" className="self-start" onClick={() => setExtras([...rows, newExtra('signer')])} data-testid="document-add-recipient">
              <Icon icon={Plus} size="sm" />
              {t('money.document.addRecipient')}
            </Button>
          ) : (
            <div className="flex flex-col gap-2">
              {rows.length > 0 ? <h4 className="pt-1 text-small-medium text-text-secondary">{t('money.document.getsCopy')}</h4> : null}
              {rows.map((r, i) => (
                <div key={r.key} className="flex items-start gap-2" data-testid="request-copy">
                  <div className="min-w-0 flex-1">
                    <WhoPicker
                      id={whoId(r.key)}
                      label={t('money.document.copyN', { n: i + 1 })}
                      value={r.contactId}
                      {...(r.label ? { valueLabel: r.label } : {})}
                      email={r.email ?? null}
                      onEmail={(email) => setRow(r.key, { email })}
                      problem={attempted || error ? (problems.get(r.key) ?? null) : null}
                      adding={adding === r.key}
                      onAdding={(on) => setAdding(on ? r.key : null)}
                      onChange={(contactId, label) => setRow(r.key, { contactId, label: label ?? '', email: undefined })}
                    />
                  </div>
                  <Button size="icon-sm" variant="ghost" aria-label={t('money.document.removeCopyN', { n: i + 1 })} onClick={() => setExtras(rows.filter((x) => x.key !== r.key))}>
                    <Icon icon={Trash2} size="sm" />
                  </Button>
                </div>
              ))}
              <Button size="sm" variant="ghost" className="self-start" onClick={() => setExtras([...rows, newExtra('viewer')])} data-testid="document-add-copy">
                <Icon icon={Plus} size="sm" />
                {t('money.document.addCopy')}
              </Button>
            </div>
          )}
        </section>
      ) : null}
      {signerId === null || openDeals.length === 0 ? null : (
        <Stacked label={t('money.invoice.opportunity')} htmlFor="document-opportunity" error={error?.fieldMessage('recordId') ?? null}>
          <Select value={deal ?? (chosenDeal === null ? NONE : '')} onValueChange={(v) => setChosenDeal(v === NONE ? null : v)}>
            <SelectTrigger id="document-opportunity" data-testid="document-opportunity">
              <SelectValue placeholder={t('money.invoice.pickOpportunity')} />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={NONE}>{t('records.page.none')}</SelectItem>
              {openDeals.map((d) => (
                <SelectItem key={d.id} value={d.id}>
                  {d.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Stacked>
      )}
      <Stacked label={t('money.docDetail.message')} htmlFor="document-message">
        <Textarea id="document-message" value={message} maxLength={2000} placeholder={t('money.docDetail.messagePlaceholder')} onChange={(e) => setMessage(e.target.value)} data-testid="document-message" />
      </Stacked>
      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
        <Stacked label={t('money.document.expiresOn')} htmlFor="document-expires" error={error?.fieldMessage('expiresOn') ?? null}>
          <Input id="document-expires" type="date" value={expiresOn} onChange={(e) => setExpiresOn(e.target.value)} data-testid="document-expires" />
        </Stacked>
        <Stacked label={t('money.docDetail.reminders')} htmlFor="document-reminders">
          <Select value={remindEvery} onValueChange={setRemindEvery}>
            <SelectTrigger id="document-reminders" data-testid="document-reminders">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {[...new Set(['0', '1', '2', '3', '7', remindEvery])].map((n) => (
                <SelectItem key={n} value={n}>
                  {n === '0' ? t('money.docDetail.noReminders') : t('money.docDetail.remindsEvery', { n: Number(n) })}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Stacked>
      </div>
      <div className="sticky -bottom-4 z-10 -mx-4 -mb-4 mt-auto flex flex-wrap items-center justify-end gap-2 border-t border-border bg-inherit p-4">
        {made && made.choice === choice && warned === made.id ? <EmptyBlanks names={made.blanks} className="w-full" /> : null}
        <Button variant="ghost" className="me-auto" disabled={disabled} onClick={() => void make('draft')} data-testid="document-save">
          {t('money.estimate.saveDraft')}
        </Button>
        <IfMay tool="payments.documents.send">
          <Button disabled={disabled} onClick={() => void make('link')} data-testid="document-get-links">
            <Icon icon={Link2} size="sm" />
            {t('money.document.copyLinks')}
          </Button>
          <Button variant="primary" disabled={disabled} onClick={() => void make('send')} data-testid="document-send-now">
            <Icon icon={Send} size="sm" />
            {t(made && made.choice === choice && warned === made.id ? 'money.document.sendAnyway' : 'money.document.send')}
          </Button>
        </IfMay>
      </div>
    </fieldset>
  );
}

function Stacked({ label, htmlFor, error = null, children }: { label: string; htmlFor: string; error?: string | null; children: ReactNode }) {
  return (
    <div className="flex min-w-0 flex-col gap-1.5">
      <label htmlFor={htmlFor} className="text-small-medium text-text-secondary">
        {label}
      </label>
      {children}
      {error ? (
        <p role="alert" className="text-small text-danger">
          {error}
        </p>
      ) : null}
    </div>
  );
}

function moved<T>(list: readonly T[], at: number, by: number): T[] {
  const to = at + by;
  if (at < 0 || to < 0 || to >= list.length) return [...list];
  const out = [...list];
  const [item] = out.splice(at, 1);
  if (item !== undefined) out.splice(to, 0, item);
  return out;
}

function MoveButtons({ name, first, last, onMove }: { name: string; first: boolean; last: boolean; onMove: (by: number) => void }) {
  const { t } = useApp();
  return (
    <span className="flex">
      <Button size="icon-sm" variant="ghost" aria-label={t('money.document.moveUp', { name })} disabled={first} onClick={() => onMove(-1)} data-testid="request-move-up">
        <Icon icon={ArrowUp} size="sm" />
      </Button>
      <Button size="icon-sm" variant="ghost" aria-label={t('money.document.moveDown', { name })} disabled={last} onClick={() => onMove(1)} data-testid="request-move-down">
        <Icon icon={ArrowDown} size="sm" />
      </Button>
    </span>
  );
}

function WhoPicker({ id, label, value, valueLabel, email, onEmail, problem, adding, onAdding, onChange }: { id: string; label: string; value: string | null; valueLabel?: string; email: string | null; onEmail: (email: string) => void; problem: string | null; adding: boolean; onAdding: (on: boolean) => void; onChange: (contactId: string | null, label?: string) => void }) {
  const { t } = useApp();
  const contact = useToolQuery('contacts.get', value ? { id: value } : null);
  const emails = contact.data?.emails;
  return (
    <div className="flex flex-col gap-1.5">
      {adding ? (
        <NewContact
          onMade={(contactId, name) => {
            onChange(contactId, name);
            onAdding(false);
          }}
          onCancel={() => onAdding(false)}
        />
      ) : (
        <div className="flex items-center gap-2">
          <div className="min-w-0 flex-1">
            <RecordPicker id={id} kind={contactKind} value={value} {...(valueLabel ? { valueLabel } : {})} onChange={(next) => onChange(next)} label={label} hint={(row) => (typeof row['email'] === 'string' && row['email'] !== '' ? row['email'] : undefined)} clearable />
          </div>
          <Button size="sm" variant="ghost" onClick={() => onAdding(true)} data-testid="request-new-contact">
            <Icon icon={UserPlus} size="sm" />
            <span className="max-sm:sr-only">{t('money.document.newContact')}</span>
          </Button>
        </div>
      )}
      {value && !adding ? (
        contact.data === undefined ? (
          contact.loading ? <p aria-hidden className="h-lh text-small" /> : null
        ) : emails === undefined ? null : emails.length === 0 ? (
          <p className="text-small text-warning">{t('money.document.noEmail')}</p>
        ) : emails.length === 1 ? (
          <p className="h-lh truncate text-small text-text-muted">{emails[0]?.value}</p>
        ) : (
          <AddressPick channel="email" addresses={emails} value={email} onPick={onEmail} label={t('money.document.email')} testId="request-email" />
        )
      ) : null}
      {problem ? (
        <p className="text-small text-danger" role="alert" data-testid="request-problem">
          {problem}
        </p>
      ) : null}
    </div>
  );
}

function NewContact({ onMade, onCancel }: { onMade: (contactId: string, name: string) => void; onCancel: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const [first, setFirst] = useState('');
  const [last, setLast] = useState('');
  const [email, setEmail] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ToolCallError | null>(null);
  const form = useRef<HTMLFormElement>(null);
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      const { data } = await api.change('contacts.create', {
        ...(first.trim() ? { firstName: first.trim() } : {}),
        ...(last.trim() ? { lastName: last.trim() } : {}),
        ...(email.trim() ? { email: email.trim() } : {}),
      });
      api.cache.invalidate('contacts.list', 'contacts.get');
      if (form.current) onMade(data.id, [first.trim(), last.trim()].filter(Boolean).join(' ') || email.trim());
    } catch (caught) {
      setError(errorOf(caught));
    } finally {
      setBusy(false);
    }
  };
  return (
    <form
      ref={form}
      className="flex flex-col gap-2 rounded-md border border-border bg-surface-subtle p-2"
      aria-label={t('money.document.newContact')}
      onSubmit={(e) => {
        e.preventDefault();
        e.stopPropagation();
        void save();
      }}
      data-testid="request-new-contact-form"
    >
      <div className="grid grid-cols-2 gap-2">
        <Input disabled={busy} autoFocus aria-label={t('money.document.firstName')} placeholder={t('money.document.firstName')} value={first} maxLength={100} onChange={(e) => setFirst(e.target.value)} data-testid="new-contact-first" />
        <Input disabled={busy} aria-label={t('money.document.lastName')} placeholder={t('money.document.lastName')} value={last} maxLength={100} onChange={(e) => setLast(e.target.value)} data-testid="new-contact-last" />
      </div>
      <Input disabled={busy} type="email" aria-label={t('money.document.email')} placeholder={t('money.document.email')} value={email} maxLength={320} onChange={(e) => setEmail(e.target.value)} data-testid="new-contact-email" />
      {error ? <p className="text-small text-danger" role="alert">{error.message}</p> : null}
      <div className="flex justify-end gap-2">
        <Button size="sm" variant="ghost" onClick={onCancel}>
          {t('records.cancel')}
        </Button>
        <Button size="sm" type="submit" variant="primary" disabled={busy || (first.trim() === '' && last.trim() === '' && email.trim() === '')} data-testid="new-contact-add">
          {t('money.document.addContact')}
        </Button>
      </div>
    </form>
  );
}

export function TemplatesList({ creating, onNew, onClosed }: { creating: boolean; onNew: () => void; onClosed: () => void }) {
  const { t, format } = useApp();
  const navigate = useNavigate();
  const { subAccountId } = useParams({ strict: false });
  const [query, setQuery] = useState('');
  const [using, setUsing] = useState<string | null>(null);
  const act = useAct();
  const list = useToolQuery('payments.documents.templates.list', {});
  const open = (id: string) => (subAccountId ? void navigate({ to: '/s/$subAccountId/payments/documents/templates/$templateId', params: { subAccountId, templateId: id } }) : undefined);
  useEffect(() => {
    if (!creating) return;
    onClosed();
    open('new');
  });
  const shown = <T extends { title: string }>(templates: readonly T[]) => templates.filter((tp) => query === '' || tp.title.toLowerCase().includes(query.toLowerCase()));
  return (
    <>
      <ListCard label={t('money.payments.filters')} toolbar={<SearchBox label={t('money.document.search')} onSearch={setQuery} testId="templates-search" />}>
        <ListBody
          query={list}
          empty={(d) => shown(d.templates).length === 0}
          icon={FileText}
          emptyTitle={query ? t('money.payments.noMatch') : t('money.template.empty')}
          emptyAction={query ? undefined : <IfMay tool="payments.invoices.create"><Button variant="primary" onClick={onNew}>{t('money.template.new')}</Button></IfMay>}
          testId="templates"
        >
          {(d) => (
            <Table phone={[1, 6]} data-testid="templates-table">
              <TableHeader>
                <TableRow>
                  <TableHead>{t('money.document.title')}</TableHead>
                  <TableHead>{t('money.template.payment')}</TableHead>
                  <TableHead>{t('money.docEditor.panel.roles')}</TableHead>
                  <TableHead className="text-end">{t('money.template.items')}</TableHead>
                  <TableHead className="text-end">{t('money.template.version')}</TableHead>
                  <TableHead className="w-12">
                    <span className="sr-only">{t('money.payments.actions')}</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {shown(d.templates).map((tp) => (
                  <TableRow
                    key={tp.id}
                    tabIndex={0}
                    className="cursor-pointer"
                    onClick={() => open(tp.id)}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter') open(tp.id);
                    }}
                    data-testid="template-row"
                    data-title={tp.title}
                  >
                    <TableCell className="text-body-medium text-text">{tp.title}</TableCell>
                    <TableCell>{t(`money.template.payment.${tp.payment}` as MessageKey)}</TableCell>
                    <TableCell className="text-text-secondary">{tp.roles.join(', ')}</TableCell>
                    <TableCell className="text-end">
                      <Mono>{format.number(tp.items.length)}</Mono>
                    </TableCell>
                    <TableCell className="text-end">
                      <Mono>{format.number(tp.version)}</Mono>
                    </TableCell>
                    <TableCell className="text-end" onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}>
                      <Menu>
                        <MenuTrigger asChild>
                          <Button size="icon-sm" variant="ghost" aria-label={t('money.document.menu', { title: tp.title })} data-testid="template-menu">
                            <MoreHorizontal className="size-icon-sm" />
                          </Button>
                        </MenuTrigger>
                        <MenuContent>
                          <MenuItem onSelect={() => open(tp.id)}>{t('money.docDetail.edit')}</MenuItem>
                          <MenuItem onSelect={() => setUsing(tp.id)} data-testid="template-use">
                            {t('money.docDetail.useTemplate')}
                          </MenuItem>
                          <MenuItem
                            onSelect={() => void act({ tool: 'payments.documents.templates.duplicate', input: { id: tp.id }, done: (out) => t('money.docDetail.duplicated', { title: out.title }), refresh: DOCUMENT_READS })}
                            data-testid="template-duplicate"
                          >
                            {t('money.docDetail.duplicate')}
                          </MenuItem>
                          <MenuItem
                            onSelect={() => void act({ tool: 'payments.documents.templates.delete', input: { id: tp.id }, done: () => t('money.docDetail.deleted', { title: tp.title }), refresh: DOCUMENT_READS })}
                            data-testid="template-delete"
                          >
                            {t('money.docDetail.delete')}
                          </MenuItem>
                        </MenuContent>
                      </Menu>
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          )}
        </ListBody>
      </ListCard>
      {using ? <DocumentDialog open onClose={() => setUsing(null)} templateId={using} /> : null}
    </>
  );
}
