// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Dialog, DialogContent, Icon, Mono, Notice, PageHeader, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { Link, useNavigate, useParams } from '@tanstack/react-router';
import { Download, Eye, Plus, Users } from 'lucide-react';
import { useState } from 'react';
import { useApi, useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { base64ToBlob, errorOf, ReadState, saveBlob, useAct } from '../../money/common.tsx';
import { ModulePage } from '../../pages/module-page.tsx';
import { useSharing } from '../../records/page/files-card.tsx';
import { BackToPart, ProgressBar } from '../common.tsx';
import { MEMBER_READS, OFFER_READS, type Entitlement } from '../types.ts';
import { MEMBER_TONE, RemoveDialog, RevokeDialog } from './members-part.tsx';

export function MemberScreen() {
  const { subAccountId, contactId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId || !contactId) return <ModulePage module="memberships" />;
  return <MemberPage key={contactId} subAccountId={subAccountId} contactId={contactId} />;
}

function MemberPage({ subAccountId, contactId }: { subAccountId: string; contactId: string }) {
  const { t } = useApp();
  const act = useAct();
  const navigate = useNavigate();
  const member = useToolQuery('memberships.members.get', { contactId });
  const [removing, setRemoving] = useState(false);
  const m = member.data;
  return (
    <div className="flex min-h-full flex-col" data-testid="member-page">
      <div className="px-4 pt-3 md:px-6">
        <BackToPart subAccountId={subAccountId} part="members" />
      </div>
      <PageHeader
        title={m?.name ?? t('portal.member')}
        actions={
          m ? (
            <>
              <Button asChild>
                <Link to="/s/$subAccountId/memberships/members/$contactId/view" params={{ subAccountId, contactId }} data-testid="member-view-as">
                  <Icon icon={Eye} size="sm" />
                  {t('portal.member.viewAs')}
                </Link>
              </Button>
              <Button onClick={() => void act({ tool: 'memberships.links.resend', input: { contactId }, done: () => t('portal.member.linkSent'), refresh: [], undoable: false })} data-testid="member-resend">
                {t('portal.member.resend')}
              </Button>
              <Button variant="danger" onClick={() => setRemoving(true)} data-testid="member-remove">
                {t('portal.member.remove')}
              </Button>
            </>
          ) : null
        }
      />
      <div className="px-4 py-4 md:px-6 md:py-5">
        <ReadState query={member} empty={() => false} icon={Users} emptyTitle="" testId="member">
          {(d) => (
            <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
              <div className="flex min-w-0 flex-col gap-4">
                <div className="flex flex-wrap items-center gap-2 text-small text-text-muted">
                  <Badge tone={MEMBER_TONE[d.status]}>{t(`portal.member.status.${d.status}` as MessageKey)}</Badge>
                  <Link to="/s/$subAccountId/contacts/$recordId" params={{ subAccountId, recordId: contactId }} className="text-text-accent hover:underline" data-testid="member-contact">
                    {t('portal.member.openContact')}
                  </Link>
                </div>
                <HeldCard contactId={contactId} />
                <ProgressCard contactId={contactId} />
              </div>
              <div className="flex min-w-0 flex-col gap-4">
                <CertificatesCard contactId={contactId} />
                <FilesCard contactId={contactId} />
              </div>
            </div>
          )}
        </ReadState>
      </div>
      <RemoveDialog member={removing && m ? m : null} onClose={() => setRemoving(false)} onRemoved={() => void navigate({ to: '/s/$subAccountId/memberships/$part', params: { subAccountId, part: 'members' } })} />
    </div>
  );
}

const ENDED: readonly Entitlement['status'][] = ['expired', 'revoked', 'refunded', 'removed', 'deleted', 'cancelled'];

function HeldCard({ contactId }: { contactId: string }) {
  const { t, format } = useApp();
  const act = useAct();
  const held = useToolQuery('memberships.entitlements.list', { contactId, includeEnded: true, includePayments: true });
  const offers = useToolQuery('memberships.offers.list', { status: 'published' });
  const [granting, setGranting] = useState(false);
  const [revoking, setRevoking] = useState<{ offerId: string; offerName: string } | null>(null);
  const [offerId, setOfferId] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const grant = async () => {
    const done = await act({
      tool: 'memberships.entitlements.grant',
      input: { offerId, contactIds: [contactId] },
      done: () => t('portal.offer.grantedOne'),
      refresh: [...OFFER_READS, ...MEMBER_READS],
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    if (done) {
      setGranting(false);
      setOfferId('');
    }
  };
  return (
    <Card
      title={t('portal.member.offers')}
      data-testid="member-offers"
      actions={
        <Button
          size="sm"
          onClick={() => {
            setError(null);
            setGranting(true);
          }}
          data-testid="member-grant"
        >
          <Icon icon={Plus} size="sm" />
          {t('portal.offer.grant')}
        </Button>
      }
    >
      <ul className="flex flex-col">
        {(held.data?.entitlements ?? []).map((e) => (
          <li key={e.id} className="flex flex-wrap items-center gap-2 border-b border-border px-3 py-2 last:border-b-0" data-testid="entitlement-row">
            <span className="flex min-w-32 flex-1 flex-col">
              <span className="text-body-medium text-text">{e.offerName ?? t('portal.item.gone')}</span>
              <span className="text-small text-text-muted">
                {t(`portal.source.${e.source}` as MessageKey)} · {format.date(new Date(e.startsAt))}
                {e.endsAt && e.status !== 'active' ? ` – ${format.date(new Date(e.endsAt))}` : ''}
              </span>
            </span>
            {e.endsAt && e.status === 'active' ? (
              <Badge tone="warning" data-testid="entitlement-ends">
                {t('portal.m.endsOn', { date: format.date(new Date(e.endsAt)) })}
              </Badge>
            ) : null}
            <Badge tone={e.status === 'active' ? 'success' : ENDED.includes(e.status) ? 'neutral' : 'accent'}>{t(`portal.entitlement.${e.status}` as MessageKey)}</Badge>
            {!ENDED.includes(e.status) && e.offerId ? (
              <Button
                size="sm"
                variant="ghost"
                onClick={() => {
                  if (e.offerId) setRevoking({ offerId: e.offerId, offerName: e.offerName ?? '' });
                }}
                data-testid="entitlement-revoke"
              >
                {t('portal.offer.revoke')}
              </Button>
            ) : null}
          </li>
        ))}
      </ul>
      <RevokeDialog asked={revoking ? { contactId, offerId: revoking.offerId } : null} offerName={revoking?.offerName ?? ''} onClose={() => setRevoking(null)} />
      <Dialog open={granting} onOpenChange={setGranting}>
        <DialogContent title={t('portal.offer.grant')} closeLabel={t('shell.close')} data-testid="member-grant-dialog">
          {error ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
          <Select value={offerId} onValueChange={setOfferId}>
            <SelectTrigger className="w-full" aria-label={t('portal.part.offers')} data-testid="member-grant-offer">
              <SelectValue placeholder={t('portal.member.pickOffer')} />
            </SelectTrigger>
            <SelectContent>
              {(offers.data?.offers ?? []).map((o) => (
                <SelectItem key={o.id} value={o.id}>
                  {o.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={() => setGranting(false)}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={!offerId} onClick={() => void grant()} data-testid="member-grant-save">
              {t('portal.offer.grant')}
            </Button>
          </div>
        </DialogContent>
      </Dialog>
    </Card>
  );
}

function ProgressCard({ contactId }: { contactId: string }) {
  const { t, format } = useApp();
  const progress = useToolQuery('memberships.progress.get', { contactId });
  return (
    <Card title={t('portal.member.progress')} data-testid="member-progress">
      {progress.data && progress.data.courses.length === 0 ? <p className="p-3 text-body text-text-muted">{t('portal.member.noCourses')}</p> : null}
      <ul className="flex flex-col">
        {(progress.data?.courses ?? []).map((c) => (
          <li key={c.id} className="flex flex-col gap-1 border-b border-border px-3 py-2 last:border-b-0" data-testid="progress-row">
            <div className="flex items-center gap-2">
              <span className="min-w-0 flex-1 truncate text-body text-text">{c.name}</span>
              <Mono>{t('portal.member.lessonsDone', { done: c.completed, of: c.lessons })}</Mono>
            </div>
            <ProgressBar done={c.completed} of={c.lessons} label={c.name} />
            {c.completedAt ? <span className="text-small text-text-muted">{t('portal.member.completedOn', { date: format.date(new Date(c.completedAt)) })}</span> : null}
          </li>
        ))}
      </ul>
    </Card>
  );
}

interface Certificate {
  id: string;
  number: string;
  title: string;
  status: 'valid' | 'expired' | 'revoked';
  issuedAt: string;
}

function CertificatesCard({ contactId }: { contactId: string }) {
  const { t, format } = useApp();
  const api = useApi();
  const list = useToolQuery('memberships.certificates.list', { contactId });
  const [problem, setProblem] = useState<string | null>(null);
  const download = async (c: Certificate) => {
    try {
      const pdf = await api.call('memberships.certificates.pdf', { id: c.id });
      saveBlob(base64ToBlob(pdf.pdfBase64, 'application/pdf'), pdf.fileName);
    } catch (caught) {
      setProblem(errorOf(caught).message);
    }
  };
  return (
    <Card title={t('portal.part.certificates')} data-testid="member-certificates">
      {problem ? <Notice tone="danger" className="m-3" title={problem} /> : null}
      {list.data && list.data.certificates.length === 0 ? <p className="p-3 text-body text-text-muted">{t('portal.member.noCertificates')}</p> : null}
      <ul className="flex flex-col">
        {(list.data?.certificates ?? []).map((c) => (
          <li key={c.id} className="flex flex-wrap items-center gap-2 border-b border-border px-3 py-2 last:border-b-0">
            <span className="min-w-0 flex-1 truncate text-body text-text">{c.title}</span>
            <Mono>{c.number}</Mono>
            <span className="text-small text-text-muted">{format.date(new Date(c.issuedAt))}</span>
            <Badge tone={c.status === 'valid' ? 'success' : 'neutral'}>{t(`portal.certificate.${c.status}` as MessageKey)}</Badge>
            <Button size="icon-sm" variant="ghost" aria-label={t('portal.certificate.download')} onClick={() => void download(c)}>
              <Icon icon={Download} size="sm" />
            </Button>
          </li>
        ))}
      </ul>
    </Card>
  );
}

function FilesCard({ contactId }: { contactId: string }) {
  const { t, format } = useApp();
  const act = useAct();
  const files = useToolQuery('memberships.portal.files.list', { contactId });
  const { seen, probe } = useSharing(contactId);
  return (
    <Card title={t('portal.member.files')} data-testid="member-files">
      {probe}
      <ul className="flex flex-col">
        {(files.data?.shares ?? []).map((s) => (
          <li key={s.id} className="flex flex-wrap items-center gap-2 border-b border-border px-3 py-2 last:border-b-0">
            <span className="min-w-0 flex-1 truncate text-body text-text">{s.name}</span>
            <span className="text-small text-text-muted">{format.date(new Date(s.sharedAt))}</span>
            <Button
              size="sm"
              variant="ghost"
              onClick={() =>
                void act({
                  tool: 'memberships.portal.files.unshare',
                  input: { contactId, ...(s.kind === 'file' ? { fileIds: [s.targetId] } : { folderIds: [s.targetId] }) },
                  done: () => t('portal.member.unshared', { name: s.name }),
                  refresh: ['memberships.portal.files.list'],
                })
              }
            >
              {t('portal.member.unshare')}
            </Button>
          </li>
        ))}
      </ul>
      {seen ? <p className="p-3 text-small text-text-muted">{t('portal.member.filesHint')}</p> : null}
    </Card>
  );
}
