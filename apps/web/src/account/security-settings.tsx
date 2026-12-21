// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Dialog, DialogContent, EmptyState, FieldRow, Icon, Input, Notice, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { KeyRound, ShieldCheck, Smartphone } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolCallError } from '../api/tools.ts';
import { passkeysAvailable, registerPasskey } from '../api/webauthn.ts';
import { useApp } from '../app-context.tsx';
import { SectionHeader } from '../settings/access.tsx';
import { SettingsCard, SettingsSection } from '../settings/section.tsx';
import { useToast } from '../shell/toasts.tsx';
import { errorOf, FormDialog, Loaded } from './parts.tsx';

type Method = 'authenticator' | 'passkey';

interface Factor {
  id: string;
  method: Method;
  addedAt: string;
  host: string | null;
}

export interface Enrolled {
  method: Method;
  secret: string | null;
  recoveryCodes: string[];
}

const LIST = 'auth.mfa.list';

export function SecuritySection() {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const listed = useToolQuery(LIST, {});
  const [asking, setAsking] = useState<Method | null>(null);
  const [code, setCode] = useState('');
  const [shown, setShown] = useState<Enrolled | null>(null);
  const [removing, setRemoving] = useState<Factor | null>(null);
  const [busy, setBusy] = useState(false);
  const methodName = (method: Method) => t(`security.method.${method}`);

  const add = async (method: Method, proof: string | null): Promise<ToolCallError | null> => {
    try {
      let passkey: { passkeyId: string; credential: Record<string, unknown> } | null = null;
      if (method === 'passkey') {
        const started = await api.call('auth.mfa.passkey-options', {});
        const credential = await registerPasskey(started.options);
        if (credential === null) {
          toast({ message: t('security.passkeyCancelled'), tone: 'danger' });
          return null;
        }
        passkey = { passkeyId: started.passkeyId, credential };
      }
      const { data } = await api.change('auth.mfa.enrol', { method, ...(proof === null ? {} : { proof }), ...(passkey === null ? {} : { passkey }) });
      api.cache.invalidate(LIST);
      setShown(data);
      return null;
    } catch (caught) {
      return errorOf(caught);
    }
  };

  const start = async (method: Method, hasAny: boolean) => {
    if (hasAny) {
      setCode('');
      setAsking(method);
      return;
    }
    setBusy(true);
    const refused = await add(method, null);
    setBusy(false);
    if (refused) toast({ message: refused.message, tone: 'danger' });
  };

  return (
    <SettingsSection width="form" data-testid="settings-security">
      <SectionHeader title={t('settings.section.security.title')} />
      <Loaded query={listed}>
        {(data) => {
          const hasAny = data.factors.length > 0;
          const hasApp = data.factors.some((f) => f.method === 'authenticator');
          return (
            <>
              {data.required ? <Notice tone="info" title={t('security.requiredTitle')} description={t('security.required')} data-testid="security-required" /> : null}
              <SettingsCard
                title={t('security.methods')}
                description={data.factors.length === 1 ? t('security.lastMethod') : undefined}
                footer={
                  <>
                    {!passkeysAvailable ? <p className="me-auto text-small text-text-muted">{t('security.passkeysUnavailable')}</p> : null}
                    <Button variant="secondary" disabled={busy || !passkeysAvailable} onClick={() => void start('passkey', hasAny)} data-testid="security-add-passkey">
                      <Icon icon={KeyRound} size="sm" />
                      {t('security.addPasskey')}
                    </Button>
                    <Button variant={hasAny ? 'secondary' : 'primary'} disabled={busy} onClick={() => void start('authenticator', hasAny)} data-testid="security-add-authenticator">
                      <Icon icon={Smartphone} size="sm" />
                      {hasApp ? t('security.replaceAuthenticator') : t('security.addAuthenticator')}
                    </Button>
                  </>
                }
              >
                {hasAny ? (
                  <Table data-testid="security-factors">
                    <TableHeader>
                      <TableRow>
                        <TableHead>{t('security.methodHeading')}</TableHead>
                        <TableHead>{t('security.addedHeading')}</TableHead>
                        <TableHead>
                          <span className="sr-only">{t('security.actionsHeading')}</span>
                        </TableHead>
                      </TableRow>
                    </TableHeader>
                    <TableBody>
                      {data.factors.map((f) => (
                        <TableRow key={f.id} data-testid={`security-factor-${f.method}`}>
                          <TableCell>
                            <div className="flex flex-col gap-1">
                              <span>{methodName(f.method)}</span>
                              {f.host !== null ? <span className="text-small text-text-muted">{t('security.passkeyOn', { host: f.host })}</span> : null}
                            </div>
                          </TableCell>
                          <TableCell className="text-text-muted">{format.date(new Date(f.addedAt))}</TableCell>
                          <TableCell className="text-end">
                            <Button variant="ghost" onClick={() => setRemoving(f)} aria-label={t('security.removeAria', { method: methodName(f.method) })} data-testid="security-remove">
                              {t('security.remove')}
                            </Button>
                          </TableCell>
                        </TableRow>
                      ))}
                    </TableBody>
                  </Table>
                ) : (
                  <EmptyState icon={ShieldCheck} title={t('security.empty')} />
                )}
              </SettingsCard>
            </>
          );
        }}
      </Loaded>

      <FormDialog
        open={asking !== null}
        onClose={() => setAsking(null)}
        testId="security-proof"
        title={t('security.proofTitle')}
        description={t('signIn.codeHelp')}
        submit={t('security.continue')}
        disabled={code.trim() === ''}
        fields={['proof']}
        onSubmit={async () => (asking === null ? null : add(asking, code.trim()))}
      >
        {(error) => (
          <FieldRow label={t('security.code')} htmlFor="security-proof-code" error={error?.fieldMessage('proof') ?? null}>
            <Input id="security-proof-code" autoFocus autoComplete="one-time-code" inputMode="text" value={code} onChange={(e) => setCode(e.target.value)} />
          </FieldRow>
        )}
      </FormDialog>

      <RemoveDialog
        factor={removing}
        name={removing ? methodName(removing.method) : ''}
        onClose={() => setRemoving(null)}
        onRemoved={(factor) => {
          api.cache.invalidate(LIST);
          toast({ message: t('security.removed', { method: methodName(factor.method) }) });
        }}
      />

      <Dialog open={shown !== null} onOpenChange={(open) => (open ? null : setShown(null))}>
        <DialogContent title={shown ? t('security.newTitle', { method: methodName(shown.method) }) : ''} closeLabel={t('shell.close')} data-testid="security-new">
          {shown ? <NewMethod enrolled={shown} /> : null}
          <div className="flex justify-end">
            <Button variant="primary" onClick={() => setShown(null)} data-testid="security-new-done">
              {t('security.done')}
            </Button>
          </div>
        </DialogContent>
      </Dialog>
    </SettingsSection>
  );
}

