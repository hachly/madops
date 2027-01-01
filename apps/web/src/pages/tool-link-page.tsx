// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, BrandMark, Button, Card, Icon, Mono, Notice, Skeleton } from '@mados/ui';
import { Download } from 'lucide-react';
import { Link, useParams } from '@tanstack/react-router';
import { ApiProvider, useSession, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { ReadNotice } from '../settings/access.tsx';
import { peekToolLink } from '../shared/tool-link.ts';
import { ApprovalRequest } from './approvals-page.tsx';
import { NotFound } from './not-found.tsx';

function ApprovalLink({ id, subAccountId }: { id: string; subAccountId: string | null }) {
  const { t } = useApp();
  const approval = useToolQuery('approvals.get', { id });
  return (
    <>
      {approval.error ? <ReadNotice title={t('toolLink.readError')} error={approval.error} /> : null}
      {!approval.data && !approval.error ? <Skeleton className="h-24 w-full" /> : null}
      {approval.data ? <ApprovalRequest approval={approval.data} /> : null}
      {subAccountId !== null ? (
        <Button asChild variant="ghost" size="sm" className="self-start">
          <Link to="/s/$subAccountId/approvals" params={{ subAccountId }} data-testid="tool-link-approvals">
            {t('toolLink.approvals')}
          </Link>
        </Button>
      ) : null}
    </>
  );
}

function ExportLink({ id }: { id: string }) {
  const { t, format } = useApp();
  const found = useToolQuery('data-exports.get', { id });
  const data = found.data;
  return (
    <>
      {found.error ? <ReadNotice title={t('toolLink.readError')} error={found.error} /> : null}
      {!data && !found.error ? <Skeleton className="h-24 w-full" /> : null}
      {data ? (
        <Card data-testid="tool-link-export" data-status={data.status}>
          <div className="flex flex-col gap-2 p-4">
            <div className="flex flex-wrap items-start justify-between gap-2">
              <p className="text-body-medium text-text">{t('toolLink.export.title')}</p>
              <Badge tone={data.status === 'ready' ? 'success' : 'neutral'}>{t(`toolLink.export.status.${data.status}`)}</Badge>
            </div>
            <p className="text-small text-text-muted">{t('toolLink.export.holds', { parts: data.parts.join(', ') })}</p>
            {data.expiresAt ? (
              <p className="text-small text-text-muted">
                {t('toolLink.export.until')} <Mono>{format.dateTime(new Date(data.expiresAt))}</Mono>
              </p>
            ) : null}
            {data.error ? <Notice tone="danger" title={data.error} /> : null}
            {data.downloadUrl && data.fileName ? (
              <Button asChild variant="secondary" size="sm" className="self-start">
                <a href={data.downloadUrl} data-testid="tool-link-export-file">
                  <Icon icon={Download} size="sm" />
                  {t('toolLink.export.download', { name: data.fileName })}
                </a>
              </Button>
            ) : null}
            {data.csv !== null && data.fileName !== null ? (
              <>
                <Button asChild variant="secondary" size="sm" className="self-start">
                  <a href={`data:text/csv;charset=utf-8,${encodeURIComponent(data.csv)}`} download={data.fileName} data-testid="tool-link-export-file">
                    <Icon icon={Download} size="sm" />
                    {t('toolLink.export.download', { name: data.fileName })}
                  </a>
                </Button>
                <pre className="max-h-96 overflow-auto rounded-md bg-surface-subtle p-2 font-mono text-mono-small text-text" data-testid="tool-link-export-csv">
                  {data.csv}
                </pre>
              </>
            ) : null}
          </div>
        </Card>
      ) : null}
    </>
  );
}

export function ToolLinkPage() {
  const { link: token } = useParams({ from: '/l/$link' });
  const { brand } = useApp();
  const { session } = useSession();
  const link = peekToolLink(token);
  const id = link && typeof link.input['id'] === 'string' ? link.input['id'] : null;
  if (!link || id === null || (link.tool !== 'approvals.get' && link.tool !== 'data-exports.get')) return <NotFound />;
  if (!session) return null;
  return (
    <div className="flex min-h-dvh flex-col items-center gap-6 bg-bg px-4 py-10" data-testid="tool-link-page" data-protected="">
      <div className="flex items-center gap-2">
        <BrandMark name={brand.name} logoUrl={brand.logoUrl} darkLogoUrl={brand.darkLogoUrl} />
        <span className="text-product-name text-text">{brand.name}</span>
      </div>
      <div className="flex w-full max-w-180 flex-col gap-3">
        <ApiProvider session={session} subAccountId={link.subAccountId}>
          {link.tool === 'approvals.get' ? <ApprovalLink id={id} subAccountId={link.subAccountId} /> : <ExportLink id={id} />}
        </ApiProvider>
      </div>
    </div>
  );
}
