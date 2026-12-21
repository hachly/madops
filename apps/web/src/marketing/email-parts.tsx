// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Checkbox, Icon, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { PencilLine, Plus } from 'lucide-react';
import { useState } from 'react';
import { ContactName } from '../money/common.tsx';
import { contactKind } from '../records/kinds.ts';
import { RecordPicker } from '../shared/record-picker.tsx';
import { TagsPicker } from '../shared/tag-picker.tsx';
import { useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { SenderSelect as SharedSenderSelect } from '../shared/sender-select.tsx';
import { CreateDialog } from '../money/email/templates-page.tsx';

export interface Named {
  id: string;
  name: string;
}

export interface AudienceDraft {
  smartListIds: string[];
  tags: string[];
  contactIds: string[];
  excludeIds: string[];
  excludeTags: string[];
  excludeContactIds: string[];
}

export const emptyAudience: AudienceDraft = { smartListIds: [], tags: [], contactIds: [], excludeIds: [], excludeTags: [], excludeContactIds: [] };

export const audienceInput = (a: AudienceDraft) => ({
  smartListIds: a.smartListIds,
  tags: a.tags,
  contactIds: a.contactIds,
  exclude: { smartListIds: a.excludeIds, tags: a.excludeTags, contactIds: a.excludeContactIds },
});

export const audienceDraft = (a: { smartLists: Named[]; tags: string[]; contactIds: string[]; exclude: { smartLists: Named[]; tags: string[]; contactIds: string[] } }): AudienceDraft => ({
  smartListIds: a.smartLists.map((s) => s.id),
  tags: a.tags,
  contactIds: a.contactIds,
  excludeIds: a.exclude.smartLists.map((s) => s.id),
  excludeTags: a.exclude.tags,
  excludeContactIds: a.exclude.contactIds,
});

const NONE = 'none';

export function useTemplates() {
  return useToolQuery('email-templates.list', { limit: 200 });
}

export function TemplateSelect({
  value,
  subject,
  name,
  onChange,
  onOpenEditor,
  disabled,
  id,
  testId,
}: {
  value: string;
  subject: string;
  name: string;
  onChange: (picked: { templateId: string; subject: string }) => void;
  onOpenEditor?: (templateId: string, subject?: string) => void;
  disabled: boolean;
  id: string;
  testId: string;
}) {
  const { t } = useApp();
  const templates = useTemplates();
  const [writing, setWriting] = useState(false);
  const subjectOf = (templateId: string) => templates.data?.templates.find((x) => x.id === templateId)?.subject ?? '';
  const picked = (templateId: string, given: string) => {
    const own = subject.trim() !== '' && subject !== subjectOf(value);
    return { templateId, subject: given !== '' && !own ? given : subject };
  };
  const choose = (templateId: string, given: string) => onChange(picked(templateId, given));
  const none = templates.data?.templates.length === 0;
  return (
    <>
      {none ? null : (
        <Select value={value || NONE} disabled={disabled} onValueChange={(v) => choose(v === NONE ? '' : v, subjectOf(v === NONE ? '' : v))}>
          <SelectTrigger id={id} data-testid={testId}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={NONE}>{t('marketing.email.pickTemplate')}</SelectItem>
            {(templates.data?.templates ?? []).map((x) => (
              <SelectItem key={x.id} value={x.id}>
                {x.name}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      )}
      {none ? <p className="text-small text-text-muted">{t('marketing.email.noTemplates')}</p> : null}
      {disabled ? null : (
        <div className="flex flex-wrap gap-2">
          {value && onOpenEditor ? (
            <Button size="sm" variant="secondary" onClick={() => onOpenEditor(value)} data-testid={`${testId}-edit`}>
              <Icon icon={PencilLine} size="sm" />
              {t('marketing.email.editEmail')}
            </Button>
          ) : null}
          <Button size="sm" variant={value ? 'ghost' : 'secondary'} onClick={() => setWriting(true)} data-testid={`${testId}-write`}>
            <Icon icon={Plus} size="sm" />
            {t('marketing.email.writeEmail')}
          </Button>
        </div>
      )}
      {writing ? (
        <CreateDialog
          open
          startName={name.trim()}
          onClose={() => setWriting(false)}
          onMade={(made, given) => {
            const chosen = picked(made, given);
            onChange(chosen);
            onOpenEditor?.(chosen.templateId, chosen.subject);
          }}
        />
      ) : null}
    </>
  );
}

export function SenderSelect({ value, onChange, disabled, id }: { value: string; onChange: (address: string) => void; disabled: boolean; id: string }) {
  const { t } = useApp();
  return <SharedSenderSelect value={value} onChange={onChange} disabled={disabled} id={id} defaultLabel={t('marketing.email.defaultSender')} />;
}

function TagsField({ tags, onChange, open, label, testId }: { tags: string[]; onChange: (next: string[]) => void; open: boolean; label: string; testId: string }) {
  return (
    <div data-testid={testId}>
      <TagsPicker value={tags} onChange={onChange} disabled={!open} text={{ label }} />
    </div>
  );
}

function ContactsField({ ids, onChange, open, label, testId }: { ids: string[]; onChange: (next: string[]) => void; open: boolean; label: string; testId: string }) {
  const { t } = useApp();
  return (
    <div className="flex flex-col gap-1" data-testid={testId}>
      {ids.length ? (
        <ul className="flex flex-col divide-y divide-border rounded-md border border-border" data-testid={`${testId}-chosen`}>
          {ids.map((id) => (
            <li key={id} className="flex min-h-control items-center justify-between gap-2 px-2 text-body">
              <ContactName id={id} />
              {open ? (
                <Button size="sm" variant="ghost" onClick={() => onChange(ids.filter((x) => x !== id))} aria-label={t('marketing.email.removeContact')}>
                  {t('marketing.email.remove')}
                </Button>
              ) : null}
            </li>
          ))}
        </ul>
      ) : null}
      {open ? (
        <RecordPicker
          kind={contactKind}
          value={null}
          label={label}
          placeholder={t('marketing.email.findContact')}
          hint={(row) => (typeof row['email'] === 'string' ? row['email'] : undefined)}
          onChange={(id) => {
            if (id && !ids.includes(id)) onChange([...ids, id]);
          }}
        />
      ) : null}
    </div>
  );
}

export function AudienceCard({ value, onChange, open, testPrefix = 'email' }: { value: AudienceDraft; onChange: (next: AudienceDraft) => void; open: boolean; testPrefix?: string }) {
  const { t } = useApp();
  const lists = useToolQuery('records.smart-lists.list', { kind: 'contact' });
  const listBoxes = (chosen: string[], key: 'smartListIds' | 'excludeIds', testId: string) => (
    <div className="flex max-h-48 flex-col gap-1 overflow-y-auto" data-testid={testId}>
      {(lists.data?.smartLists ?? []).map((l) => (
        <label key={l.id} className="flex min-h-control items-center gap-2 text-body">
          <Checkbox disabled={!open} checked={chosen.includes(l.id)} onCheckedChange={(on) => onChange({ ...value, [key]: on === true ? [...chosen, l.id] : chosen.filter((x) => x !== l.id) })} />
          {l.name}
        </label>
      ))}
      {lists.data?.smartLists.length === 0 ? <p className="text-body text-text-muted">{t('marketing.email.noLists')}</p> : null}
    </div>
  );
  return (
    <Card title={t('marketing.email.audience')}>
      <div className="grid gap-4 p-3 sm:grid-cols-2">
        <div className="flex min-w-0 flex-col gap-2">
          <span className="text-small-medium text-text-muted">{t('marketing.email.smartLists')}</span>
          {listBoxes(value.smartListIds, 'smartListIds', `${testPrefix}-lists`)}
          <span className="text-small-medium text-text-muted">{t('marketing.email.tags')}</span>
          <TagsField tags={value.tags} onChange={(tags) => onChange({ ...value, tags })} open={open} label={t('marketing.email.tagToSend')} testId={`${testPrefix}-tag`} />
          <span className="text-small-medium text-text-muted">{t('marketing.email.contacts')}</span>
          <ContactsField ids={value.contactIds} onChange={(contactIds) => onChange({ ...value, contactIds })} open={open} label={t('marketing.email.addContact')} testId={`${testPrefix}-contacts`} />
        </div>
        <div className="flex min-w-0 flex-col gap-2">
          <span className="text-small-medium text-text-muted">{t('marketing.email.exclude')}</span>
          {listBoxes(value.excludeIds, 'excludeIds', `${testPrefix}-exclude`)}
          <span className="text-small-medium text-text-muted">{t('marketing.email.excludeTags')}</span>
          <TagsField tags={value.excludeTags} onChange={(excludeTags) => onChange({ ...value, excludeTags })} open={open} label={t('marketing.email.excludeTag')} testId={`${testPrefix}-exclude-tag`} />
          <span className="text-small-medium text-text-muted">{t('marketing.email.excludeContacts')}</span>
          <ContactsField ids={value.excludeContactIds} onChange={(excludeContactIds) => onChange({ ...value, excludeContactIds })} open={open} label={t('marketing.email.excludeContact')} testId={`${testPrefix}-exclude-contacts`} />
        </div>
      </div>
    </Card>
  );
}
