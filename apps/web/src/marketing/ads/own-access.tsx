// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Combobox, Input, Label } from '@mados/ui';
import { useState } from 'react';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { BusyIcon } from '../../shared/sign-in-wait.tsx';

export type Access = 'own' | 'portfolio';
export type OwnChoices = NonNullable<ToolOutput<'ad-accounts.connect'>['choices']>;
export interface Picked {
  pending: string;
  adAccountRef: string;
  pageRefs: string[];
}

const MANY = 8;
export const META = 'Meta';

export function AccessLine({ value }: { value: Access }) {
  const { t } = useApp();
  return <p className="text-body text-text">{t(value === 'own' ? 'marketing.adAccounts.access.keepTicked' : 'marketing.adAccounts.access.portfolioHint')}</p>;
}

export function AccessLink({ value, disabled, onChange }: { value: Access; disabled: boolean; onChange: (access: Access) => void }) {
  const { t } = useApp();
  const other = value === 'own' ? 'portfolio' : 'own';
  return (
    <button
      type="button"
      className="self-center text-small text-text-accent hover:underline disabled:text-text-muted disabled:no-underline"
      disabled={disabled}
      onClick={() => onChange(other)}
      data-testid={`connect-access-${other}`}
    >
      {t(value === 'own' ? 'marketing.adAccounts.access.portfolio' : 'shell.menu.back')}
    </button>
  );
}

export function PickOwn({ choices, onPick, onAgain }: { choices: OwnChoices; onPick: (picked: Picked) => Promise<boolean>; onAgain: () => void }) {
  const { t } = useApp();
  const [account, setAccount] = useState<string | null>(choices.adAccounts.length === 1 ? (choices.adAccounts[0]?.ref ?? null) : null);
  const [pages, setPages] = useState<string[]>(choices.pages.length === 1 ? choices.pages.map((p) => p.ref) : []);
  const [query, setQuery] = useState('');
  const [busy, setBusy] = useState(false);
  const asked = query.trim().toLowerCase();
  const shown = choices.pages.filter((p) => pages.includes(p.ref) || p.name.toLowerCase().includes(asked));
  const pick = async () => {
    if (account === null) return;
    setBusy(true);
    if (!(await onPick({ pending: choices.pending, adAccountRef: account, pageRefs: pages }))) setBusy(false);
  };
  return (
    <div className="flex flex-col gap-3" data-testid="connect-own-pick">
      <div className="flex flex-col gap-1">
        <Label htmlFor="connect-own-account">{t('marketing.adAccounts.pick.account')}</Label>
        <Combobox
          id="connect-own-account"
          testId="connect-own-account"
          disabled={busy}
          options={choices.adAccounts.map((a) => ({ id: a.ref, label: a.name, hint: a.ref.replace('act_', '') }))}
          value={account}
          onValueChange={setAccount}
          text={{ label: t('marketing.adAccounts.pick.account'), placeholder: t('marketing.adAccounts.pick.choose'), search: t('marketing.adAccounts.pick.search'), empty: t('marketing.adAccounts.pick.none') }}
        />
      </div>
      <fieldset className="flex flex-col gap-2" disabled={busy}>
        <legend className="pb-1 text-small-medium">{t('marketing.adAccounts.pick.pages')}</legend>
        {choices.pages.length > MANY ? <Input aria-label={t('marketing.adAccounts.pick.search')} placeholder={t('marketing.adAccounts.pick.search')} value={query} onChange={(e) => setQuery(e.target.value)} data-testid="connect-own-search" /> : null}
        <ul className="flex max-h-56 flex-col gap-1 overflow-y-auto">
          {shown.map((p) => (
            <li key={p.ref}>
              <Label className="flex items-center gap-2 py-1 text-body">
                <Checkbox checked={pages.includes(p.ref)} onCheckedChange={(on) => setPages(on === true ? [...pages, p.ref] : pages.filter((r) => r !== p.ref))} data-testid="connect-own-page" />
                {p.name}
              </Label>
            </li>
          ))}
        </ul>
        {shown.length === 0 ? <p className="text-body text-text-muted">{t('marketing.adAccounts.pick.none')}</p> : null}
      </fieldset>
      {choices.leads === false ? <p className="text-body text-text" data-testid="connect-own-no-leads">{t('marketing.adAccounts.pick.noLeads')}</p> : null}
      <div className="flex flex-wrap gap-2">
        <Button variant="primary" disabled={busy || account === null || pages.length === 0} aria-busy={busy || undefined} onClick={() => void pick()} data-testid="connect-own-finish">
          <BusyIcon busy={busy} />
          {t('marketing.accounts.finish')}
        </Button>
        <Button variant="ghost" disabled={busy} onClick={onAgain} data-testid="connect-own-again">
          {t('marketing.adAccounts.pick.again')}
        </Button>
      </div>
    </div>
  );
}
