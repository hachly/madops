// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, FieldRow, Mono, Notice, Skeleton } from '@mados/ui';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { IfMay } from '../../shared/may.tsx';

type Touch = ToolOutput<'attribution.get'>['touches'][number];

const WAYS = new Set(['visit', 'form', 'calendar', 'call', 'chat', 'message', 'payment', 'manual', 'api', 'import', 'unknown']);

export function ContactSourcesCard({ recordId }: { recordId: string; subAccountId: string }) {
  return (
    <IfMay tool="attribution.get">
      <Sources contactId={recordId} />
    </IfMay>
  );
}

function Sources({ contactId }: { contactId: string }) {
  const { t } = useApp();
  const answer = useToolQuery('attribution.get', { contactId });
  const [everyTouch, setEveryTouch] = useState(false);
  const data = answer.data;
  let body;
  if (data === undefined && answer.error) {
    body = (
      <div className="p-3">
        <Notice
          tone="danger"
          title={t('money.sources.readError')}
          description={answer.error.message}
          action={
            <Button size="sm" onClick={() => void answer.refresh()}>
              {t('records.retry')}
            </Button>
          }
          data-testid="contact-sources-error"
        />
      </div>
    );
  } else if (data === undefined) {
    body = <Skeleton className="m-3 h-24" />;
  } else {
    const later = data.touches.length > 1 && data.latest !== null;
    body = (
      <div className="flex flex-col">
        <section className="border-b border-border px-3 py-2.5" aria-label={t('money.sources.first')} data-testid="contact-sources-first">
          <h3 className="pb-1 text-body-medium text-text">{t('money.sources.first')}</h3>
          {data.first ? <TouchFields touch={data.first} /> : null}
        </section>
        <section className="border-b border-border px-3 py-2.5 last:border-b-0" aria-label={t('money.sources.latest')} data-testid="contact-sources-latest">
          <h3 className="pb-1 text-body-medium text-text">{t('money.sources.latest')}</h3>
          {later && data.latest ? <TouchFields touch={data.latest} /> : <p className="text-small text-text-muted">{t('money.sources.sameAsFirst')}</p>}
        </section>
        {later ? (
          <div className="px-3 py-2">
            <Button variant="ghost" size="sm" aria-expanded={everyTouch} onClick={() => setEveryTouch((was) => !was)} data-testid="contact-sources-every">
              {everyTouch ? t('money.sources.hideTouches') : t('money.sources.everyTouch', { count: String(data.touches.length) })}
            </Button>
            {everyTouch ? <TouchList touches={data.touches} /> : null}
          </div>
        ) : null}
      </div>
    );
  }
  return (
    <Card title={t('money.sources.title')} data-testid="contact-sources">
      {body}
    </Card>
  );
}

function useSourceText(): (source: string) => string {
  const { t } = useApp();
  return (source) => (WAYS.has(source) ? t(`money.sources.way.${source}` as MessageKey) : source);
}

function TouchFields({ touch }: { touch: Touch }) {
  const { t, format } = useApp();
  const sourceText = useSourceText();
  const utm = [
    ['money.sources.utm.source', touch.utm.source],
    ['money.sources.utm.medium', touch.utm.medium],
    ['money.sources.utm.campaign', touch.utm.campaign],
    ['money.sources.utm.term', touch.utm.term],
    ['money.sources.utm.content', touch.utm.content],
  ] as const;
  return (
    <div className="flex flex-col">
      <FieldRow label={t('money.sources.source')}>
        <span className="flex min-h-control min-w-0 flex-wrap items-center gap-x-2 gap-y-1 py-1">
          <span className="max-w-full truncate text-body text-text" data-testid="contact-sources-source">
            {sourceText(touch.source)}
          </span>
          {touch.via && touch.source !== touch.via ? <Badge data-testid="contact-sources-way">{t(`money.sources.way.${touch.via}` as MessageKey)}</Badge> : null}
        </span>
      </FieldRow>
      <FieldRow label={t('money.sources.when')}>
        <span className="flex min-h-control items-center text-body tabular-nums text-text">{format.dateTime(new Date(touch.at))}</span>
      </FieldRow>
      {touch.page ? <TextRow label={t('money.sources.page')} value={touch.page} testId="contact-sources-page" /> : null}
      {touch.referrer ? <TextRow label={t('money.sources.referrer')} value={touch.referrer} testId="contact-sources-referrer" /> : null}
      {utm.map(([label, value]) => (value ? <TextRow key={label} label={t(label)} value={value} testId={`contact-sources-${label.split('.').at(-1) ?? ''}`} /> : null))}
      {touch.clickId ? (
        <FieldRow label={t('money.sources.adClick')}>
          <span className="flex min-h-control min-w-0 items-center gap-2" title={touch.clickId}>
            {touch.clickKind ? <span className="shrink-0 text-body text-text">{t(`money.sources.click.${touch.clickKind}` as MessageKey)}</span> : null}
            <Mono className="truncate text-small text-text-muted" data-testid="contact-sources-click">
              {touch.clickId}
            </Mono>
          </span>
        </FieldRow>
      ) : null}
    </div>
  );
}

function TextRow({ label, value, testId }: { label: string; value: string; testId: string }) {
  return (
    <FieldRow label={label}>
      <span className="flex min-h-control min-w-0 items-center">
        <span className="truncate text-body text-text" title={value} data-testid={testId}>
          {value}
        </span>
      </span>
    </FieldRow>
  );
}

function TouchList({ touches }: { touches: readonly Touch[] }) {
  const { t, format } = useApp();
  const sourceText = useSourceText();
  return (
    <ol className="flex flex-col pt-1" data-testid="contact-sources-touches">
      {touches.map((touch, i) => (
        <li key={`${touch.at}:${String(i)}`} className="flex flex-col gap-0.5 border-b border-border py-2 last:border-b-0" data-testid="contact-sources-touch">
          <span className="flex min-w-0 items-center justify-between gap-2">
            <span className="truncate text-body text-text">{sourceText(touch.source)}</span>
            {touch.via ? <Badge>{t(`money.sources.way.${touch.via}` as MessageKey)}</Badge> : null}
          </span>
          <span className="text-small tabular-nums text-text-muted">{format.dateTime(new Date(touch.at))}</span>
          {touch.page ? (
            <span className="truncate text-small text-text-muted" title={touch.page}>
              {touch.page}
            </span>
          ) : null}
        </li>
      ))}
    </ol>
  );
}