function RemoveDialog({ factor, name, onClose, onRemoved }: { factor: Factor | null; name: string; onClose: () => void; onRemoved: (factor: Factor) => void }) {
  const { t } = useApp();
  const api = useApi();
  const [password, setPassword] = useState('');
  const [code, setCode] = useState('');
  const [seen, setSeen] = useState(factor);
  if (factor !== seen) {
    setSeen(factor);
    setPassword('');
    setCode('');
  }
  return (
    <FormDialog
      open={factor !== null}
      onClose={onClose}
      testId="security-remove-dialog"
      tone="danger"
      title={t('security.removeTitle', { method: name })}
      submit={t('security.remove')}
      disabled={password === '' && code.trim() === ''}
      fields={['password', 'code']}
      onSubmit={async () => {
        if (factor === null) return null;
        try {
          await api.change('auth.mfa.remove', { id: factor.id, ...(code.trim() !== '' ? { code: code.trim() } : { password }) });
          onRemoved(factor);
          return null;
        } catch (caught) {
          return errorOf(caught);
        }
      }}
    >
      {(error) => (
        <>
          <FieldRow label={t('security.password')} htmlFor="security-remove-password" error={error?.fieldMessage('password') ?? null}>
            <Input id="security-remove-password" type="password" autoFocus autoComplete="current-password" value={password} onChange={(e) => setPassword(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('security.orCode')} htmlFor="security-remove-code" error={error?.fieldMessage('code') ?? null}>
            <Input id="security-remove-code" autoComplete="one-time-code" value={code} onChange={(e) => setCode(e.target.value)} />
          </FieldRow>
        </>
      )}
    </FormDialog>
  );
}

export function NewMethod({ enrolled }: { enrolled: Enrolled }) {
  const { t, brand } = useApp();
  const link = enrolled.secret === null ? null : `otpauth://totp/${encodeURIComponent(brand.name)}?secret=${encodeURIComponent(enrolled.secret)}&issuer=${encodeURIComponent(brand.name)}`;
  return (
    <div className="flex flex-col gap-3">
      {enrolled.secret !== null && link !== null ? (
        <>
          <p className="text-body text-text-secondary">{t('signIn.setUpScan')}</p>
          <div className="flex flex-col gap-1">
            <span className="text-small-medium text-text-secondary">{t('signIn.setUpKey')}</span>
            <code className="break-all rounded-md border border-border bg-surface-subtle px-2 py-1 text-body text-text" data-testid="security-secret">
              {enrolled.secret.replace(/(.{4})/g, '$1 ').trim()}
            </code>
            <a href={link} className="text-small text-text-accent underline">
              {t('signIn.setUpOpenApp')}
            </a>
          </div>
        </>
      ) : null}
      {enrolled.recoveryCodes.length > 0 ? (
        <div className="flex flex-col gap-1">
          <span className="text-small-medium text-text-secondary">{t('signIn.recoveryCodes')}</span>
          <p className="text-small text-text-muted">{t('security.recoveryCodesHelp')}</p>
          <ul className="grid grid-cols-2 gap-1 rounded-md border border-border bg-surface-subtle p-2" data-testid="security-recovery-codes">
            {enrolled.recoveryCodes.map((c) => (
              <li key={c} className="text-body text-text">
                <code>{c}</code>
              </li>
            ))}
          </ul>
        </div>
      ) : null}
      <Badge>{t('security.shownOnce')}</Badge>
    </div>
  );
}
