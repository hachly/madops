// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, FieldRow, Input, Mono, Notice, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea } from '@mados/ui';
import { displayPhone } from '@mados/shared/phone';
import { useEffect, useState } from 'react';
import { useApp } from '../../app-context.tsx';
import { base64Of } from '../../conversations/composer.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadError, useSettingsChange } from '../../settings/access.tsx';
import { SettingsCard } from '../../settings/section.tsx';
import { useDraft } from '../../shared/drafts.ts';
import { useWholeList } from '../../shared/pages.tsx';
import { ProviderText } from '../../shared/provider-text.tsx';
import { AddressFields, addressOf, useExamplePhone, useNoAddress, type AddressDraft } from './address-fields.tsx';
import { StatusBadge } from './phone-status.tsx';

export function PortDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  type Letter = { fileName: string; contentType: string; contentBase64: string };
  const draft = useDraft<{ numbers: string; carrier: string; account: string; pin: string; authorised: string; address: AddressDraft; letter: Letter | null }>('port:new');
  const was = draft.start;
  const [numbers, setNumbers] = useState(was?.numbers ?? '');
  const example = useExamplePhone();
  const [carrier, setCarrier] = useState(was?.carrier ?? '');
  const [account, setAccount] = useState(was?.account ?? '');
  const [pin, setPin] = useState(was?.pin ?? '');
  const [authorised, setAuthorised] = useState(was?.authorised ?? '');
  const noAddress = useNoAddress();
  const [address, setAddress] = useState<AddressDraft>(was?.address ?? noAddress);
  const [letter, setLetter] = useState<Letter | null>(was?.letter ?? null);
  const [problem, setProblem] = useState<string | null>(null);
  useEffect(() => {
    if (open) draft.keep({ numbers, carrier, account, pin, authorised, address, letter });
  }, [open, numbers, carrier, account, pin, authorised, address, letter]);
  const list = numbers.split(/[\s,;]+/).map((n) => n.trim()).filter(Boolean);
  const postal = addressOf(address);
  const ready = list.length > 0 && carrier.trim() && account.trim() && authorised.trim() && postal !== null && letter !== null;
  const pick = (file: File | undefined) => {
    if (!file) return setLetter(null);
    void base64Of(file).then((contentBase64) => setLetter({ fileName: file.name, contentType: file.type || 'application/pdf', contentBase64 }));
  };
  const save = async () => {
    if (postal === null) return;
    setProblem(null);
    const done = await change({
      tool: 'phone-ports.create',
      input: {
        numbers: list,
        carrier: carrier.trim(),
        accountNumber: account.trim(),
        ...(pin.trim() ? { accountPin: pin.trim() } : {}),
        authorisedName: authorised.trim(),
        address: postal,
        ...(letter ? { authorisation: letter } : {}),
      },
      done: () => t('messaging.phone.portSubmitted'),
      refresh: ['phone-ports.list'],
      onError: (error) => {
        setProblem(error.message);
        return true;
      },
    });
    if (!done.ok) return;
    draft.clear();
    onClose();
  };
  const field = (id: string, label: MessageKey, value: string, set: (v: string) => void) => (
    <FieldRow label={t(label)} htmlFor={id}>
      <Input id={id} value={value} onChange={(e) => set(e.target.value)} />
    </FieldRow>
  );
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? undefined : onClose())}>
      <DialogContent title={t('messaging.phone.addPort')} description={t('messaging.phone.portHint')} closeLabel={t('shell.close')}>
        <div className="flex flex-col gap-3">
          <FieldRow label={t('messaging.phone.portNumbers')} htmlFor="port-numbers">
            <Textarea id="port-numbers" value={numbers} onChange={(e) => setNumbers(e.target.value)} className="min-h-16 font-mono" placeholder={example} />
          </FieldRow>
          {field('port-carrier', 'messaging.phone.carrier', carrier, setCarrier)}
          {field('port-account', 'messaging.phone.accountNumber', account, setAccount)}
          {field('port-pin', 'messaging.phone.accountPin', pin, setPin)}
          {field('port-name', 'messaging.phone.authorisedName', authorised, setAuthorised)}
          <AddressFields id="port-address" label={t('messaging.phone.serviceAddress')} value={address} onChange={setAddress} />
          <FieldRow label={t('messaging.phone.letter')} htmlFor="port-letter">
            <Input id="port-letter" type="file" accept="application/pdf,image/png,image/jpeg" onChange={(e) => pick(e.target.files?.[0])} data-testid="port-letter" />
          </FieldRow>
          {problem ? <Notice tone="danger" title={t('messaging.phone.refused')} description={<ProviderText message={problem} />} /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={!ready} onClick={() => void save()} data-testid="port-save">
              {t('messaging.phone.submit')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function Ports() {
  const { t, format } = useApp();
  const list = useWholeList('phone-ports.list', 'ports', {});
  const rows = (list.data?.ports ?? []).filter((p) => p.status !== 'completed' && p.status !== 'cancelled');
  if (list.error) return <ReadError error={list.error} onRetry={() => void list.refresh()} />;
  if (rows.length === 0) return null;
  return (
    <SettingsCard title={t('messaging.phone.ports')} data-testid="phone-ports">
      <Table aria-label={t('messaging.phone.ports')}>
        <TableHeader>
          <TableRow>
            <TableHead className="ps-0">{t('messaging.phone.portNumbers')}</TableHead>
            <TableHead>{t('messaging.phone.state')}</TableHead>
            <TableHead className="pe-0">{t('messaging.phone.submitted')}</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {rows.map((p) => (
            <TableRow key={p.id} data-testid="phone-port">
              <TableCell className="ps-0">
                <Mono className="text-mono-meta text-text">{p.numbers.map((n) => displayPhone(n)).join(', ')}</Mono>
              </TableCell>
              <TableCell>
                <StatusBadge status={p.status} />
                {p.rejectionReason ? <span className="block text-caption text-danger"><ProviderText message={p.rejectionReason} /></span> : null}
              </TableCell>
              <TableCell className="pe-0">
                <Mono className="text-mono-meta text-text-secondary">{format.date(new Date(p.submittedAt))}</Mono>
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </SettingsCard>
  );
}
