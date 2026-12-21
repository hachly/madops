// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, FieldRow, Icon, Input, Notice } from '@mados/ui';
import { KeyRound } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { passkeysAvailable, registerPasskey } from '../api/webauthn.ts';
import { useApp } from '../app-context.tsx';
import { useToast } from '../shell/toasts.tsx';
import { errorOf, FormDialog } from './parts.tsx';
import { NewMethod, type Enrolled } from './security-settings.tsx';

const TO_CHOOSE = 'auth.first-password.get';
const METHODS = 'auth.mfa.list';

export function ChooseSignIn() {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const toChoose = useToolQuery(TO_CHOOSE, {});
  const methods = useToolQuery(METHODS, {});
  const [setting, setSetting] = useState(false);
  const [password, setPassword] = useState('');
  const [busy, setBusy] = useState(false);
  const [shown, setShown] = useState<Enrolled | null>(null);
  const hasPasskey = methods.data?.factors.some((f) => f.method === 'passkey') === true;
  const asking = toChoose.data?.toChoose === true && methods.data !== undefined && !hasPasskey;

  const addPasskey = async () => {
    setBusy(true);
    try {
      const started = await api.call('auth.mfa.passkey-options', {});
      const credential = await registerPasskey(started.options);
      if (credential === null) {
        toast({ message: t('security.passkeyCancelled'), tone: 'danger' });
        return;
      }
      const { data } = await api.change('auth.mfa.enrol', { method: 'passkey', passkey: { passkeyId: started.passkeyId, credential } });
      api.cache.invalidate(METHODS);
      setShown(data);
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      {asking ? (
        <Notice
          tone="info"
          title={t('chooseSignIn.title')}
          data-testid="choose-sign-in"
          action={
            <div className="flex flex-wrap gap-2">
              {passkeysAvailable ? (
                <Button size="sm" variant="primary" disabled={busy} onClick={() => void addPasskey()} data-testid="choose-sign-in-passkey">
                  <Icon icon={KeyRound} size="sm" />
                  {t('security.addPasskey')}
                </Button>
              ) : null}
              <Button
                size="sm"
                variant={passkeysAvailable ? 'secondary' : 'primary'}
                disabled={busy}
                onClick={() => {
                  setPassword('');
                  setSetting(true);
                }}
                data-testid="choose-sign-in-password"
              >
                {t('chooseSignIn.password')}
              </Button>
            </div>
          }
        />
      ) : null}

      <FormDialog
        open={setting}
        onClose={() => setSetting(false)}
        testId="choose-password"
        title={t('chooseSignIn.passwordTitle')}
        submit={t('chooseSignIn.passwordSave')}
        disabled={password === ''}
        fields={['password']}
        onSubmit={async () => {
          try {
            await api.change('auth.first-password.set', { password });
            api.cache.invalidate(TO_CHOOSE);
            toast({ message: t('chooseSignIn.passwordSaved') });
            return null;
          } catch (caught) {
            return errorOf(caught);
          }
        }}
      >
        {(error) => (
          <FieldRow label={t('chooseSignIn.passwordLabel')} htmlFor="choose-password-input" error={error?.fieldMessage('password') ?? null}>
            <Input id="choose-password-input" type="password" autoFocus autoComplete="new-password" value={password} onChange={(e) => setPassword(e.target.value)} />
          </FieldRow>
        )}
      </FormDialog>

      <Dialog open={shown !== null} onOpenChange={(open) => (open ? null : setShown(null))}>
        <DialogContent title={t('security.newTitle', { method: t('security.method.passkey') })} closeLabel={t('shell.close')} data-testid="choose-sign-in-new">
          {shown ? <NewMethod enrolled={shown} /> : null}
          <div className="flex justify-end">
            <Button variant="primary" onClick={() => setShown(null)} data-testid="choose-sign-in-done">
              {t('security.done')}
            </Button>
          </div>
        </DialogContent>
      </Dialog>
    </>
  );
}
