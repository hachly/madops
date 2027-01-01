// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { ChoiceCards, Dialog, DialogContent, FieldRow, Input, Notice, type ChoiceCardOption } from '@mados/ui';
import { GraduationCap, Repeat, Store, User, Users } from 'lucide-react';
import { useState } from 'react';
import { track } from '../../api/analytics.ts';
import { useApi } from '../../api/api-context.tsx';
import type { ToolInput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useSettingsChange } from '../../settings/access.tsx';
import { PeoplePicker, PersonPicker } from '../../shared/people.tsx';
import { REFRESH } from './parts.tsx';
import { CreateFooter } from '../../shared/create-dialog.tsx';

const KINDS = ['personal', 'round-robin', 'class', 'collective', 'menu'] as const;
type Kind = (typeof KINDS)[number];
const ICONS = { personal: User, 'round-robin': Repeat, class: GraduationCap, collective: Users, menu: Store } as const;
const WORDS = {
  personal: ['calendars.new.personal', 'calendars.new.personal.what'],
  'round-robin': ['calendars.new.round-robin', 'calendars.new.round-robin.what'],
  class: ['calendars.new.class', 'calendars.new.class.what'],
  collective: ['calendars.new.collective', 'calendars.new.collective.what'],
  menu: ['calendars.new.menu', 'calendars.new.menu.what'],
} as const satisfies Record<Kind, readonly [MessageKey, MessageKey]>;

export function NewCalendarDialog({ open, service = false, onClose, onCreated, onMenu }: { open: boolean; service?: boolean; onClose: () => void; onCreated: (id: string) => void; onMenu?: () => void }) {
  const first = service ? 'details' : 'kind';
  const { t } = useApp();
  const api = useApi();
  const { change } = useSettingsChange();
  const [kind, setKind] = useState<Kind | null>(null);
  const [step, setStep] = useState<'kind' | 'details'>(first);
  const [name, setName] = useState('');
  const [minutes, setMinutes] = useState('30');
  const [userIds, setUserIds] = useState<string[]>([api.session.userId]);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const close = () => {
    setKind(null);
    setStep(first);
    setName('');
    setMinutes('30');
    setUserIds([api.session.userId]);
    setError(null);
    onClose();
  };
  const options: ChoiceCardOption[] = KINDS.map((k) => ({ value: k, icon: ICONS[k], title: t(WORDS[k][0]), description: t(WORDS[k][1]) }));
  const next = () => {
    if (kind === 'menu') {
      close();
      onMenu?.();
    } else if (kind) setStep('details');
  };
  const many = service || kind === 'round-robin' || kind === 'collective';
  const create = async () => {
    if ((!kind && !service) || kind === 'menu') return;
    setBusy(true);
    setError(null);
    const people = many ? userIds : userIds.slice(0, 1);
    const input: ToolInput<'calendars.create'> = {
      name: name.trim(),
      durationMinutes: Number(minutes) || 30,
      ...(kind === 'round-robin' || kind === 'class' ? { preset: kind } : {}),
      assignment: { mode: kind === 'round-robin' || (service && people.length > 1) ? 'round-robin' : kind === 'collective' ? 'collective' : 'one', userIds: people },
    };
    const result = await change({
      tool: 'calendars.create',
      input,
      manage: true,
      done: (made) => t('calendars.settings.created', { name: made.name }),
      refresh: REFRESH,
      onError: (caught) => {
        setError(caught);
        return true;
      },
    });
    setBusy(false);
    if (result.ok) {
      track('calendar.created', { kind: kind ?? 'service' });
      close();
      onCreated(result.value.id);
    }
  };
  return (
    <Dialog open={open} onOpenChange={(o) => (o ? null : close())}>
      <DialogContent title={service ? t('calendars.menu.newService') : step === 'kind' ? t('calendars.settings.new') : t(WORDS[kind ?? 'personal'][0])} closeLabel={t('shell.close')} className="sm:max-w-200" data-testid="create-calendar-dialog">
        {step === 'kind' ? (
          <div className="flex flex-col gap-4">
            <ChoiceCards label={t('calendars.new.kinds')} options={options} value={kind} onValueChange={(v) => setKind(v as Kind)} />
            <CreateFooter onCancel={close} action={t('calendars.new.next')} disabled={kind === null} testId="create-calendar-next" onAction={next} />
          </div>
        ) : (
          <form
            className="flex flex-col gap-3"
            onSubmit={(e) => {
              e.preventDefault();
              if (name.trim()) void create();
            }}
          >
            {error && !error.fieldMessage('name') ? <Notice tone="danger" title={t('settings.refusedTitle')} description={error.message} /> : null}
            <FieldRow label={t(service ? 'calendars.menu.serviceName' : 'calendars.settings.name')} htmlFor="calendar-name" error={error?.fieldMessage('name') ?? null}>
              <Input id="calendar-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} />
            </FieldRow>
            <FieldRow label={t('calendars.settings.duration')} htmlFor="calendar-duration" error={error?.fieldMessage('durationMinutes') ?? null}>
              <Input id="calendar-duration" type="number" min={5} step={5} value={minutes} onChange={(e) => setMinutes(e.target.value)} />
            </FieldRow>
            {many ? (
              <FieldRow label={t('calendars.settings.teamMembers')} error={error?.fieldMessage('assignment') ?? null}>
                <PeoplePicker label={t('calendars.settings.teamMembers')} value={userIds} onChange={setUserIds} />
              </FieldRow>
            ) : (
              <PersonPicker label={t('calendars.settings.teamMember')} value={userIds[0] ?? null} onChange={(id) => setUserIds(id ? [id] : [])} />
            )}
            <CreateFooter {...(service ? {} : { onBack: () => setStep('kind') })} onCancel={close} action={t(service ? 'calendars.menu.addService' : 'calendars.createSubmit')} disabled={!name.trim() || (many && userIds.length === 0)} busy={busy} testId="create-calendar-submit" />
          </form>
        )}
      </DialogContent>
    </Dialog>
  );
}
