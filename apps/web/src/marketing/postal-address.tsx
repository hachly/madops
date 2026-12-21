// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, Notice } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { useState, type FormEvent } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { useAllowed } from '../api/boot.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { ADDRESS_FIELDS, AddressFields, addressChanges, addressDraftOf, type Address } from '../account/business-profile.tsx';
import { useAct } from '../money/common.tsx';
import { SettingsCardBody } from '../settings/section.tsx';

export type MissingAddress = 'street' | 'city';

const ADDRESS_READS = ['sending-businesses.list', 'clients.get', 'clients.list', 'session.get', 'session.boot'] as const;
const UPDATE = ['clients.update'] as const;

export function useMissingAddress(subAccountId: string, marketing: boolean): MissingAddress | null {
  const list = useToolQuery('sending-businesses.list', marketing ? { limit: 100 } : null);
  const businesses = list.data?.sendingBusinesses;
  if (!marketing || businesses === undefined) return null;
  const business = businesses.find((b) => b.subAccountIds.includes(subAccountId)) ?? businesses[0];
  const address = business?.postalAddress ?? null;
  if (address === null) return 'street';
  return address.city.trim() === '' ? 'city' : null;
}

export function PostalAddressNotice({ subAccountId, missing }: { subAccountId: string; missing: MissingAddress }) {
  const { t } = useApp();
  const { allowed } = useAllowed(UPDATE);
  const [adding, setAdding] = useState(false);
  const may = allowed?.has('clients.update') ?? false;
  return (
    <>
      <Notice
        tone="warning"
        title={t('marketing.email.address.title')}
        description={t(missing === 'city' ? 'marketing.email.address.noCity' : 'marketing.email.address.noStreet')}
        action={
          may ? (
            <Button size="sm" variant="secondary" onClick={() => setAdding(true)} data-testid="email-address-add">
              {t('marketing.email.address.add')}
            </Button>
          ) : (
            <Button size="sm" variant="ghost" asChild>
              <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: 'business-profile' }} data-testid="email-address-open">
                {t('marketing.email.address.open')}
              </Link>
            </Button>
          )
        }
        data-testid="email-address-missing"
      />
      {adding ? <AddressDialog subAccountId={subAccountId} onClose={() => setAdding(false)} /> : null}
    </>
  );
}

function AddressDialog({ subAccountId, onClose }: { subAccountId: string; onClose: () => void }) {
  const { t } = useApp();
  const profile = useToolQuery('clients.get', { id: subAccountId });
  const p = profile.data;
  return (
    <Dialog open onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('marketing.email.address.dialog')} description={t('marketing.email.address.dialogHint')} closeLabel={t('shell.close')} data-testid="email-address-dialog">
        {p ? <AddressForm key={p.id} profile={p} onClose={onClose} /> : profile.error ? <Notice tone="danger" title={profile.error.message} /> : null}
      </DialogContent>
    </Dialog>
  );
}

function AddressForm({ profile, onClose }: { profile: { id: string; address: Address | null; country: string | null }; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const [draft, setDraft] = useState(() => addressDraftOf(profile.address, profile.country));
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const changes = addressChanges(draft, profile);
  const ready = Object.keys(changes).length > 0 && draft.line1.trim() !== '' && draft.city.trim() !== '' && draft.country.trim() !== '';
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!ready || busy) return;
    setBusy(true);
    setError(null);
    const done = await act({
      tool: 'clients.update',
      input: { id: profile.id, ...changes },
      done: () => t('profile.saved'),
      refresh: [...ADDRESS_READS],
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    setBusy(false);
    if (done) onClose();
  };
  const fieldError = (path: string) => error?.fieldMessage(path) ?? null;
  const shown = error && !ADDRESS_FIELDS.some((f) => error.fieldMessage(f) !== null) ? error.message : null;
  return (
    <form className="flex flex-col gap-3" onSubmit={(e) => void submit(e)}>
      {shown ? <Notice tone="danger" title={shown} /> : null}
      <SettingsCardBody>
        <AddressFields value={draft} onChange={setDraft} fieldError={fieldError} idPrefix="email-address" />
      </SettingsCardBody>
      <div className="flex justify-end gap-2">
        <Button variant="ghost" onClick={onClose}>
          {t('records.cancel')}
        </Button>
        <Button type="submit" variant="primary" disabled={!ready || busy} data-testid="email-address-save">
          {t('profile.save')}
        </Button>
      </div>
    </form>
  );
}
