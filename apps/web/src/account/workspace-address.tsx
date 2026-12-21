// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Input, Label } from '@mados/ui';
import { useEffect, useId, useState } from 'react';
import type { ToolOutput } from '../api/tools.generated.ts';
import { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';

interface AddressClient {
  call(name: 'accounts.workspace-address.check', input: { workspaceAddress?: string }): Promise<ToolOutput<'accounts.workspace-address.check'>>;
}

const SPELLED: Readonly<Record<string, string>> = { ä: 'ae', ö: 'oe', ü: 'ue', ß: 'ss', ø: 'oe', æ: 'ae', œ: 'oe', ł: 'l', đ: 'd', ð: 'd', þ: 'th', ı: 'i' };

export function suggested(name: string): string {
  return name
    .normalize('NFC')
    .toLowerCase()
    .replace(/[äöüßøæœłđðþı]/g, (letter) => SPELLED[letter] ?? letter)
    .normalize('NFKD')
    .replace(/\p{M}/gu, '')
    .replace(/[^a-z0-9]+/g, '-')
    .slice(0, 56)
    .replace(/^-|-$/g, '');
}

export function useWorkspaceAddress(client: AddressClient, name: string, enabled = true) {
  const { t } = useApp();
  const id = useId();
  const [edited, setEdited] = useState<string | null>(null);
  const label = edited ?? suggested(name);
  const [domain, setDomain] = useState<string | null>();
  const [checked, setChecked] = useState<{ label: string; message: string; taken: boolean }>();
  useEffect(() => {
    if (!enabled) return;
    let active = true;
    const timer = setTimeout(() => {
      void client.call('accounts.workspace-address.check', label ? { workspaceAddress: label } : {}).then((answer) => {
        if (!active) return;
        setDomain(answer.domain);
        setChecked({ label, message: answer.available === null ? '' : t(answer.available ? 'workspaceAddress.available' : 'workspaceAddress.taken'), taken: answer.available === false });
      }, (error: unknown) => {
        if (!active) return;
        const problem = error instanceof ToolCallError ? error.fieldMessage('workspaceAddress') : null;
        setChecked({ label, message: problem ?? '', taken: problem !== null });
      });
    }, label ? 250 : 0);
    return () => { active = false; clearTimeout(timer); };
  }, [client, label, enabled, t]);
  const visible = enabled && domain !== null;
  const result = checked?.label === label ? checked : undefined;
  return {
    input: visible ? { workspaceAddress: label } : {},
    blocked: visible && (!label || result?.taken === true),
    reset: () => setEdited(null),
    field: visible ? (
      <div className="flex flex-col gap-1">
        <Label htmlFor={id}>{t('workspaceAddress.label')}</Label>
        <div className="flex items-center gap-2">
          <Input id={id} name="workspaceAddress" value={label} autoCapitalize="none" spellCheck={false}
            onChange={(event) => setEdited(event.target.value.toLowerCase())}
            aria-invalid={result?.taken === true} aria-describedby={id + '-status'} />
          {domain && <span className="text-small text-text-secondary">.{domain}</span>}
        </div>
        <span id={id + '-status'} aria-live="polite" className="text-small text-text-secondary">{result?.message}</span>
      </div>
    ) : null,
  };
}
