// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { setTimeout as sleep } from 'node:timers/promises';
import { type JobContext, beta, defineAgent, llm, voice } from '@livekit/agents';
import { ParticipantKind, RoomEvent, TrackKind, type RemoteParticipant, type RemoteTrack } from '@livekit/rtc-node';
import { AgentDispatchClient, RoomServiceClient } from 'livekit-server-sdk';
import { Signals, whenAnswered } from './answer.ts';
import { CallerVoice } from './caller-voice.ts';
import { EchoCanceller } from './echo.ts';
import { FISH_BRAIN, runFishCall, TRANSFER, type FishLine } from './engines/fish-live.ts';
import { REPLY_MS } from './engines/muse-live.ts';
import { OUTPUT_RULES, brainFor, brainOf, thinkingOf, type Noted } from './engines/pipeline.ts';
import { LOOKUPS, askPlanner, plannerFor } from './engines/planner.ts';
import { LIVE_ON_VERTEX, PLANNER, isMuse, isOpenAi, plainly, speakerOf, talkerOf } from './engines/speaker.ts';
import { EventRefused, post } from './events.ts';
import { reportError } from './log.ts';
import { workerOf, type CallSetup, type Line } from './setup.ts';

const onLiveKitCloud = /\.livekit\.cloud$/.test(new URL(process.env['LIVEKIT_URL'] || 'wss://x.livekit.cloud').hostname);

const noiseCancellation = onLiveKitCloud ? (await import('@livekit/noise-cancellation-node')).TelephonyBackgroundVoiceCancellation() : undefined;

const TEST_TOPIC = 'mados.test';
const ALIVE_MS = 4_000;
const GO_ON_MS = 2_000;
const HELLO_MS = 700;
const HELD_MS = 2_000;
const SLOW_LOOKUP_MS = 3_000;
const LAST_WORDS_MS = 20_000;
const FIRST_SOUND_MS = 20_000;
const APOLOGY_MS = 6_000;
const FISH_LAST_WORDS_MS = 3_000;
const TIME_UP_S = 6;

const TIME_UP = "I'm sorry, we've reached the time limit for this call.";
const STOPPED = "I'm sorry, this call can't go on.";
const HAND_OVER = 'take_message';
const RING_MS = 50_000;
const NOBODY = 'Nobody answered, and the caller is still with you.';
const LAST_WORDS = 'The call is ending. If your instructions have you say something before it does and you have not said it yet, say it now. Otherwise say nothing.';
const HELD = 'The caller is on hold, so the call goes on. Say nothing until they are back.';
const GREET = 'You speak first: start the call as your instructions say.';
const NOBODY_SPEAKS = 'Neither of you has said anything for a while. If they are waiting for something from you, give it to them now. If not: ';
const NOBODY_SPEAKS_OR_END = 'Neither of you has said anything for a while. Do the one that fits:\n- The conversation is over: call `end_call`.\n- They are waiting for something from you: give it to them now.\n- Neither: ';
const STILL_RINGING = "The person's phone is ringing right now, and nobody knows yet whether they will answer. Say only that it is still ringing, and be very brief.";
const STILL_RINGING_MS = 6_000;
const STILL_LOOKING = 'You are still looking that up and it is taking a little while. Update them on your progress, but be very brief.';

process.on('uncaughtException', (error) => reportError('a call error that nothing caught', error));
process.on('unhandledRejection', (error) => reportError('a call promise that nothing caught', error));

const messageOf = (error: unknown): string => (error instanceof Error ? error.message : String(error)).slice(0, 500);
const isCaller = (p: RemoteParticipant): boolean => p.kind === ParticipantKind.SIP || p.kind === ParticipantKind.STANDARD;
const isRinging = (p: RemoteParticipant): boolean => p.kind === ParticipantKind.SIP && ['dialing', 'ringing'].includes(p.attributes['sip.callStatus'] ?? '');
const phoneOrWeb = (p: RemoteParticipant): string => (p.kind === ParticipantKind.SIP ? 'phone' : 'web');

function historyOf(lines: readonly Line[], inTurns: boolean): llm.ChatContext {
  const ctx = llm.ChatContext.empty();
  if (inTurns) for (const line of lines) ctx.addMessage({ role: line.role, content: line.text });
  else if (lines.length > 0) ctx.addMessage({ role: 'user', content: `<call_so_far>\n${lines.map((line) => `${line.role === 'user' ? 'Caller' : 'You'}: ${line.text}`).join('\n')}\n</call_so_far>` });
  return ctx;
}

