// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Dialog, DialogContent, Icon, Notice } from '@mados/ui';
import { RefreshCw } from 'lucide-react';
import { useState } from 'react';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { useAct } from '../../money/common.tsx';

export const asksAgreed = (network: string | undefined): boolean => network === 'google-ads';

export function AgreedBox({ agreed, onChange }: { agreed: boolean; onChange: (agreed: boolean) => void }) {
  const { t } = useApp();
  return (
    <label className="flex min-h-11 items-center gap-2 text-body text-text">
      <Checkbox checked={agreed} onCheckedChange={(on) => onChange(on === true)} data-testid="audience-agreed" />
      {t('ads.settings.audiences.agreed')}
    </label>
  );
}

export function SendAgain({ audience: a, network, refresh, testId }: { audience: ToolOutput<'ad-audiences.list'>['audiences'][number]; network: string | undefined; refresh: string[]; testId: string }) {
  const { t } = useApp();
  const act = useAct();
  const [open, setOpen] = useState(false);
  const [agreed, setAgreed] = useState<boolean>();
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const close = () => {
    setOpen(false);
    setAgreed(undefined);
  };
  const send = async () => {
    setError(null);
    setBusy(true);
    const done = () => t('ads.settings.audiences.sentAgain', { name: a.name });
    const onError = (e: { message: string }) => {
      setError(e.message);
      return true;
    };
    const out = await act({ tool: 'ad-audiences.sync', input: { id: a.id, ...(agreed === undefined ? {} : { adsConsent: agreed }) }, done, refresh, undoable: false, ...(open ? { onError } : {}) });
    setBusy(false);
    if (out) close();
  };
  const ask = () => {
    setError(null);
    setOpen(true);
  };
  return (
    <>
      <Button size="icon-sm" variant="ghost" disabled={busy || network === undefined} aria-label={t('ads.settings.audiences.sendAgain')} onClick={() => (asksAgreed(network) ? ask() : void send())} data-testid={testId}>
        <Icon icon={RefreshCw} size="sm" />
      </Button>
      <Dialog open={open} onOpenChange={(o) => (o ? null : close())}>
        <DialogContent title={t('ads.settings.audiences.sendTitle', { name: a.name })} closeLabel={t('shell.close')} data-testid="audience-send-dialog">
          <div className="flex flex-col gap-4">
            <AgreedBox agreed={agreed ?? a.adsConsent} onChange={setAgreed} />
            {a.adsConsent && agreed === false ? <p className="text-small text-text-muted">{t('ads.settings.audiences.agreedBack')}</p> : null}
            {error ? <Notice tone="danger" title={error} data-testid="audience-send-error" /> : null}
            <div className="flex justify-end gap-2">
              <Button onClick={close}>{t('ads.settings.cancel')}</Button>
              <Button variant="primary" disabled={busy} aria-busy={busy || undefined} onClick={() => void send()} data-testid="audience-send">
                {t('ads.settings.audiences.send')}
              </Button>
            </div>
          </div>
        </DialogContent>
      </Dialog>
    </>
  );
}
