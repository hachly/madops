// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { expandRecord } from '@airtable/blocks/base/ui';
import { useEffect, useRef, useState } from 'react';
import { CALL_GAP_MS } from './api.ts';
import type { Connection, SubAccount } from './api.ts';
import type { Plan } from './choose.tsx';
import { canSend, fieldsOf, rowOf } from './contacts.ts';
import type { Row } from './contacts.ts';
import { Icon, Note, calledBy, count } from './parts.tsx';
import { newRunId, sendAll } from './send.ts';
import type { Outcome } from './send.ts';
import { writeBack } from './write-back.ts';
import type { ContactIdFor } from './write-back.ts';

const LISTED = 50;

export function Confirm({ plan, subAccount, onSend, onBack }: { plan: Plan; subAccount: SubAccount; onSend: () => void; onBack: () => void }) {
  const total = plan.rows.length;
  const minutes = Math.round((total * CALL_GAP_MS) / 60_000);
  return (
    <section className="card confirm">
      <h2 className="big">Send {count(total, 'record')} to {calledBy(subAccount)}?</h2>
      <dl>
        <dt>From</dt><dd>{plan.table.name}<small>{plan.viewName}</small></dd>
        <dt>To</dt><dd>{calledBy(subAccount)}</dd>
        {plan.writeTo ? <><dt>Contact ID</dt><dd>Saved in {plan.writeTo.name}</dd></> : null}
      </dl>
      <p>Each record becomes a Contact. If a Contact already has the email or phone, it’s updated instead.</p>
      {plan.shared > 0 ? <Note tone="warning">{count(plan.shared, 'record shares', 'records share')} an email or phone with another one. Those end up as one Contact.</Note> : null}
      {plan.replaced > 0 ? <Note tone="warning">{count(plan.replaced, 'record already has', 'records already have')} something else in {plan.writeTo?.name}. The Contact ID replaces it.</Note> : null}
      {plan.leftOut > 0 ? <Note tone="info">{count(plan.leftOut, 'record has', 'records have')} no email or phone and won’t be sent.</Note> : null}
      <button className="primary" type="button" onClick={onSend}>Send {count(total, 'record')}</button>
      <button className="quiet" type="button" onClick={onBack}>Back</button>
      {minutes > 0 ? <p className="muted centered">Takes about {minutes === 1 ? 'a minute' : `${minutes} minutes`}.</p> : null}
    </section>
  );
}

type Outcomes = ReadonlyMap<string, Outcome>;