function otherVoice(given: CallSetup): CallSetup {
  const other: CallSetup = { ...given, engine: given.engine === LIVE_ON_VERTEX ? 'pipeline' : LIVE_ON_VERTEX };
  delete other.liveModel;
  delete other.talker;
  delete other.talkerVoice;
  delete other.thinking;
  delete other.brain;
  return other;
}

export default defineAgent({
  entry: async (ctx: JobContext) => {
    const worker = workerOf(process.env);
    await ctx.connect();
    const room = ctx.room;
    const name = room.name ?? '';
    const signals = new Signals(room);
    const [url, key, secret] = [process.env['LIVEKIT_URL'] ?? '', process.env['LIVEKIT_API_KEY'] ?? '', process.env['LIVEKIT_API_SECRET'] ?? ''];
    const rooms = new RoomServiceClient(url, key, secret);
    const closeRoom = (): Promise<void> => rooms.deleteRoom(name).catch(() => rooms.deleteRoom(name)).catch((error: unknown) => reportError('closing the room', error, name));
    const people = (): RemoteParticipant[] => [...room.remoteParticipants.values()].filter(isCaller);

    let lastSentAt = 0;
    let onStop: ((why: string) => void) | null = null;
    let held = false;
    let heldAt = 0;
    const send = async (data: Record<string, unknown>): Promise<Record<string, unknown>> => {
      if (data['event'] !== 'answer-check' && data['event'] !== 'room-finished') lastSentAt = Date.now();
      const answer = await post(worker.events, { ...data, room: name });
      if (typeof answer['stop'] === 'string') onStop?.(answer['stop']);
      if (data['event'] === 'alive') {
        if (held || answer['held'] === true) heldAt = Date.now();
        held = answer['held'] === true;
      }
      return answer;
    };
    const onHold = (): Promise<boolean> =>
      Promise.race([send({ event: 'alive' }).then((answer) => answer['held'] === true), sleep(HELD_MS, false, { ref: false })]).catch(() => false);
    const report = (data: Record<string, unknown>, tries = 3): void => {
      void send(data).catch((error: unknown) => {
        if (tries > 1) setTimeout(() => report(data, tries - 1), 2_000);
        else reportError(`sending the call's ${String(data['event'])} event`, error, name);
      });
    };

    const metadata = ((): Record<string, unknown> => {
      try {
        return JSON.parse(room.metadata ?? '{}') as Record<string, unknown>;
      } catch {
        return {};
      }
    })();
    const mark = (more: Record<string, unknown>): Promise<unknown> => rooms.updateRoomMetadata(name, JSON.stringify({ ...metadata, opened: true, ...more })).catch((error: unknown) => reportError('marking the room', error, name));
    const resumed = metadata['opened'] === true;
    let setup: CallSetup;
    let refusedAt = Infinity;
    for (let attempt = 0; ; attempt++) {
      try {
        const given = (await send({ event: 'setup', resume: resumed, failed: metadata['failed'] === true, goOn: Date.now() - refusedAt > GO_ON_MS }))['session'] as CallSetup | null | undefined;
        if (!given) {
          ctx.shutdown('the API has no call in this room');
          return;
        }
        setup = metadata['failed'] === true && metadata['failedOn'] === (given.engine ?? 'pipeline') ? otherVoice(given) : given;
        break;
      } catch (error) {
        if (attempt >= 20) throw error;
        refusedAt = Math.min(refusedAt, Date.now());
        await sleep(500);
      }
    }
    if (!resumed) void mark({});

    let early: Record<string, unknown>[] | null = [];
    const show = (data: Record<string, unknown>): void => {
      if (setup.test !== true) return;
      if (early) early.push(data);
      else void room.localParticipant?.publishData(new TextEncoder().encode(JSON.stringify(data)), { reliable: true, topic: TEST_TOPIC }).catch(() => undefined);
    };
    const showRuns = (parts: Record<string, string>): void => {
      const waiting = early ?? [];
      early = null;
      for (const data of [{ type: 'runs', parts }, ...waiting]) show(data);
    };
    const timeline = (said: Record<string, unknown>): void => {
      const line = { at: new Date().toISOString(), ...said };
      report({ event: 'timeline', line });
      show({ type: 'timeline', line });
    };

    const heard: Line[] = [...(setup.history ?? [])];
    let toolsRunning = 0;
    let toolDoneAt = 0;
    const busy = async <T>(work: Promise<T>): Promise<T> => {
      toolsRunning++;
      return work.finally(() => {
        toolsRunning--;
        toolDoneAt = Date.now();
      });
    };
    const rungOut = async (): Promise<string> => {
      for (const from = Date.now(); Date.now() - from < RING_MS && people().length > 0; ) {
        await sleep(1_000);
        const answer = await send({ event: 'alive' }).catch(() => null);
        if (answer && answer['ringing'] === undefined) break;
      }
      return NOBODY;
    };
    let ringing: Promise<unknown> | null = null;
    const runTool = (tool: string, input: unknown): Promise<unknown> => {
      if (tool !== TRANSFER) return runOnce(tool, input);
      return (ringing ??= runOnce(tool, input)
        .then((result) => (setup.test ? result : busy(rungOut())))
        .finally(() => (ringing = null)));
    };
    const runOnce = async (tool: string, input: unknown): Promise<unknown> => {
      const started = Date.now();
      show({ type: 'tool', tool });
      const unknown = /^(tool_|mcp-)/.test(tool) ? 'It is not known yet whether this worked; it may still go through. Do not start it again. Tell them it is not confirmed.' : null;
      const asked = send({ event: 'tool', name: tool, input }).catch((error: unknown) => ({ result: { outcome: 'refused', error: unknown ?? (error instanceof EventRefused ? `${error.message} ${error.said}` : messageOf(error)) } }));
      const late = sleep(setup.toolSeconds * 1_000, { result: { outcome: 'not-confirmed', error: unknown ?? "This didn't come back in time, so it isn't confirmed." } }, { ref: false });
      const { outcome, error, result } = ((await busy(Promise.race<Record<string, unknown>>([asked, late])))['result'] ?? { outcome: 'refused', error: 'No answer.' }) as Record<string, unknown>;
      timeline({ kind: 'tool', tool, ms: Date.now() - started, outcome: outcome ?? null, ...(typeof error === 'string' ? { error } : {}) });
      if (typeof error !== 'string') return result;
      throw new llm.ToolError(error);
    };

    let answeredAt = 0;
    let opened = false;
    let spokeAt = 0;
    let startedAt = 0;
    let machine = false;
    let ending = false;
    let handedOver = false;
    let closed = false;

    const stopFor = async (why: string, end: () => Promise<void>): Promise<void> => {
      if (ending || machine || closed || handedOver) return;
      ending = true;
      timeline({ kind: 'warning', warning: `${why}, so the call ended.` });
      if (setup.tools.some((tool) => tool.name === HAND_OVER)) await runTool(HAND_OVER, { reason: `${why}.` }).catch(() => undefined);
      await end();
    };

    const startOver = async (why: string): Promise<void> => {
      if (ending || handedOver) return;
      timeline({ kind: 'error', error: why });
      if (metadata['failed'] === true) {
        ending = true;
        await closeRoom();
        return;
      }
      handedOver = true;
      await mark({ failed: true, failedOn: setup.engine ?? 'pipeline', opened: resumed || spokeAt > 0 });
      await new AgentDispatchClient(url.replace(/^ws/, 'http'), key, secret).createDispatch(name, ctx.job.agentName);
      ctx.shutdown('the voice failed, and a fresh worker takes the call');
    };

    const beating = setInterval(() => {
      if (handedOver || closed || (answeredAt > 0 && people().length === 0) || Date.now() - lastSentAt < ALIVE_MS) return;
      void send({ event: 'alive' }).catch(() => undefined);
    }, 1_000);
    void send({ event: 'alive' }).catch(() => undefined);
    ctx.addShutdownCallback(() => Promise.resolve(clearInterval(beating)));
    let lastWords = (): Promise<unknown> => Promise.resolve();
    let overAt: string | undefined;
    ctx.addShutdownCallback(async () => {
      await lastWords();
      if (!handedOver) await send({ event: 'room-finished', at: overAt }).catch((error: unknown) => reportError("sending the call's room-finished event", error, name));
    });
    room.on(RoomEvent.ParticipantDisconnected, (p: RemoteParticipant) => {
      if (!isCaller(p) || answeredAt === 0) return;
      overAt ??= new Date().toISOString();
      void lastWords().then(() => report({ event: 'participant-left', identity: p.identity, kind: phoneOrWeb(p), at: overAt }));
    });
    room.on(RoomEvent.Disconnected, () => {
      overAt ??= new Date().toISOString();
    });

    const engine = setup.engine ?? 'pipeline';
    if (engine === 'fish-live' || engine === 'fish-realtime') {
      answeredAt = Date.now();
      onStop = (why) => void stopFor(why, closeRoom);
      let told: Promise<unknown> = Promise.resolve();
      const tellIt = async (line: FishLine, text: string, why = ''): Promise<void> => {
        const from = Date.now();
        const own = setup.ownLines && [...setup.ownLines.lines, TIME_UP].includes(text) ? ` in ${setup.ownLines.language}` : ', word for word';
        await line.tell(`(Not from the caller. ${why}Say only this${own}, then stop: "${text}")`);
        while (line.heardAt().agent < from && Date.now() - from < REPLY_MS) await sleep(50);
        while (line.talking() && Date.now() - from < LAST_WORDS_MS) await sleep(50);
      };
      let fish: FishLine | null = null;
      let going = true;
      const checkIn = async (line: FishLine): Promise<void> => {
        const { seconds, prompt } = setup.silence ?? { seconds: 0, prompt: '' };
        const joined = Date.now();
        const quietFor = async (ms: number, since: number): Promise<boolean> => {
          const enough = (): number => (line.heardAt().agent > 0 ? ms : Math.max(ms, FIRST_SOUND_MS));
          const quiet = (): boolean => !line.talking() && toolsRunning === 0 && Date.now() - Math.max(joined, since, line.heardAt().caller, line.heardAt().agent, toolDoneAt, heldAt) >= enough();
          while (going && !ending) {
            if (since > 0 && line.heardAt().caller > since) return false;
            if (quiet()) {
              await onHold();
              if (quiet()) return true;
            }
            await sleep(250);
          }
          return false;
        };
        while (going && !ending) {
          if (!(await quietFor(seconds * 1_000, 0))) continue;
          timeline({ kind: 'tool', tool: 'silence', ms: seconds * 1_000, outcome: 'prompted' });
          const asked = Date.now();
          await tellIt(line, prompt, NOBODY_SPEAKS).catch(() => undefined);
          if (!(await quietFor(seconds * 2_000, asked))) continue;
          ending = true;
          timeline({ kind: 'tool', tool: 'silence', ms: Date.now() - asked, outcome: 'goodbye' });
          line.end('silence');
        }
      };
      const run = runFishCall(room, setup, process.env, engine === 'fish-realtime' ? 'realtime' : 'pipeline', {
        runTool: (tool, input) => {
          const words = tool === TRANSFER ? [SLOW_LOOKUP_MS, SLOW_LOOKUP_MS + STILL_RINGING_MS].map((ms) => setTimeout(() => void fish?.tell(`(Not from the caller. ${STILL_RINGING})`).catch(() => undefined), ms)) : [];
          return runTool(tool, input).finally(() => words.forEach((word) => clearTimeout(word)));
        },
        said: (from, text) => {
          heard.push({ role: from === 'contact' ? 'user' : 'assistant', text });
          const line = { event: 'said', from, text };
          told = Promise.all([told, send(line).catch(() => report(line))]);
        },
        timeline,
        live: async () => {
          showRuns({ talks: engine, ...(engine === 'fish-live' ? { thinks: FISH_BRAIN } : {}) });
          await send({ event: 'live' });
        },
        hangUp: async () => {
          if (!(await onHold())) return closeRoom();
          while (people().length > 0 && (await onHold())) await sleep(1_000);
          if (people().length === 0) return closeRoom();
          await new AgentDispatchClient(url.replace(/^ws/, 'http'), key, secret).createDispatch(name, ctx.job.agentName);
          handedOver = true;
          ctx.shutdown('the caller was on hold as the voice ended, and a fresh worker takes the call');
        },
        ready: (line) => {
          fish = line;
          if (setup.silence) void checkIn(line).catch(() => undefined);
          const limit = setup.maxSeconds;
          if (limit === undefined) return;
          const tooLong = async (): Promise<void> => {
            if (!going || ending) return;
            ending = true;
            timeline({ kind: 'warning', warning: `The call reached its longest length (${Math.round(limit / 60)} min), so the agent ended it.` });
            await tellIt(line, TIME_UP).catch(() => undefined);
            line.end('longest-length');
          };
          const longest = setTimeout(() => void tooLong(), Math.max(5_000, (limit - TIME_UP_S) * 1_000 - (Date.now() - answeredAt)));
          ctx.addShutdownCallback(() => Promise.resolve(clearTimeout(longest)));
        },
        isCaller,
      });
      void run.then(
        () => (going = false),
        () => (going = false),
      );
      lastWords = () => Promise.race([run.then(() => told, () => told), sleep(FISH_LAST_WORDS_MS)]);
      await run.catch((error: unknown) => startOver(messageOf(error)));
      return;
    }

    const talker = talkerOf(setup);
    const noted: Noted = (warning, brain, quietly) => {
      timeline(quietly ? { kind: 'tool', tool: warning, ms: 0, outcome: 'done' } : { kind: 'warning', warning });
      if (brain) report({ event: 'brain', ...brain });
    };
    const callEnds = (): void => {
      ending = true;
      timeline({ kind: 'tool', tool: 'end_call', ms: 0, outcome: 'done' });
    };
    const endAfterGoodbye = async (): Promise<string> => {
      if (await onHold()) return HELD;
      callEnds();
      void hangUp(session.waitForIdle(), true);
      return 'The call is ending.';
    };
    const toTheEnd = ({ speechHandle }: { speechHandle: voice.SpeechHandle }): void => {
      speechHandle.allowInterruptions = false;
    };
    const nextWords = async (ms = 5_000): Promise<boolean> => {
      const from = Date.now();
      session.off(voice.AgentSessionEventTypes.SpeechCreated, toTheEnd);
      session.on(voice.AgentSessionEventTypes.SpeechCreated, toTheEnd);
      for (let waited = 0; startedAt < from && waited < ms; await sleep(50)) if (toolsRunning === 0) waited += 50;
      while (session.agentState === 'speaking') await sleep(50);
      return startedAt >= from;
    };
    let endsAsked = 0;
    const liveGoodbye = async (): Promise<void> => {
      let answered = 0;
      while (answered < endsAsked) {
        answered = endsAsked;
        await nextWords();
      }
    };
    const endSpec = { name: 'end_call', description: 'Ends the call. **Invocation Condition:** Invoke this tool once the conversation is over.', parameters: { type: 'object', properties: {} } };
    const handsOver = isOpenAi(talker) || isMuse(talker);
    const planner =
      engine === PLANNER
        ? plannerFor({
            brief: setup.instructions,
            tools: handsOver ? [...setup.tools, endSpec] : setup.tools,
            brain: brainFor({ brain: brainOf(setup), thinking: thinkingOf(brainOf(setup), setup.thinking) }, worker, noted),
            run: (tool, input) => (tool === 'end_call' ? endAfterGoodbye() : runTool(tool, input)),
            heard: () => heard,
            timeline,
          })
        : null;
    const ask = (request: string): Promise<string> => {
      show({ type: 'tool', tool: 'ask_planner' });
      return busy(planner?.ask(request) ?? Promise.reject(new Error('no planner')));
    };

    let speaker: Awaited<ReturnType<typeof speakerOf>>;
    try {
      speaker = await speakerOf(setup, worker, process.env, { noted, ...(planner && isOpenAi(talker) ? { delegate: ask } : {}) });
    } catch (error) {
      await startOver(messageOf(error));
      return;
    }
    const { live } = speaker;
    for (const warning of speaker.warnings) noted(warning);
    for (const tool of speaker.notes) timeline({ kind: 'tool', tool, ms: 0, outcome: 'done' });

    const session = new voice.AgentSession({ ...speaker.session, userAwayTimeout: setup.silence?.seconds ?? null });
    const stopSpeaking = async (): Promise<void> => {
      if (!closed) await session.interrupt({ force: true }).await.catch(() => undefined);
    };
    const hangUp = async (last: Promise<unknown>, unlessHeld = false): Promise<void> => {
      ending = true;
      await Promise.race([last, sleep(LAST_WORDS_MS)]).catch(() => undefined);
      if (unlessHeld && !closed && (await onHold())) {
        ending = false;
        endsAsked = 0;
        session.off(voice.AgentSessionEventTypes.SpeechCreated, toTheEnd);
        watchSilence();
        return;
      }
      for (const until = Date.now() + LAST_WORDS_MS; unlessHeld && session.agentState === 'speaking' && Date.now() < until; ) await sleep(50);
      await closeRoom();
    };
    const instruct = (text: string, why = '', exactly = live?.exactly): string => {
      const own = [...(setup.ownLines?.lines ?? []), TIME_UP, STOPPED].filter((line) => setup.ownLines && text.includes(line));
      if (own.length === 0 || !setup.ownLines) return exactly?.(text, why) ?? text;
      const language = (setup.languages?.length ?? 1) > 1 ? `the caller's language (${setup.ownLines.language} until they have spoken)` : setup.ownLines.language;
      return `${why}Say only this, word for word except ${own.map((line) => `"${line}"`).join(' and ')}, which you say in ${language}, then stop and wait for their answer: "${text}"`;
    };
    const say = (text: string, allowInterruptions: boolean, why = ''): voice.SpeechHandle => {
      if (!live) {
        const told = instruct(text, why);
        return told === text ? session.say(text, { allowInterruptions }) : session.generateReply({ instructions: told, toolChoice: 'none', allowInterruptions });
      }
      const [first = text, ...rest] = live.parts?.(text) ?? [];
      let said = session.generateReply({ instructions: instruct(first, why) });
      for (const part of rest) said = session.generateReply({ instructions: instruct(part) });
      return said;
    };
    const sayOver = async (text: string): Promise<boolean> => {
      let asked = 0;
      const heardIt = (): boolean => spokeAt > asked || session.agentState === 'speaking';
      if (!live?.interject) {
        await stopSpeaking();
        asked = Date.now();
        await say(text, false).waitForPlayout();
        return heardIt();
      }
      const lastSaid = (): llm.ChatMessage | undefined => session.history.items.findLast((item): item is llm.ChatMessage => item.type === 'message' && item.role === 'assistant');
      for (const part of live.parts?.(text) ?? [text]) {
        asked = Date.now();
        const before = lastSaid()?.id;
        const inTheSameBreath = (): boolean => lastSaid()?.id !== before && lastSaid()?.textContent?.includes(part) === true;
        live.interject(instruct(part));
        while (speechAt <= asked && !inTheSameBreath() && Date.now() - asked < REPLY_MS) await sleep(50);
        await session.waitForIdle();
        if (!heardIt()) return false;
      }
      return true;
    };

    const toItsEnd = async (speech: voice.SpeechHandle): Promise<void> => {
      const from = Date.now();
      while (setup.silence && !speech.done()) {
        await Promise.race([speech.waitForPlayout(), sleep(250)]);
        const sounds = session.agentState === 'speaking' || toolsRunning > 0 || Date.now() - Math.max(from, spokeAt, toolDoneAt) < FIRST_SOUND_MS;
        if (!speech.done() && !sounds && !ending && !machine) return stopSpeaking();
      }
      await speech.waitForPlayout();
    };

    const sayStopped = async (): Promise<void> => {
      if (live && !handsOver && talker !== 'phonic') while (session.agentState === 'speaking') await sleep(50);
      else await sayOver(STOPPED);
    };

    const caller = new CallerVoice((latencyMs) => {
      if (answeredAt > 0) timeline({ kind: 'turn', latencyMs });
    });
    const listen = (track: RemoteTrack | undefined, p: RemoteParticipant): void => {
      if (track?.kind === TrackKind.KIND_AUDIO && isCaller(p)) void caller.listen(track).catch((error: unknown) => reportError("listening for the caller's turns", error, name));
    };
    for (const p of people()) for (const publication of p.trackPublications.values()) listen(publication.track, p);
    room.on(RoomEvent.TrackSubscribed, (track: RemoteTrack, _publication, p: RemoteParticipant) => listen(track, p));

    let speechAt = 0;
    session.on(voice.AgentSessionEventTypes.SpeechCreated, () => {
      speechAt = Date.now();
    });
    session.on(voice.AgentSessionEventTypes.AgentStateChanged, ({ oldState, newState }) => {
      if (oldState === 'speaking' || newState === 'speaking') spokeAt = Date.now();
      if (newState === 'speaking') startedAt = spokeAt;
      caller.agentTalks(newState === 'speaking');
    });
    session.on(voice.AgentSessionEventTypes.Error, ({ error }) => {
      const inner: unknown = typeof error === 'object' && error !== null && 'error' in error ? error.error : error;
      const said = messageOf(inner);
      if (!said.startsWith('1 CANCELLED')) timeline({ kind: 'error', error: said });
    });
    session.on(voice.AgentSessionEventTypes.Close, ({ reason }) => {
      closed = true;
      if (speaker.spent) console.log(JSON.stringify({ room: name, spent: speaker.spent() }));
      if (String(reason) === String(voice.CloseReason.ERROR) && (answeredAt === 0 || people().length > 0)) void startOver('The voice stopped working, so a fresh one takes the call.');
    });
    session.on(voice.AgentSessionEventTypes.ConversationItemAdded, ({ item }) => {
      if (item.type !== 'message' || (item.role !== 'user' && item.role !== 'assistant')) return;
      const spoken = item.textContent ?? '';
      const text = (live?.said?.(spoken) ?? spoken).replace(/\s+/g, ' ').trim();
      if (text === '' || machine) return;
      heard.push({ role: item.role, text });
      report({ event: 'said', from: item.role === 'user' ? 'contact' : 'agent', text, at: new Date(item.createdAt).toISOString() });
    });

    const askIfThere = (prompt: string): voice.SpeechHandle => {
      const told = instruct(prompt, NOBODY_SPEAKS_OR_END, live?.exactly ?? plainly);
      if (live) return session.generateReply({ instructions: told });
      const chatCtx = agent.chatCtx.copy();
      chatCtx.addMessage({ role: 'system', content: told });
      return session.generateReply({ chatCtx });
    };
    const checkIn = async (seconds: number, prompt: string, signal: AbortSignal): Promise<void> => {
      const quietFor = async (ms: number, since = answeredAt): Promise<void> => {
        const quiet = (): boolean => toolsRunning === 0 && session.agentState === 'listening' && Date.now() - Math.max(since, spokeAt, toolDoneAt, heldAt) >= ms;
        do {
          while (!quiet()) await sleep(250, undefined, { signal });
          await onHold();
          signal.throwIfAborted();
        } while (!quiet());
      };
      await quietFor(seconds * 1_000);
      if (ending || machine) return;
      timeline({ kind: 'tool', tool: 'silence', ms: seconds * 1_000, outcome: 'prompted' });
      const asked = Date.now();
      if (!live?.pokes) await toItsEnd(handsOver ? say(prompt, true, NOBODY_SPEAKS) : askIfThere(prompt));
      await quietFor(seconds * 2_000, asked);
      if (ending || machine) return;
      timeline({ kind: 'tool', tool: 'silence', ms: Date.now() - asked, outcome: 'goodbye' });
      await hangUp(Promise.resolve(), true);
    };
    let checking: AbortController | null = null;
    const watchSilence = (): void => {
      checking?.abort();
      checking = null;
      if (session.userState !== 'away' || !setup.silence || !opened || ending || machine) return;
      checking = new AbortController();
      void checkIn(setup.silence.seconds, setup.silence.prompt, checking.signal).catch(() => undefined);
    };
    session.on(voice.AgentSessionEventTypes.UserStateChanged, watchSilence);

    const tools = setup.tools.map((spec) =>
      llm.tool({
        name: spec.name,
        description: spec.description,
        parameters: spec.parameters as { type: 'object' },
        execute: async (input, { ctx: run }) => {
          const transfers = spec.name === TRANSFER;
          if (live && !transfers) return runTool(spec.name, input);
          if (!live && !LOOKUPS.has(spec.name)) run.disallowInterruptions();
          const pace = transfers ? { delay: session.agentState === 'speaking' ? SLOW_LOOKUP_MS : 0, interval: STILL_RINGING_MS, maxSteps: 2 } : { delay: SLOW_LOOKUP_MS };
          return run.filler(() => session.generateReply({ instructions: transfers ? STILL_RINGING : STILL_LOOKING, toolChoice: 'none' }), pace, () => runTool(spec.name, input));
        },
      }),
    );
    const endsWith = (description: string, execute: (run: voice.RunContext) => Promise<string | undefined>): llm.FunctionTool =>
      llm.tool({ name: endSpec.name, description, parameters: endSpec.parameters as { type: 'object' }, execute: (_input, { ctx: run }) => execute(run) }) as llm.FunctionTool;
    const endCall = handsOver
      ? endsWith(endSpec.description, endAfterGoodbye)
      : endsWith(beta.END_CALL_DESCRIPTION, async (run) => {
          const first = ++endsAsked === 1;
          const askedAt = Date.now();
          if (!run.speechHandle.interrupted) run.disallowInterruptions();
          await run.waitForPlayout();
          if (await onHold()) {
            endsAsked = 0;
            return undefined;
          }
          callEnds();
          const said = run.speechHandle.chatItems;
          const spoke = said.slice(said.findLastIndex((item) => item.type === 'function_call')).some((item) => item.type === 'message' && !item.interrupted);
          if (spoke && !run.speechHandle.interrupted) {
            void hangUp(Promise.resolve(), true);
            return undefined;
          }
          if (live?.atEnd === null) {
            const alone = toolsRunning === 0 && toolDoneAt < askedAt;
            const over = hangUp(nextWords(alone ? 1_500 : 5_000), true);
            if (alone) await over;
            return undefined;
          }
          if (!live) {
            const done = new Promise<void>((said) => run.speechHandle.addDoneCallback(() => said()));
            void hangUp(Promise.race([done, nextWords().then((begun) => (begun ? done : undefined))]), true);
          } else if (first || endsAsked === 0) {
            endsAsked ||= 1;
            void hangUp(liveGoodbye(), true);
          }
          return live?.atEnd ?? LAST_WORDS;
        });
    const agent = new voice.Agent({
      instructions: !live ? `${setup.instructions}\n\n${OUTPUT_RULES}` : handsOver || planner ? (setup.voiceInstructions ?? setup.instructions) : setup.instructions,
      tools: !planner ? [...tools, endCall] : isOpenAi(talker) ? [] : [askPlanner({ ask }, setup.tools), endCall],
      chatCtx: historyOf(setup.history ?? [], !live || live.takesHistory),
    });

    const joined = new Promise<void>((resolve) => {
      const here = (p: RemoteParticipant): void => {
        if (isCaller(p) && !isRinging(p)) resolve();
      };
      for (const p of people()) here(p);
      room.on(RoomEvent.ParticipantConnected, here);
      room.on(RoomEvent.ParticipantAttributesChanged, (_changed, p) => here(p as RemoteParticipant));
    });
    const answer = setup.roomFirst === true ? whenAnswered({ room, signals, ringSeconds: setup.ringSeconds, ask: () => send({ event: 'answer-check' }), timeline, gaveUp: async (error) => (timeline({ kind: 'error', error }), closeRoom()) }) : joined.then(() => Date.now());

    session.input.setAudioEnabled(false);
    try {
      const heardAt = speaker.heardAt ?? speaker.sampleRate;
      const echo = speaker.heardAt === undefined || noiseCancellation ? undefined : new EchoCanceller((error) => reportError("taking the agent's own voice out of the caller's sound", error, name));
      if (echo) ctx.addShutdownCallback(() => Promise.resolve(echo.close()));
      const cleaned = noiseCancellation ?? echo;
      await session.start({
        agent,
        room,
        inputOptions: { ...(cleaned ? { noiseCancellation: cleaned } : {}), ...(heardAt === null ? {} : { audioSampleRate: heardAt }) },
        ...(speaker.sampleRate === null ? {} : { outputOptions: { audioSampleRate: speaker.sampleRate } }),
      });
      echo?.follow(session.output.audio);
    } catch (error) {
      await startOver(messageOf(error));
      return;
    }

    ctx.addShutdownCallback(async () => {
      if (ending || handedOver || closed || answeredAt === 0 || people().length === 0) return;
      ending = true;
      timeline({ kind: 'error', error: 'The call ended because the voice worker shut down on our side.' });
      await Promise.race([sayStopped(), sleep(APOLOGY_MS)]).catch(() => undefined);
    });

    const at = await answer;
    if (at === null) {
      ending = true;
      ctx.shutdown('the call ended before the person answered');
      return;
    }
    answeredAt = at;
    if (closed) {
      await startOver('The voice stopped before the call was answered, so a fresh one takes it.');
      return;
    }
    showRuns(speaker.runs);
    onStop = (why) => void stopFor(why, () => hangUp(sayStopped()));
    if (setup.roomFirst === true) report({ event: 'live' });
    else await send({ event: 'live' });

    const reachedMachine = async (): Promise<void> => {
      machine = true;
      session.input.setAudioEnabled(false);
      timeline({ kind: 'tool', tool: 'answering-machine-detection', ms: Date.now() - answeredAt, outcome: 'machine' });
      if (setup.voicemail === null) await stopSpeaking();
      const left = setup.voicemail !== null && (await sayOver(setup.voicemail));
      if (left) await send({ event: 'said', from: 'agent', text: setup.voicemail }).catch((error: unknown) => reportError("sending the voicemail's words to the transcript", error, name));
      await send({ event: 'voicemail', category: 'machine-vm', left, seconds: (Date.now() - answeredAt) / 1_000 });
    };
    signals.watch(() => {
      if (signals.machine && setup.direction === 'outbound' && !machine && !closed) void reachedMachine().catch((error: unknown) => timeline({ kind: 'error', error: messageOf(error) }));
    });

    if (setup.maxSeconds !== undefined) {
      const tooLong = (): void => {
        if (machine || closed) return;
        if (ending) {
          longest = setTimeout(tooLong, 1_000);
          return;
        }
        ending = true;
        noted(`The call reached its longest length (${Math.round((setup.maxSeconds ?? 0) / 60)} min), so the agent ended it.`);
        void hangUp(sayOver(TIME_UP));
      };
      let longest = setTimeout(
        tooLong,
        Math.max(5_000, (setup.maxSeconds - TIME_UP_S) * 1_000 - (Date.now() - answeredAt)),
      );
      ctx.addShutdownCallback(() => Promise.resolve(clearTimeout(longest)));
    }

    if (setup.direction === 'outbound' && !resumed) while (caller.talking || (caller.stoppedAt < answeredAt && Date.now() - answeredAt < HELLO_MS)) await sleep(50);
    if (machine || ending || closed) return;

    if (!live) session.input.setAudioEnabled(true);
    let opening: voice.SpeechHandle;
    const notice = setup.greets?.notice ?? '';
    if (!setup.greets) opening = say(setup.opening, false);
    else if (live) opening = session.generateReply({ instructions: notice === '' ? GREET : `Say this first, word for word: "${notice}" Then: ${GREET}` });
    else {
      if (notice !== '') say(notice, false);
      opening = session.generateReply({ instructions: GREET, allowInterruptions: false });
    }
    await toItsEnd(opening);
    if (machine || closed) return;
    opened = true;
    watchSilence();
    session.input.setAudioEnabled(true);
    timeline({ kind: 'tool', tool: 'opening', ms: Date.now() - answeredAt, outcome: spokeAt === 0 ? 'not heard' : opening.interrupted ? 'cut' : 'said' });
  },
});
