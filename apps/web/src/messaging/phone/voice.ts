// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useCallback, useEffect, useRef, useState } from 'react';
import type { Call as VoiceCall, Device } from '@twilio/voice-sdk';
import type { Api } from '../../api/api-context.tsx';
import { recoverImport } from '../../shell/stale-build.tsx';

export type VoiceState = 'off' | 'unavailable' | 'starting' | 'ready' | 'failed';

export type VoiceProblem = 'microphone' | 'connection' | null;

export interface Voice {
  state: VoiceState;
  problem: VoiceProblem;
  failure: string | null;
  connected: boolean;
  join: (callId: string) => void;
  reject: (callId: string) => void;
  digits: (keys: string) => boolean;
  hangUp: () => void;
}

const MICROPHONE_ERRORS = new Set([31401, 31402, 31208, 31201]);

function said(error: { code?: number; message?: string; description?: string; explanation?: string } | null | undefined): string | null {
  if (!error) return null;
  const meaning = error.description ?? error.explanation ?? error.message ?? null;
  return error.code === undefined ? meaning : `${error.code}${meaning ? ` (${meaning})` : ''}`;
}

const callIdOf = (call: VoiceCall) => call.customParameters.get('call') ?? null;

export function useVoice(api: Api, canReceive: boolean | undefined, onRinging: () => void): Voice {
  const [state, setState] = useState<VoiceState>('off');
  const [problem, setProblem] = useState<VoiceProblem>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [connected, setConnected] = useState(false);
  const device = useRef<Device | null>(null);
  const pending = useRef<VoiceCall[]>([]);
  const active = useRef<VoiceCall | null>(null);
  const joining = useRef<string | null>(null);
  const ringing = useRef(onRinging);
  ringing.current = onRinging;

  const take = useCallback((call: VoiceCall) => {
    pending.current = pending.current.filter((c) => c !== call);
    active.current = call;
    const done = () => {
      if (active.current === call) {
        active.current = null;
        setConnected(false);
      }
    };
    call.on('accept', () => setConnected(true));
    call.on('disconnect', done);
    call.on('cancel', done);
    call.on('error', (error: { code?: number }) => {
      if (error.code !== undefined && MICROPHONE_ERRORS.has(error.code)) setProblem('microphone');
    });
    call.accept();
  }, []);

  useEffect(() => {
    if (api.accountScope || canReceive === undefined) return;
    setState(canReceive ? 'starting' : 'unavailable');
    setFailure(null);
    setProblem(null);
    let stopped = false;
    let made: Device | null = null;
    const token = () => api.call('calls.softphone-token', {});
    void (async () => {
      const first = await token().catch(() => null);
      if (stopped) return;
      if (!canReceive || !first?.available || first.token === null) {
        setState(canReceive ? 'failed' : 'unavailable');
        return;
      }
      try {
        const { Device: VoiceDevice } = await import('@twilio/voice-sdk');
        if (stopped) return;
        made = new VoiceDevice(first.token, { closeProtection: true, logLevel: 'error' });
        device.current = made;
        made.on('registered', () => {
          setState('ready');
          setProblem(null);
        });
        made.on('error', (error: { code?: number; message?: string; description?: string; explanation?: string }) => {
          if (error.code !== undefined && MICROPHONE_ERRORS.has(error.code)) setProblem('microphone');
          else if (made?.state !== VoiceDevice.State.Registered) {
            setState('failed');
            setProblem('connection');
            setFailure(said(error));
          }
        });
        made.on('tokenWillExpire', () => {
          void token()
            .then((next) => {
              if (next.token !== null) made?.updateToken(next.token);
            })
            .catch(() => undefined);
        });
        made.on('incoming', (call: VoiceCall) => {
          if (joining.current !== null && callIdOf(call) === joining.current) {
            joining.current = null;
            take(call);
            return;
          }
          pending.current = [...pending.current, call];
          const gone = () => {
            pending.current = pending.current.filter((c) => c !== call);
          };
          call.on('cancel', () => {
            gone();
            ringing.current();
          });
          call.on('disconnect', gone);
          call.on('reject', gone);
          ringing.current();
        });
        await made.register();
      } catch (error) {
        if (!stopped) {
          recoverImport(error);
          setState('failed');
          setProblem('connection');
          setFailure((before) => said(error as { code?: number; message?: string } | undefined) ?? before);
        }
      }
    })();
    return () => {
      stopped = true;
      made?.destroy();
      device.current = null;
      pending.current = [];
      active.current = null;
    };
  }, [api, canReceive, take]);

  const pendingOf = (callId: string) => pending.current.find((c) => callIdOf(c) === callId);

  return {
    state,
    problem,
    failure,
    connected,
    join: (callId) => {
      const call = pendingOf(callId);
      joining.current = call ? null : callId;
      if (call) take(call);
    },
    reject: (callId) => {
      const call = pendingOf(callId);
      if (!call) return;
      pending.current = pending.current.filter((c) => c !== call);
      call.reject();
    },
    digits: (keys) => {
      if (!active.current) return false;
      active.current.sendDigits(keys);
      return true;
    },
    hangUp: () => {
      joining.current = null;
      active.current?.disconnect();
      active.current = null;
      setConnected(false);
    },
  };
}
