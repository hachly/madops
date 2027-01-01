// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { EmptyState, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { Bell } from 'lucide-react';
import { useMemo } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { SectionHeader, useSettingsAccess, useSettingsChange } from '../settings/access.tsx';
import { SettingsCard, SettingsList, SettingsSection } from '../settings/section.tsx';
import { mayShow, useMay } from '../shared/may.tsx';
import { Loaded } from './parts.tsx';

const CHANNELS = ['inApp', 'email'] as const;

const KNOWN = new Set(['message.new', 'conversation.waiting', 'record.assigned', 'record.changed', 'booking.new', 'contact.news', 'payment.failed', 'member.wrote', 'task.due', 'mention', 'workflow', 'grant.revoked']);

export function NotificationsSection() {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const choices = useToolQuery('notifications.preferences.get', {});
  const kindName = (kind: string) => (KNOWN.has(kind) ? t(`notify.kind.${kind}` as MessageKey) : kind);
  return (
    <SettingsSection width="form" data-testid="settings-notifications">
      <SectionHeader title={t('settings.section.notifications')} />
      <SettingsList>
        <Loaded query={choices}>
          {(data) =>
            data.choices.length === 0 ? (
              <EmptyState icon={Bell} title={t('notify.empty')} />
            ) : (
              <Table data-testid="notification-choices">
                <TableHeader>
                  <TableRow>
                    <TableHead>{t('notify.kind')}</TableHead>
                    {CHANNELS.map((c) => (
                      <TableHead key={c} className="text-center">
                        {t(`notify.channel.${c}`)}
                      </TableHead>
                    ))}
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {data.choices.map((c) => (
                    <TableRow key={c.kind}>
                      <TableCell>{kindName(c.kind)}</TableCell>
                      {CHANNELS.map((channel) => (
                        <TableCell key={channel} className="text-center">
                          <Switch
                            checked={c[channel]}
                            aria-label={t('notify.toggle', { kind: kindName(c.kind), channel: t(`notify.channel.${channel}`) })}
                            onCheckedChange={(on) =>
                              void change({
                                tool: 'notifications.preferences.set',
                                input: { choices: [{ kind: c.kind, [channel]: on }] },
                                done: () => t('notify.saved', { kind: kindName(c.kind) }),
                                refresh: ['notifications.preferences.get'],
                                manage: false,
                              })
                            }
                          />
                        </TableCell>
                      ))}
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            )
          }
        </Loaded>
      </SettingsList>
      <TeamDefaultsIfMay kinds={choices.data?.choices.map((c) => c.kind) ?? (choices.error ? [...KNOWN] : [])} kindName={kindName} />
    </SettingsSection>
  );
}

const DEFAULTS_TOOLS = ['notifications.defaults.set', 'settings.get'] as const;

function TeamDefaultsIfMay({ kinds, kindName }: { kinds: readonly string[]; kindName: (kind: string) => string }) {
  const { may, probe } = useMay(useMemo(() => [...DEFAULTS_TOOLS], []));
  const shown = may !== undefined && DEFAULTS_TOOLS.every((tool) => mayShow(may, tool));
  return (
    <>
      {probe}
      {shown && kinds.length > 0 ? <TeamDefaults kinds={kinds} kindName={kindName} /> : null}
    </>
  );
}

function defaultOf(read: ToolOutput<'settings.get'>, kind: string, channel: (typeof CHANNELS)[number]): boolean {
  const value: unknown = read.value;
  const choice: unknown = typeof value === 'object' && value !== null ? Reflect.get(value, kind) : undefined;
  const on: unknown = typeof choice === 'object' && choice !== null ? Reflect.get(choice, channel) : undefined;
  return typeof on === 'boolean' ? on : channel === 'inApp' || (kind !== 'contact.news' && kind !== 'member.wrote');
}

function TeamDefaults({ kinds, kindName }: { kinds: readonly string[]; kindName: (kind: string) => string }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const { refused } = useSettingsAccess();
  const read = useToolQuery('settings.get', { key: 'notifications.defaults' });
  return (
    <SettingsCard title={t('notify.defaults.title')} data-testid="notification-defaults-card">
      <Loaded query={read}>
        {(defaults) => (
          <Table data-testid="notification-defaults">
            <TableHeader>
              <TableRow>
                <TableHead className="ps-6">{t('notify.kind')}</TableHead>
                {CHANNELS.map((c) => (
                  <TableHead key={c} className="text-center">
                    {t(`notify.channel.${c}`)}
                  </TableHead>
                ))}
              </TableRow>
            </TableHeader>
            <TableBody>
              {kinds.map((kind) => (
                <TableRow key={kind}>
                  <TableCell className="ps-6">{kindName(kind)}</TableCell>
                  {CHANNELS.map((channel) => (
                    <TableCell key={channel} className="text-center">
                      <Switch
                        checked={defaultOf(defaults, kind, channel)}
                        disabled={refused !== null || defaults.locked || !defaults.editable}
                        aria-label={t('notify.defaults.toggle', { kind: kindName(kind), channel: t(`notify.channel.${channel}`) })}
                        onCheckedChange={(on) =>
                          void change({
                            tool: 'notifications.defaults.set',
                            input: { choices: [{ kind, [channel]: on }] },
                            done: () => t('notify.defaults.saved', { kind: kindName(kind) }),
                            refresh: ['settings.get', 'notifications.preferences.get'],
                          })
                        }
                        data-testid={`notification-default-${kind}-${channel}`}
                      />
                    </TableCell>
                  ))}
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
      </Loaded>
    </SettingsCard>
  );
}