export function Send({ plan, connection, subAccount, onDone }: { plan: Plan; connection: Connection; subAccount: SubAccount; onDone: () => void }) {
  const [rows, setRows] = useState(plan.rows);
  const [outcomes, setOutcomes] = useState<Outcomes>(new Map());
  const [working, setWorking] = useState<'sending' | 'stopping' | 'writing' | null>('sending');
  const [halted, setHalted] = useState<string | null>(null);
  const [unwritten, setUnwritten] = useState<{ left: ContactIdFor[]; why: string | null }>({ left: [], why: null });
  const runId = useRef(newRunId());
  const stop = useRef(false);
  const started = useRef(false);

  const run = async (batch: Row[], unwrittenBefore: ContactIdFor[]): Promise<void> => {
    stop.current = false;
    setHalted(null);
    setWorking('sending');
    const ids = [...unwrittenBefore];
    const why = await sendAll({
      connection,
      runId: runId.current,
      rows: batch,
      stopped: () => stop.current,
      onOutcome: ({ row, outcome }) => {
        if (outcome.state === 'created' || outcome.state === 'updated') ids.push({ recordId: row.recordId, contactId: outcome.contactId });
        setOutcomes((before) => new Map(before).set(row.recordId, outcome));
      },
    });
    setHalted(why);
    if (plan.writeTo && ids.length > 0) {
      setWorking('writing');
      try {
        setUnwritten(await writeBack(plan.table, plan.writeTo.id, ids));
      } catch (error) {
        setUnwritten({ left: ids, why: (error as Error).message });
      }
    }
    setWorking(null);
  };

  useEffect(() => {
    if (started.current) return;
    started.current = true;
    void run(plan.rows, []);
  });

  const of = (...states: Outcome['state'][]): Row[] => rows.filter((row) => states.includes(outcomes.get(row.recordId)?.state ?? 'unsent'));
  const [created, updated, failed, unsent] = [of('created'), of('updated'), of('failed'), of('unsent')];
  const again = [...failed, ...unsent];

  const retry = async (): Promise<void> => {
    setWorking('sending');
    const query = await plan.table.selectRecordsAsync({ fields: fieldsOf(plan.match) }).catch(() => null);
    if (!query) {
      setHalted('The table or one of its matched fields is gone. Choose again.');
      setWorking(null);
      return;
    }
    const fresh = new Map(again.flatMap(({ recordId }) => {
      const record = query.getRecordByIdIfExists(recordId);
      return record ? [[recordId, rowOf(plan.table, record, plan.match)] as const] : [];
    }));
    query.unloadData();
    const gone = new Set(again.filter((row) => !fresh.has(row.recordId)).map((row) => row.recordId));
    setRows((before) => before.filter((row) => !gone.has(row.recordId)).map((row) => fresh.get(row.recordId) ?? row));
    const batch = [...fresh.values()];
    const empty = batch.filter((row) => !canSend(row));
    setOutcomes((before) => {
      const next = new Map(before);
      for (const row of batch) next.delete(row.recordId);
      for (const row of empty) next.set(row.recordId, { state: 'failed', why: 'It has no email or phone.' });
      return next;
    });
    await run(batch.filter(canSend), unwritten.left);
  };

  const open = async (row: Row): Promise<void> => {
    const query = await plan.table.selectRecordsAsync({ fields: fieldsOf(plan.match) });
    const record = query.getRecordByIdIfExists(row.recordId);
    if (record) expandRecord(record);
    query.unloadData();
  };

  const handled = rows.length - unsent.length;
  const tiles = (
    <div className="tiles" aria-live="polite">
      <div className="tile success"><b>{created.length.toLocaleString()}</b><span>Created</span></div>
      <div className="tile accent"><b>{updated.length.toLocaleString()}</b><span>Updated</span></div>
      <div className={`tile ${failed.length > 0 ? 'danger' : ''}`}><b>{failed.length.toLocaleString()}</b><span>Failed</span></div>
    </div>
  );

  if (working) {
    return (
      <section className="card">
        <h2 className="big">{working === 'writing' ? 'Saving the Contact IDs…' : working === 'stopping' ? 'Stopping…' : `Sending to ${calledBy(subAccount)}…`}</h2>
        <div className="bar" role="progressbar" aria-label="Records sent" aria-valuemin={0} aria-valuemax={rows.length} aria-valuenow={handled}><i style={{ width: `${(handled / Math.max(1, rows.length)) * 100}%` }} /></div>
        <p className="muted">{handled.toLocaleString()} of {count(rows.length, 'record')}. Keep this open until it’s done.</p>
        {tiles}
        {working === 'sending' ? <button className="quiet" type="button" onClick={() => { stop.current = true; setWorking('stopping'); }}>Stop</button> : null}
      </section>
    );
  }

  const leftOut = rows.flatMap((row) => {
    const outcome = outcomes.get(row.recordId);
    return outcome && 'leftOut' in outcome && outcome.leftOut.length > 0 ? [{ row, fields: outcome.leftOut }] : [];
  });
  const clean = again.length === 0 && unwritten.left.length === 0;
  return (
    <section className="card">
      <div className={`badge ${clean ? 'success' : 'warning'}`}><Icon name={clean ? 'check' : 'alert'} /></div>
      <h2 className="big centered">
        {again.length === 0 ? `${count(rows.length, 'record')} sent to ${calledBy(subAccount)}` : failed.length > 0 ? `${count(failed.length, 'record')} didn’t go through` : `Stopped with ${count(unsent.length, 'record')} to go`}
      </h2>
      {tiles}
      {halted ? <Note tone="danger">{halted}{unsent.length > 0 ? ` ${count(unsent.length, 'record')} not sent yet.` : ''}</Note> : null}
      {!halted && failed.length > 0 ? (
        <ul className="failures">
          {failed.slice(0, LISTED).map((row) => {
            const outcome = outcomes.get(row.recordId);
            return (
              <li key={row.recordId}>
                <button className="link" type="button" onClick={() => void open(row)}>{row.label}</button>
                <span>{outcome?.state === 'failed' ? outcome.why : ''}</span>
              </li>
            );
          })}
          {failed.length > LISTED ? <li><span>And {(failed.length - LISTED).toLocaleString()} more.</span></li> : null}
        </ul>
      ) : null}
      {!halted && failed.length > 0 && unsent.length > 0 ? <Note tone="info">{count(unsent.length, 'record')} not sent yet.</Note> : null}
      {leftOut.length > 0 ? (
        <Note tone="info">
          Another Contact already has {leftOut.length === 1 ? 'this detail' : 'these details'}, so madOps left {leftOut.length === 1 ? 'it' : 'them'} out: {leftOut.slice(0, 5).map(({ row, fields }) => `${row.label} (${fields.join(', ')})`).join('; ')}
          {leftOut.length > 5 ? ` and ${(leftOut.length - 5).toLocaleString()} more` : ''}.
        </Note>
      ) : null}
      {unwritten.left.length > 0 ? <Note tone="warning">{count(unwritten.left.length, 'Contact ID')} couldn’t be saved in {plan.writeTo?.name}. {unwritten.why}</Note> : null}
      {!clean ? <button className="primary" type="button" onClick={() => void retry()}>{again.length > 0 ? `${failed.length > 0 ? 'Retry' : 'Send'} ${count(again.length, 'record')}` : 'Try again'}</button> : null}
      <button className={clean ? 'primary' : 'quiet'} type="button" onClick={onDone}>Done</button>
    </section>
  );
}
