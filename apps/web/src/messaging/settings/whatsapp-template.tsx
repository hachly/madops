// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Icon, Mono, Notice, Sheet, SheetContent } from '@mados/ui';
import { whatsAppLanguageTag } from '@mados/shared/whatsapp';
import { BellOff, ExternalLink, FileText, Image as ImageIcon, Phone, Reply, Trash2, Video } from 'lucide-react';
import { Fragment, useMemo, type ReactNode } from 'react';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { DetailList, DetailRow } from '../../money/payments/list-parts.tsx';
import { useSettingsChange } from '../../settings/access.tsx';
import { useChanges } from './details.tsx';

export type Template = ToolOutput<'whatsapp-templates.list'>['templates'][number];
type Header = NonNullable<Template['header']>;
type TemplateButton = Template['buttons'][number];

export function useLanguageName(): (code: string) => string {
  const { locale } = useApp().prefs;
  return useMemo(() => {
    const names = new Intl.DisplayNames([locale], { type: 'language' });
    return (code: string) => {
      try {
        return names.of(whatsAppLanguageTag(code)) ?? code;
      } catch {
        return code;
      }
    };
  }, [locale]);
}

export function useTemplateName(): (name: string) => string {
  const { locale } = useApp().prefs;
  return useMemo(
    () => (name: string) => {
      const words = name.split('_').filter((w) => w !== '').join(' ');
      return words === '' ? name : `${words.charAt(0).toLocaleUpperCase(locale)}${words.slice(1)}`;
    },
    [locale],
  );
}

export const templateTone = (status: Template['status']) => (status === 'approved' ? 'success' : status === 'rejected' ? 'danger' : status === 'paused' ? 'warning' : 'neutral');

const HEADER_ICON = { image: ImageIcon, video: Video, document: FileText } as const;
const BUTTON_ICON = { reply: Reply, url: ExternalLink, phone: Phone, 'opt-out': BellOff } as const;
const VARIABLE = /\{\{\s*([A-Za-z0-9_]+)\s*\}\}/g;

function withVariables(text: string, examples: ReadonlyMap<string, string>): ReactNode[] {
  const out: ReactNode[] = [];
  let last = 0;
  for (const match of text.matchAll(VARIABLE)) {
    const at = match.index;
    if (at > last) out.push(<Fragment key={`text-${last}`}>{text.slice(last, at)}</Fragment>);
    const name = match[1] ?? '';
    const placeholder = `{{${name}}}`;
    out.push(
      <span key={`variable-${at}`} className="rounded-sm bg-accent-soft px-0.5 text-text-accent" title={placeholder} data-testid="template-variable">
        {examples.get(name) ?? placeholder}
      </span>,
    );
    last = at + match[0].length;
  }
  if (last < text.length) out.push(<Fragment key={`text-${last}`}>{text.slice(last)}</Fragment>);
  return out;
}

function MessagePreview({ header, body, buttons, examples, testId }: { header: Header | null; body: string; buttons: readonly TemplateButton[]; examples: ReadonlyMap<string, string>; testId?: string }) {
  const { t } = useApp();
  return (
    <div className="flex max-w-sm flex-col overflow-hidden rounded-lg bg-bubble-in text-text" data-testid={testId}>
      {header === null ? null : header.kind === 'text' ? (
        <p className="px-3 pt-2 text-body-medium" data-testid="template-header">
          {withVariables(header.text ?? '', examples)}
        </p>
      ) : (
        <div className="m-1 mb-0 flex items-center justify-center gap-2 rounded-md bg-surface py-6 text-small text-text-muted" data-testid="template-header">
          <Icon icon={HEADER_ICON[header.kind]} size="sm" />
          {t(`messaging.templates.header.${header.kind}` as MessageKey)}
        </div>
      )}
      <p className="px-3 py-2 text-body whitespace-pre-wrap" data-testid="template-body">
        {withVariables(body, examples)}
      </p>
      {buttons.map((button, i) => (
        <span key={`${button.kind}-${i}`} className="flex items-center justify-center gap-1.5 border-t border-border px-3 py-2 text-small-medium text-text-accent">
          <Icon icon={BUTTON_ICON[button.kind]} size="sm" />
          {button.text}
        </span>
      ))}
    </div>
  );
}

