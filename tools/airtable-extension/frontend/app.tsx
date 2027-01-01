// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { Session } from '@airtable/blocks/base/models';
import { installationId } from '@airtable/blocks/base';
import { useBase, useSession } from '@airtable/blocks/base/ui';
import { useState } from 'react';
import { connect } from './api.ts';
import type { Connection, SubAccount } from './api.ts';
import { Choose } from './choose.tsx';
import type { Plan } from './choose.tsx';
import { Connect } from './connect.tsx';
import { Mark, Note, calledBy } from './parts.tsx';
import { readSaved, writeSaved } from './saved.ts';
import type { Saved } from './saved.ts';
import { Confirm, Send } from './sending.tsx';

export function App() {
  const session: Session = useSession();
  const userId = session.currentUser?.id;
  return <main className="app">{userId ? <Signed key={userId} userId={userId} /> : <Note tone="info">Sign in to Airtable to send records to madOps.</Note>}</main>;
}

async function replacedBy(plan: Plan): Promise<number> {
  const { writeTo } = plan;
  if (!writeTo) return 0;
  const query = await plan.table.selectRecordsAsync({ fields: [writeTo.id] });
  const replaced = plan.rows.filter(({ recordId }) => {
    const text = query.getRecordByIdIfExists(recordId)?.getCellValueAsString(writeTo).trim() ?? '';
    return text !== '' && !/^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(text);
  }).length;
  query.unloadData();
  return replaced;
}

function Signed({ userId }: { userId: string }) {
  const base = useBase();
  const [saved, setSaved] = useState<Saved>(() => readSaved(installationId, userId));
  const [kept, setKept] = useState(true);
  const [connecting, setConnecting] = useState(false);
  const [stage, setStage] = useState<{ at: 'choose' } | { at: 'confirm' | 'send'; plan: Plan }>({ at: 'choose' });
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const save = (next: Saved): void => {
    setSaved(next);
    setKept(writeSaved(installationId, userId, next));
  };
  const connected = (connection: Connection, subAccount: SubAccount): void => {
    save({ ...saved, connection, subAccount });
    setConnecting(false);
    setProblem(null);
  };

  const { connection, subAccount } = saved;
  if (!connection || !subAccount || connecting) return <Connect onConnected={connected} onCancel={connection ? () => setConnecting(false) : undefined} />;

  const review = async (plan: Plan): Promise<void> => {
    setBusy(true);
    setProblem(null);
    try {
      const answer = await connect(connection);
      if (answer.state !== 'ready') throw new Error('This key no longer works in its Sub-account. Connect again.');
      save({ ...saved, connection: answer.connection, subAccount: answer.subAccount });
      setStage({ at: 'confirm', plan: { ...plan, replaced: await replacedBy(plan) } });
    } catch (error) {
      setProblem((error as Error).message);
    } finally {
      setBusy(false);
    }
  };
  const disconnect = (): void => {
    const next = { ...saved };
    delete next.connection;
    delete next.subAccount;
    save(next);
  };

  return (
    <div className="screen">
      <header className="top">
        <Mark />
        <div><small>Sending to</small><strong title={calledBy(subAccount)}>{calledBy(subAccount)}</strong></div>
        {stage.at === 'choose' ? (
          <nav>
            <button className="link" type="button" onClick={() => setConnecting(true)}>Change</button>
            <button className="link" type="button" onClick={disconnect}>Disconnect</button>
          </nav>
        ) : null}
      </header>
      {!kept && stage.at === 'choose' ? <Note tone="warning">This browser doesn’t let the extension keep your key. You’ll enter it again next time.</Note> : null}
      {!subAccount.name && stage.at === 'choose' ? <Note tone="info">To see the Sub-account’s name here, give the key view in Sub-accounts.</Note> : null}
      {stage.at === 'choose' ? (
        <Choose
          base={base}
          tableId={saved.tableId}
          choices={saved.tables}
          problem={problem}
          busy={busy}
          onChange={(tableId, choice) => {
            setProblem(null);
            save({ ...saved, tableId, tables: { ...saved.tables, [tableId]: choice } });
          }}
          onReview={(plan) => void review(plan)}
        />
      ) : null}
      {stage.at === 'confirm' ? <Confirm plan={stage.plan} subAccount={subAccount} onSend={() => setStage({ at: 'send', plan: stage.plan })} onBack={() => setStage({ at: 'choose' })} /> : null}
      {stage.at === 'send' ? <Send plan={stage.plan} connection={connection} subAccount={subAccount} onDone={() => setStage({ at: 'choose' })} /> : null}
    </div>
  );
}
