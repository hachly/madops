// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { useState } from 'react';
import type { FormEvent } from 'react';
import { connect } from './api.ts';
import type { Connected, Connection, SubAccount } from './api.ts';
import { Icon, Labelled, Mark, Note } from './parts.tsx';

interface Props {
  onConnected: (connection: Connection, subAccount: SubAccount) => void;
  onCancel: (() => void) | undefined;
}

export function Connect({ onConnected, onCancel }: Props) {
  const [apiKey, setApiKey] = useState('');
  const [subAccountId, setSubAccountId] = useState('');
  const [asked, setAsked] = useState<Exclude<Connected, { state: 'ready' }> | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const submit = async (event: FormEvent): Promise<void> => {
    event.preventDefault();
    setBusy(true);
    setProblem(null);
    try {
      const chosen = subAccountId.trim();
      const answer = await connect({ apiKey, ...(asked && chosen ? { subAccountId: chosen } : {}) });
      if (answer.state === 'ready') return onConnected(answer.connection, answer.subAccount);
      setAsked(answer);
      setSubAccountId('');
    } catch (error) {
      setProblem((error as Error).message);
    } finally {
      setBusy(false);
    }
  };
  const again = (change: () => void): void => {
    change();
    setAsked(null);
    setProblem(null);
  };

  return (
    <form className="screen" onSubmit={(event) => void submit(event)}>
      <header className="hero">
        <Mark size={44} />
        <h1>Turn records into Contacts</h1>
        <p>Pick records in this base and send them to madOps, ready for follow-up.</p>
      </header>
      <section className="card">
        <Labelled label="API key" hint="In madOps, open Settings, API keys. Give the key view, create and edit in Contacts, view in Sub-accounts, and an end date. Nothing else.">
          <input type="password" autoComplete="off" spellCheck={false} placeholder="psk_…" value={apiKey} onChange={(e) => again(() => setApiKey(e.target.value))} required />
        </Labelled>
        {asked?.state === 'choose' ? (
          <Labelled label="Sub-account" hint="Where the Contacts go.">
            <select value={subAccountId} onChange={(e) => setSubAccountId(e.target.value)} required>
              <option value="">Choose…</option>
              {asked.subAccounts.map((s) => (
                <option key={s.id} value={s.id}>{s.name}</option>
              ))}
            </select>
          </Labelled>
        ) : null}
        {asked?.state === 'name' ? (
          <Labelled label="Sub-account ID" hint="This key needs to be told which Sub-account to work in.">
            <input type="text" autoComplete="off" spellCheck={false} value={subAccountId} onChange={(e) => setSubAccountId(e.target.value)} required />
          </Labelled>
        ) : null}
        {problem ? <Note tone="danger">{problem}</Note> : null}
        <button className="primary" type="submit" disabled={busy}>{busy ? 'Checking…' : asked ? 'Continue' : 'Connect'}</button>
        {onCancel ? <button className="quiet" type="button" onClick={onCancel}>Cancel</button> : null}
      </section>
      <p className="private"><Icon name="lock" /> Your key stays in this browser. Others who use this base can’t see it and connect with their own.</p>
    </form>
  );
}