export function TemplateSheet({ template, readOnly, onClose }: { template: Template | null; readOnly: boolean; onClose: () => void }) {
  const { t } = useApp();
  const named = useTemplateName();
  return (
    <Sheet open={template !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <SheetContent
        title={template ? named(template.name) : ''}
        closeLabel={t('shell.close')}
        className="md:w-120"
        data-testid="template-details"
      >
        {template ? <TemplateDetails key={template.id} template={template} readOnly={readOnly} onClose={onClose} /> : null}
      </SheetContent>
    </Sheet>
  );
}

function TemplateDetails({ template: tpl, readOnly, onClose }: { template: Template; readOnly: boolean; onClose: () => void }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const named = useTemplateName();
  const languageName = useLanguageName();
  const changes = useChanges(tpl.id);
  const updatedAt = changes?.[0]?.at ?? null;
  const examples = new Map(tpl.variables.flatMap((v) => (v.sample !== undefined && v.sample.trim() !== '' ? [[v.name, v.sample] as const] : [])));
  const category = t(`messaging.templates.kind.${tpl.category}` as MessageKey);
  const remove = async () => {
    const done = await change({ tool: 'whatsapp-templates.delete', input: { id: tpl.id }, done: () => t('messaging.templates.deleted', { name: named(tpl.name) }), refresh: ['whatsapp-templates.list', 'activity-log.list'] });
    if (done.ok) onClose();
  };
  return (
    <div className="flex flex-col gap-6">
      <div className="flex flex-col gap-3">
        <span>
          <Badge tone={templateTone(tpl.status)} data-testid="template-status">
            {t(`messaging.templates.status.${tpl.status}` as MessageKey)}
          </Badge>
        </span>
        {tpl.status === 'rejected' ? <Notice tone="danger" title={t('messaging.templates.rejectedTitle')} description={tpl.rejectionReason ?? t('messaging.templates.noReason')} data-testid="template-rejected" /> : null}
        {tpl.status === 'paused' ? <Notice tone="warning" title={t('messaging.templates.pausedTitle')} description={tpl.rejectionReason ?? t('messaging.templates.noReason')} data-testid="template-paused" /> : null}
        {tpl.categoryChanged ? <Notice tone="info" title={t('messaging.templates.categoryChanged', { category })} /> : null}
      </div>
      <section className="flex flex-col gap-2">
        <h3 className="text-heading text-text">{t('messaging.templates.body')}</h3>
        <MessagePreview header={tpl.header} body={tpl.body} buttons={tpl.buttons} examples={examples} testId="template-preview" />
      </section>
      {tpl.cards.length > 0 ? (
        <section className="flex flex-col gap-2">
          <h3 className="text-heading text-text">{t('messaging.templates.cards')}</h3>
          {tpl.cards.map((card, i) => (
            <div key={i} className="flex flex-col gap-1">
              <span className="text-small text-text-muted">{t('messaging.templates.card', { number: format.number(i + 1) })}</span>
              <MessagePreview header={card.header} body={card.body} buttons={card.buttons} examples={examples} />
            </div>
          ))}
        </section>
      ) : null}
      {tpl.variables.length > 0 ? (
        <DetailList title={t('messaging.templates.variables')}>
          {tpl.variables.map((v) => (
            <DetailRow key={v.name} label={`{{${v.name}}}`} testId="template-example">
              {examples.get(v.name) ?? <span className="text-text-muted">{t('messaging.templates.noExample')}</span>}
            </DetailRow>
          ))}
        </DetailList>
      ) : null}
      {tpl.buttons.length > 0 ? (
        <DetailList title={t('messaging.templates.buttons')}>
          {tpl.buttons.map((button, i) => (
            <DetailRow key={`${button.kind}-${i}`} label={t(`messaging.templates.button.${button.kind}` as MessageKey)}>
              {button.text}
              {button.value ? <span className="block text-small text-text-muted wrap-anywhere">{button.value}</span> : null}
            </DetailRow>
          ))}
        </DetailList>
      ) : null}
      <DetailList title={t('messaging.templates.about')}>
        <DetailRow label={t('messaging.templates.metaName')}>
          <Mono className="text-mono-meta wrap-anywhere" data-testid="template-meta-name">
            {tpl.name}
          </Mono>
        </DetailRow>
        <DetailRow label={t('messaging.templates.language')}>{languageName(tpl.language)}</DetailRow>
        <DetailRow label={t('messaging.templates.category')}>{category}</DetailRow>
        {updatedAt === null ? null : (
          <DetailRow label={t('messaging.templates.updated')} testId="template-updated">
            {format.dateTime(new Date(updatedAt))}
          </DetailRow>
        )}
      </DetailList>
      {readOnly ? null : (
        <Button variant="danger" className="self-start" onClick={() => void remove()} data-testid="template-delete">
          <Icon icon={Trash2} size="sm" />
          {t('messaging.templates.delete')}
        </Button>
      )}
    </div>
  );
}
