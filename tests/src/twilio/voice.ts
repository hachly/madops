// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { TwilioNumbers, countryOf, dayOf } from './numbers.ts';
import { notFound, ok, refuse, rfc2822, sid, type TwilioAsk, type TwilioReply } from './fake.ts';
import { readTwiml, type Verb } from './twiml.ts';

export type CallStatus = 'queued' | 'ringing' | 'in-progress' | 'completed' | 'busy' | 'no-answer' | 'failed' | 'canceled';
const OVER: readonly CallStatus[] = ['completed', 'busy', 'no-answer', 'failed', 'canceled'];

export interface TwilioRecording {
  readonly sid: string;
  readonly call: string | null;
  readonly conference: string | null;
  readonly source: string;
  readonly callback: string | null;
  readonly events: readonly string[];
  status: 'in-progress' | 'paused' | 'stopped' | 'completed';
  seconds: number;
}

type Waiting =
  | { kind: 'dial'; verb: Verb; legs: string[]; bridged: string | null; rest: readonly Verb[] }
  | { kind: 'conference'; name: string; action: string | null; rest: readonly Verb[] }
  | { kind: 'gather'; verb: Verb; rest: readonly Verb[] }
  | { kind: 'record'; verb: Verb };

export interface TwilioCall {
  readonly sid: string;
  readonly account: string;
  readonly from: string;
  readonly to: string;
  readonly direction: 'inbound' | 'outbound-api' | 'outbound-dial';
  readonly parent: string | null;
  readonly url: string | null;
  readonly twiml: string | null;
  readonly callback: string | null;
  readonly events: readonly string[];
  readonly form: Readonly<Record<string, string>>;
  readonly sip: { username: string; password: string } | null;
  readonly made: number;
  status: CallStatus;
  answeredBy: string | null;
  seconds: number;
  waiting: Waiting | null;
  readonly heard: string[];
  transcription: { name: string; url: string; attrs: Readonly<Record<string, string>>; on: boolean } | null;
  sequence: number;
}

export interface TwilioParticipant {
  readonly call: string;
  readonly label: string | null;
  readonly ends: boolean;
  muted: boolean;
  hold: boolean;
}

export interface TwilioConference {
  readonly sid: string;
  readonly name: string;
  readonly account: string;
  readonly region: string;
  readonly participants: TwilioParticipant[];
  readonly announced: string[];
  status: 'init' | 'in-progress' | 'completed';
}

export class TwilioVoice extends TwilioNumbers {
  readonly calls = new Map<string, TwilioCall>();
  readonly conferences = new Map<string, TwilioConference>();
  readonly recordings: TwilioRecording[] = [];
  readonly debugger: string[] = [];
  lag = 5;
  readonly stuck = new Set<string>();
  dialError: string | null = null;
  private readonly work = new Set<Promise<void>>();

  constructor() {
    super();
    const calls = '/2010-04-01/Accounts/{AccountSid}/Calls';
    const conferences = '/2010-04-01/Accounts/{AccountSid}/Conferences';
    this.serve({
      [`POST api ${calls}.json`]: (ask) => this.place(ask),
      [`GET api ${calls}.json`]: (ask) => {
        const [parent, status, day] = [ask.query.get('ParentCallSid'), ask.query.get('Status'), ask.query.get('StartTime')];
        return this.listed(ask, 'calls', [...this.calls.values()].filter((c) => c.account === ask.account && (parent === null || c.parent === parent) && (status === null || c.status === status) && (day === null || dayOf(c.made) === day)).reverse().map((c) => this.callJson(c)));
      },
      [`GET api ${calls}/{Sid}.json`]: (ask) => {
        const call = this.callAt(ask);
        return call ? ok(this.callJson(call)) : notFound(ask);
      },
      [`POST api ${calls}/{Sid}.json`]: (ask) => this.changeCall(ask),
      [`GET api ${calls}/{CallSid}/Recordings.json`]: (ask) => (this.callAt(ask) ? this.listed(ask, 'recordings', this.recordings.filter((r) => r.call === ask.at[1]).map((r) => this.recordingJson(ask, r))) : notFound(ask)),
      [`POST api ${calls}/{CallSid}/Recordings.json`]: (ask) => this.beginRecording(ask),
      [`POST api ${calls}/{CallSid}/Recordings/{Sid}.json`]: (ask) => this.changeRecording(ask, 'call'),
      [`POST api ${calls}/{CallSid}/Transcriptions/{Sid}.json`]: (ask) => {
        const live = this.callAt(ask)?.transcription;
        if (!live?.on || live.name !== ask.at[2]) return notFound(ask);
        live.on = false;
        return ok({ sid: sid('GT'), account_sid: ask.account, call_sid: ask.at[1], name: live.name, status: 'stopped' });
      },
      [`GET api ${conferences}.json`]: (ask) => {
        const [name, status] = [ask.query.get('FriendlyName'), ask.query.get('Status')];
        return this.listed(ask, 'conferences', [...this.conferences.values()].filter((c) => c.account === ask.account && (name === null || c.name === name) && (status === null ? c.status !== 'completed' : c.status === status)).reverse().map((c) => this.conferenceJson(c)));
      },
      [`POST api ${conferences}/{Sid}.json`]: async (ask) => {
        const conference = this.conferences.get(ask.at[1] ?? '');
        if (!conference || conference.account !== ask.account) return notFound(ask);
        if (ask.form.get('Status') === 'completed') this.later(() => this.endConference(conference));
        const announce = ask.form.get('AnnounceUrl');
        if (announce !== null) conference.announced.push((await this.post(announce, { ConferenceSid: conference.sid, AccountSid: ask.account }, ask.account)).text);
        return ok(this.conferenceJson(conference));
      },
      [`GET api ${conferences}/{ConferenceSid}/Participants.json`]: (ask) => {
        const conference = this.conferenceAt(ask);
        return conference ? this.listed(ask, 'participants', conference.participants.map((p) => this.participantJson(conference, p))) : notFound(ask);
      },
      [`POST api ${conferences}/{ConferenceSid}/Participants.json`]: (ask) => this.addParticipant(ask),
      [`POST api ${conferences}/{ConferenceSid}/Participants/{CallSid}.json`]: (ask) => {
        const conference = this.conferenceAt(ask);
        const participant = conference?.participants.find((p) => p.call === ask.at[2] || p.label === ask.at[2]);
        if (!conference || !participant) return notFound(ask);
        const [muted, hold] = [ask.form.get('Muted'), ask.form.get('Hold')];
        if (muted !== null) participant.muted = muted === 'true';
        if (hold !== null) participant.hold = hold === 'true';
        return ok(this.participantJson(conference, participant));
      },
      [`DELETE api ${conferences}/{ConferenceSid}/Participants/{CallSid}.json`]: (ask) => {
        const conference = this.conferenceAt(ask);
        const participant = conference?.participants.find((p) => p.call === ask.at[2] || p.label === ask.at[2]);
        if (!conference || !participant) return notFound(ask);
        this.later(() => this.hangup(participant.call));
        return { status: 204 };
      },
      'DELETE api /2010-04-01/Accounts/{AccountSid}/Recordings/{Sid}.json': (ask) => {
        const at = this.recordings.findIndex((r) => r.sid === ask.at[1]);
        if (at === -1) return notFound(ask);
        this.recordings.splice(at, 1);
        return { status: 204 };
      },
      [`GET api ${conferences}/{ConferenceSid}/Recordings.json`]: (ask) => (this.conferenceAt(ask) ? this.listed(ask, 'recordings', this.recordings.filter((r) => r.conference === ask.at[1]).map((r) => this.recordingJson(ask, r))) : notFound(ask)),
      [`POST api ${conferences}/{ConferenceSid}/Recordings/{Sid}.json`]: (ask) => this.changeRecording(ask, 'conference'),
    });
  }

  private later(act: () => Promise<unknown>): void {
    const running: Promise<void> = new Promise<void>((resolve) => {
      setTimeout(resolve, this.lag);
    }).then(act).then(() => undefined, (error: unknown) => void this.debugger.push(String(error))).finally(() => this.work.delete(running));
    this.work.add(running);
  }

  async settled(): Promise<void> {
    while (this.work.size > 0) await Promise.all(this.work);
  }

  private callAt(ask: TwilioAsk): TwilioCall | undefined {
    const found = this.calls.get(ask.at[1] ?? '');
    return found?.account === ask.account ? found : undefined;
  }

  private conferenceAt(ask: TwilioAsk): TwilioConference | undefined {
    const key = ask.at[1] ?? '';
    return [...this.conferences.values()].find((c) => c.account === ask.account && c.status !== 'completed' && (c.sid === key || c.name === key));
  }

  call(callSid: string): TwilioCall {
    const found = this.calls.get(callSid);
    if (!found) throw new Error(`the test Twilio has no call ${callSid}`);
    return found;
  }

  legsOf(parent: string): TwilioCall[] {
    return [...this.calls.values()].filter((c) => c.parent === parent);
  }

  conferenceOf(callSid: string): TwilioConference | undefined {
    return [...this.conferences.values()].find((c) => c.status !== 'completed' && c.participants.some((p) => p.call === callSid));
  }

  private callJson(c: TwilioCall) {
    return {
      sid: c.sid, account_sid: c.account, parent_call_sid: c.parent, from: c.from, from_formatted: c.from, to: c.to, to_formatted: c.to, status: c.status, direction: c.direction, duration: OVER.includes(c.status) ? String(c.seconds) : null, answered_by: c.answeredBy, api_version: '2010-04-01',
      phone_number_sid: null, price: this.billed.get(c.sid) ?? null, price_unit: 'USD', date_created: rfc2822(c.made), date_updated: rfc2822(this.now()), start_time: rfc2822(c.made), end_time: OVER.includes(c.status) ? rfc2822(c.made + c.seconds * 1000) : null, uri: `/2010-04-01/Accounts/${c.account}/Calls/${c.sid}.json`,
    };
  }

  private conferenceJson(c: TwilioConference) {
    return { sid: c.sid, account_sid: c.account, friendly_name: c.name, region: c.region, status: c.status, api_version: '2010-04-01', date_created: rfc2822(this.now()), date_updated: rfc2822(this.now()), reason_conference_ended: null, call_sid_ending_conference: null, uri: `/2010-04-01/Accounts/${c.account}/Conferences/${c.sid}.json` };
  }

  private participantJson(c: TwilioConference, p: TwilioParticipant) {
    return { account_sid: c.account, call_sid: p.call, conference_sid: c.sid, label: p.label, muted: p.muted, hold: p.hold, coaching: false, call_sid_to_coach: null, end_conference_on_exit: p.ends, start_conference_on_enter: true, status: this.call(p.call).status === 'in-progress' ? 'connected' : 'ringing', date_created: rfc2822(this.now()), date_updated: rfc2822(this.now()), uri: '' };
  }

  private recordingJson(ask: TwilioAsk, r: TwilioRecording) {
    return { sid: r.sid, account_sid: ask.account, call_sid: r.call, conference_sid: r.conference, status: ask.method === 'GET' && r.status !== 'completed' ? 'processing' : r.status, channels: 2, duration: r.status === 'completed' ? String(r.seconds) : null, source: r.source, api_version: '2010-04-01', uri: `/2010-04-01/Accounts/${ask.account}/Recordings/${r.sid}.json` };
  }

  private add(call: Partial<TwilioCall> & Pick<TwilioCall, 'account' | 'from' | 'to' | 'direction'>): TwilioCall {
    const made: TwilioCall = { sid: sid('CA'), parent: null, url: null, twiml: null, callback: null, events: ['completed'], form: {}, sip: null, made: this.now(), status: 'ringing', answeredBy: null, seconds: 0, waiting: null, heard: [], transcription: null, sequence: 0, ...call };
    this.calls.set(made.sid, made);
    return made;
  }

  private notAllowed(account: string, to: string): TwilioReply | null {
    if (to.startsWith('client:') || to.startsWith('sip:')) return null;
    if (!/^\+[1-9][0-9]{6,14}$/.test(to)) return refuse(21211, `The phone number you are attempting to call, ${to}, is not valid.`);
    const country = countryOf(to);
    if (country === null || !this.mayCall(account, country)) return refuse(21215, `Account not authorized to call ${to}. Perhaps you need to enable some international permissions: https://www.twilio.com/console/voice/calls/geo-permissions/low-risk`);
    return null;
  }

  private place(ask: TwilioAsk): TwilioReply {
    const { form } = ask;
    const [to, from] = [form.get('To') ?? '', form.get('From') ?? ''];
    if (!form.has('Url') && !form.has('Twiml') && !form.has('ApplicationSid')) return refuse(21205, 'Url parameter is required.');
    if ((form.get('Twiml') ?? '').length > 4000) return { status: 400, body: { message: 'Twiml is at most 4000 characters', status: 400 } };
    if (!to.startsWith('client:') && !to.startsWith('sip:') && ![...this.numbers.values()].some((n) => n.number === from && n.account === ask.account) && ![...this.callerIds.values()].some((c) => c.number === from && c.account === ask.account)) {
      return refuse(21210, `The source phone number provided, ${from}, is not yet verified for your account. You may only make calls from phone numbers that you've verified or purchased from Twilio.`);
    }
    const no = this.notAllowed(ask.account, to);
    if (no) return no;
    const events = form.getAll('StatusCallbackEvent');
    const made = this.add({
      account: ask.account, from, to, direction: 'outbound-api', url: form.get('Url'), twiml: form.get('Twiml'), callback: form.get('StatusCallback'), events: events.length === 0 ? ['completed'] : events, form: Object.fromEntries(form),
      sip: form.has('SipAuthUsername') ? { username: form.get('SipAuthUsername') ?? '', password: form.get('SipAuthPassword') ?? '' } : null,
    });
    this.later(() => this.progress(made, 'ringing'));
    return ok({ ...this.callJson(made), status: 'queued' }, 201);
  }

  private changeCall(ask: TwilioAsk): TwilioReply {
    const call = this.callAt(ask);
    if (!call) return notFound(ask);
    const over = () => refuse(21220, 'Unable to update record. Call is not in-progress. Cannot redirect.');
    if (OVER.includes(call.status)) return over();
    const [status, twiml, url] = [ask.form.get('Status'), ask.form.get('Twiml'), ask.form.get('Url')];
    if (status !== null) this.later(() => (call.status === 'in-progress' ? this.hangup(call.sid) : this.finish(call, status === 'canceled' ? 'canceled' : 'completed')));
    else if (call.status !== 'in-progress') return over();
    else if (twiml !== null) this.later(() => this.redirect(call, twiml));
    else if (url !== null) this.later(async () => this.redirect(call, await this.ask(call, url)));
    return ok(this.callJson(call));
  }

  private beginRecording(ask: TwilioAsk): TwilioReply {
    const call = this.calls.get(ask.at[1] ?? '');
    if (!call) return notFound(ask);
    if (call.status !== 'in-progress') return refuse(21220, 'Requested resource is not eligible for recording');
    const running = this.recordings.find((r) => r.call === call.sid && r.status === 'in-progress');
    if (running) return ok(this.recordingJson(ask, running));
    const { form } = ask;
    const recording = this.newRecording({ call: call.sid, conference: null }, { recordingStatusCallback: form.get('RecordingStatusCallback') ?? '', recordingStatusCallbackEvent: form.getAll('RecordingStatusCallbackEvent').join(' ') || 'completed' }, 'StartCallRecordingAPI');
    this.later(() => this.recordingPost(recording, 'in-progress'));
    return ok(this.recordingJson(ask, recording), 201);
  }

  private changeRecording(ask: TwilioAsk, on: 'call' | 'conference'): TwilioReply {
    const mine = this.recordings.filter((r) => r[on] === ask.at[1]);
    const running = mine.filter((r) => r.status === 'in-progress' || r.status === 'paused');
    if (ask.at[2] === 'Twilio.CURRENT' && running.length > 1) return refuse(20001, 'There is more than one recording for the given Call.');
    const found = ask.at[2] === 'Twilio.CURRENT' ? running[0] : mine.find((r) => r.sid === ask.at[2]);
    if (!found && ask.at[2] !== 'Twilio.CURRENT') return notFound(ask);
    if (!found || found.status === 'completed' || found.status === 'stopped') return refuse(21220, 'Requested resource is not eligible for recording');
    const status = ask.form.get('Status') as TwilioRecording['status'];
    if (on === 'conference' && status === 'stopped') return refuse(20001, 'The stopped status is not supported for conference recordings.');
    found.status = status;
    if (status === 'stopped') this.later(() => this.finishRecording(found));
    return ok(this.recordingJson(ask, found));
  }

  private params(call: TwilioCall): Record<string, string> {
    return {
      CallSid: call.sid, AccountSid: call.account, From: call.from, To: call.to, Caller: call.from, Called: call.to, CallStatus: call.status, ApiVersion: '2010-04-01', Direction: call.direction,
      ...(call.parent === null ? {} : { ParentCallSid: call.parent }),
    };
  }

  private async progress(call: TwilioCall, event: 'initiated' | 'ringing' | 'answered' | 'completed'): Promise<void> {
    if (call.callback === null || !call.events.includes(event)) return;
    await this.post(call.callback, { ...this.params(call), Timestamp: rfc2822(this.now()), CallbackSource: 'call-progress-events', SequenceNumber: String(call.sequence++), ...(event === 'completed' ? { CallDuration: String(call.seconds), Duration: String(Math.ceil(call.seconds / 60)) } : {}) }, call.account);
  }

  private async ask(call: TwilioCall, url: string, more: Record<string, string> = {}): Promise<string> {
    const answer = await this.post(url, { ...this.params(call), ...(call.answeredBy === null ? {} : { AnsweredBy: call.answeredBy }), ...more }, call.account);
    if (answer.status >= 400) {
      this.debugger.push(`11200 ${url} answered ${answer.status}`);
      return '<Response><Say>We are sorry, an application error has occurred. Goodbye.</Say><Hangup/></Response>';
    }
    return answer.text === '' ? '<Response/>' : answer.text;
  }

  async ring(from: string, to: string, more: Record<string, string> = {}): Promise<TwilioCall> {
    const number = this.numberHeld(to);
    const call = this.add({ account: number.account, from, to, direction: 'inbound', callback: number.fields['StatusCallback'] ?? null });
    const url = number.fields['VoiceUrl'];
    if (!url) throw new Error(`${to} has no VoiceUrl`);
    const twiml = await this.ask(call, url, { FromCountry: countryOf(from) ?? '', ToCountry: countryOf(to) ?? '', CallToken: 'a-token', ...more });
    call.status = 'in-progress';
    await this.run(call, twiml);
    return call;
  }

  async pickUp(callSid: string, answeredBy?: string): Promise<void> {
    await this.settled();
    const call = this.call(callSid);
    if (call.status !== 'ringing') throw new Error(`call ${callSid} is ${call.status}, not ringing`);
    call.status = 'in-progress';
    const parent = call.parent === null ? undefined : this.calls.get(call.parent);
    if (parent?.waiting?.kind === 'dial' && parent.waiting.legs.includes(call.sid)) {
      const dial = parent.waiting;
      dial.bridged = call.sid;
      for (const other of dial.legs) if (other !== call.sid) await this.finish(this.call(other), 'canceled', false);
      if (call.url !== null) await this.run(call, await this.ask(call, call.url), true);
      if (!OVER.includes(call.status)) await this.startRecording({ call: parent.sid, conference: null }, dial.verb.attrs, 'DialVerb');
      await this.progress(call, 'answered');
      return;
    }
    const later = call.form['AsyncAmd'] === 'true' ? call.form['AsyncAmdStatusCallback'] : undefined;
    if (answeredBy !== undefined && later === undefined) call.answeredBy = answeredBy;
    await this.progress(call, 'answered');
    if (this.conferenceOf(call.sid)) return;
    if (call.form['Record'] === 'true') await this.startRecording({ call: call.sid, conference: null }, { record: 'true', recordingStatusCallback: call.form['RecordingStatusCallback'] ?? '', recordingStatusCallbackEvent: call.form['RecordingStatusCallbackEvent'] ?? 'completed' }, 'OutboundAPI');
    await this.run(call, call.twiml ?? (call.url === null ? '<Response/>' : await this.ask(call, call.url)));
    if (answeredBy !== undefined && later !== undefined) await this.post(later, { CallSid: call.sid, AccountSid: call.account, AnsweredBy: answeredBy, MachineDetectionDuration: '4400' }, call.account);
  }

  async unanswered(callSid: string, status: 'busy' | 'no-answer' | 'failed' = 'no-answer'): Promise<void> {
    await this.settled();
    await this.finish(this.call(callSid), status);
  }

  async hangup(callSid: string, seconds = 12): Promise<void> {
    const call = this.call(callSid);
    if (OVER.includes(call.status)) return;
    call.seconds = seconds;
    await this.finish(call, call.status === 'in-progress' || call.direction === 'inbound' ? 'completed' : 'canceled');
  }

  async press(callSid: string, digits: string): Promise<void> {
    await this.settled();
    const call = this.call(callSid);
    const waiting = call.waiting;
    if (waiting?.kind !== 'gather') throw new Error(`call ${callSid} waits for no keys`);
    call.waiting = null;
    const action = waiting.verb.attrs['action'];
    if (digits === '') await this.verbs(call, waiting.rest);
    else if (action === undefined) throw new Error('the <Gather> has no action');
    else await this.run(call, await this.ask(call, action, { Digits: digits, FinishedOnKey: '', msg: 'Gather End' }));
  }

  async message(callSid: string, seconds: number): Promise<TwilioRecording> {
    await this.settled();
    const call = this.call(callSid);
    if (call.waiting?.kind !== 'record') throw new Error(`call ${callSid} records no message`);
    const { attrs } = call.waiting.verb;
    call.waiting = null;
    const recording: TwilioRecording = { sid: sid('RE'), call: call.sid, conference: null, source: 'RecordVerb', callback: attrs['recordingStatusCallback'] ?? null, events: (attrs['recordingStatusCallbackEvent'] ?? 'completed').split(' '), status: 'in-progress', seconds };
    this.recordings.push(recording);
    call.seconds = seconds;
    if (attrs['action'] !== undefined) await this.post(attrs['action'], { ...this.params(call), RecordingUrl: this.recordingUrl(call.account, recording), RecordingSid: recording.sid, RecordingDuration: String(seconds), Digits: 'hangup' }, call.account);
    await this.finish(call, 'completed');
    return recording;
  }

  async heard(callSid: string, track: 'inbound_track' | 'outbound_track', words: string): Promise<void> {
    await this.settled();
    const call = this.call(callSid);
    if (!call.transcription?.on) throw new Error(`call ${callSid} has no live transcription`);
    await this.post(call.transcription.url, { AccountSid: call.account, CallSid: call.sid, TranscriptionSid: sid('GT'), Timestamp: new Date(this.now()).toISOString(), SequenceId: '2', TranscriptionEvent: 'transcription-content', LanguageCode: 'en-US', Track: track, TranscriptionData: JSON.stringify({ transcript: words, confidence: 0.98 }), Final: 'true' }, call.account);
  }

  private recordingUrl(account: string, recording: TwilioRecording): string {
    return `https://api.twilio.com/2010-04-01/Accounts/${account}/Recordings/${recording.sid}`;
  }

  private async startRecording(on: { call: string | null; conference: string | null }, attrs: Readonly<Record<string, string>>, source: string): Promise<void> {
    if (!/^(true|record-from-.+)$/.test(attrs['record'] ?? '')) return;
    await this.recordingPost(this.newRecording(on, attrs, source), 'in-progress');
  }

  private newRecording(on: { call: string | null; conference: string | null }, attrs: Readonly<Record<string, string>>, source: string): TwilioRecording {
    const recording: TwilioRecording = { sid: sid('RE'), ...on, source, callback: attrs['recordingStatusCallback'] || null, events: (attrs['recordingStatusCallbackEvent'] ?? 'completed').split(' '), status: 'in-progress', seconds: 0 };
    this.recordings.push(recording);
    return recording;
  }

  private async recordingPost(recording: TwilioRecording, status: 'in-progress' | 'completed'): Promise<void> {
    if (recording.callback === null || !recording.events.includes(status)) return;
    const account = recording.call === null ? (this.conferences.get(recording.conference ?? '')?.account ?? '') : this.call(recording.call).account;
    const url = this.recordingUrl(account, recording);
    if (status === 'completed') this.media.set(`${new URL(url).pathname}.mp3`, { type: 'audio/mpeg', bytes: Buffer.from(`recording ${recording.sid} `.padEnd(Math.max(44, recording.seconds * 4000), '.')) });
    await this.post(recording.callback, {
      AccountSid: account, ...(recording.call === null ? { ConferenceSid: recording.conference ?? '' } : { CallSid: recording.call }), RecordingSid: recording.sid, RecordingUrl: url, RecordingStatus: status, RecordingChannels: '2', RecordingStartTime: rfc2822(this.now()), RecordingSource: recording.source, RecordingTrack: 'both',
      ...(status === 'completed' ? { RecordingDuration: String(recording.seconds) } : {}),
    }, account);
  }

  private async finishRecording(recording: TwilioRecording): Promise<void> {
    if (recording.status === 'completed') return;
    recording.status = 'completed';
    await this.recordingPost(recording, 'completed');
  }

  private async run(call: TwilioCall, twiml: string, whisper = false): Promise<void> {
    let verbs: readonly Verb[];
    try {
      verbs = readTwiml(twiml);
    } catch (error) {
      this.debugger.push(error instanceof Error ? error.message : String(error));
      if (!whisper) await this.finish(call, 'completed');
      return;
    }
    await this.verbs(call, verbs, whisper);
  }

  private async verbs(call: TwilioCall, verbs: readonly Verb[], whisper = false): Promise<void> {
    for (const [i, verb] of verbs.entries()) {
      if (call.status !== 'in-progress') return;
      const rest = verbs.slice(i + 1);
      switch (verb.name) {
        case 'Say':
          call.heard.push(verb.text);
          break;
        case 'Play':
          call.heard.push(`play ${verb.text || (verb.attrs['digits'] ?? '')}`);
          break;
        case 'Start': {
          const live = verb.inside.find((v) => v.name === 'Transcription');
          if (live) call.transcription = { name: live.attrs['name'] ?? '', url: live.attrs['statusCallbackUrl'] ?? '', attrs: live.attrs, on: true };
          const recorded = verb.inside.find((v) => v.name === 'Recording');
          if (recorded) await this.recordingPost(this.newRecording({ call: call.sid, conference: null }, recorded.attrs, 'StartCallRecordingTwiML'), 'in-progress');
          break;
        }
        case 'Hangup':
          return this.finish(call, 'completed');
        case 'Reject':
          return this.finish(call, 'busy');
        case 'Redirect':
          return this.run(call, await this.ask(call, verb.text), whisper);
        case 'Gather':
          for (const said of verb.inside) call.heard.push(said.text);
          call.waiting = { kind: 'gather', verb, rest };
          return;
        case 'Record':
          call.waiting = { kind: 'record', verb };
          return;
        case 'Dial':
          return this.dial(call, verb, rest);
        default:
      }
    }
    if (!whisper && call.status === 'in-progress') await this.finish(call, 'completed');
  }

  private async dial(call: TwilioCall, verb: Verb, rest: readonly Verb[]): Promise<void> {
    const room = verb.inside.find((v) => v.name === 'Conference');
    if (room) {
      call.waiting = { kind: 'conference', name: room.text, action: verb.attrs['action'] ?? null, rest };
      await this.join(call, room.text, room.attrs);
      return;
    }
    const legs: string[] = [];
    call.waiting = { kind: 'dial', verb, legs, bridged: null, rest };
    for (const noun of verb.inside) {
      const identity = noun.inside.find((v) => v.name === 'Identity')?.text ?? noun.text;
      const query = noun.inside.filter((v) => v.name === 'Parameter').map((v) => `${v.attrs['name'] ?? ''}=${v.attrs['value'] ?? ''}`).join('&');
      const leg = this.add({
        account: call.account, from: verb.attrs['callerId'] ?? call.from, to: noun.name === 'Client' ? `client:${identity}${query === '' ? '' : `?${query}`}` : noun.text, direction: 'outbound-dial', parent: call.sid,
        url: noun.attrs['url'] ?? null, callback: noun.attrs['statusCallback'] ?? null, events: (noun.attrs['statusCallbackEvent'] ?? 'completed').split(' '), form: noun.attrs,
        sip: noun.name === 'Sip' && noun.attrs['username'] !== undefined ? { username: noun.attrs['username'], password: noun.attrs['password'] ?? '' } : null,
      });
      legs.push(leg.sid);
    }
    for (const leg of legs.map((l) => this.call(l))) {
      await this.progress(leg, 'initiated');
      if (this.notAllowed(call.account, leg.to)) await this.finish(leg, 'failed');
      else await this.progress(leg, 'ringing');
    }
  }

  private async dialOver(parent: TwilioCall, leg: TwilioCall): Promise<void> {
    const dial = parent.waiting;
    if (dial?.kind !== 'dial') return;
    if (this.stuck.has(parent.sid)) return;
    const answered = dial.bridged === leg.sid;
    if (!answered && dial.legs.some((l) => !OVER.includes(this.call(l).status))) return;
    parent.waiting = null;
    const recorded = this.recordings.filter((r) => r.call === parent.sid && r.source === 'DialVerb');
    for (const r of recorded) r.seconds = leg.seconds;
    const said = { DialCallSid: leg.sid, DialCallStatus: answered ? 'completed' : leg.status, DialBridged: String(answered), ...(answered ? { DialCallDuration: String(leg.seconds) } : {}), ...(leg.status === 'failed' && this.dialError !== null ? { ErrorCode: this.dialError } : {}) };
    await this.after(parent, dial.verb.attrs['action'] ?? null, dial.rest, said);
    for (const r of recorded) await this.finishRecording(r);
  }

  private async after(call: TwilioCall, action: string | null, rest: readonly Verb[], said: Record<string, string>): Promise<void> {
    if (action === null) await this.verbs(call, rest);
    else await this.run(call, await this.ask(call, action, said));
  }

  private async join(call: TwilioCall, name: string, attrs: Readonly<Record<string, string>>): Promise<void> {
    let conference = [...this.conferences.values()].find((c) => c.account === call.account && c.name === name && c.status !== 'completed');
    if (!conference) {
      conference = { sid: sid('CF'), name, account: call.account, region: 'us1', participants: [], announced: [], status: 'init' };
      this.conferences.set(conference.sid, conference);
    }
    const { sid: conferenceSid } = conference;
    conference.participants.push({ call: call.sid, label: attrs['participantLabel'] ?? null, ends: attrs['endConferenceOnExit'] === 'true', muted: attrs['muted'] === 'true', hold: false });
    if (attrs['startConferenceOnEnter'] !== 'false') conference.status = 'in-progress';
    if (!this.recordings.some((r) => r.conference === conferenceSid)) await this.startRecording({ call: null, conference: conferenceSid }, attrs, 'Conference');
  }

  private addParticipant(ask: TwilioAsk): TwilioReply {
    const { form } = ask;
    const [to, from, key] = [form.get('To') ?? '', form.get('From') ?? '', ask.at[1] ?? ''];
    const no = this.notAllowed(ask.account, to);
    if (no) return no;
    const events = form.getAll('StatusCallbackEvent');
    const call = this.add({ account: ask.account, from, to, direction: 'outbound-api', callback: form.get('StatusCallback'), events: events.length === 0 ? ['completed'] : events, form: Object.fromEntries(form) });
    this.later(() => this.join(call, this.conferences.get(key)?.name ?? key, { participantLabel: form.get('Label') ?? '', endConferenceOnExit: form.get('EndConferenceOnExit') ?? 'false', startConferenceOnEnter: form.get('StartConferenceOnEnter') ?? 'true' }));
    return ok({ call_sid: call.sid, account_sid: ask.account, conference_sid: this.conferenceAt(ask)?.sid ?? sid('CF'), label: form.get('Label'), muted: false, hold: false, coaching: false, call_sid_to_coach: null, end_conference_on_exit: form.get('EndConferenceOnExit') === 'true', start_conference_on_enter: true, status: 'queued', queue_time: '0', uri: '' }, 201);
  }

  private async leave(call: TwilioCall): Promise<void> {
    const conference = this.conferenceOf(call.sid);
    if (!conference) return;
    const [gone] = conference.participants.splice(conference.participants.findIndex((p) => p.call === call.sid), 1);
    if (gone?.ends === true || conference.participants.length === 0) await this.endConference(conference);
  }

  private async endConference(conference: TwilioConference): Promise<void> {
    if (conference.status === 'completed') return;
    conference.status = 'completed';
    for (const p of conference.participants.splice(0)) {
      const call = this.call(p.call);
      const waiting = call.waiting;
      if (waiting?.kind === 'conference') {
        call.waiting = null;
        await this.after(call, waiting.action, waiting.rest, { DialCallStatus: 'answered' });
      } else await this.finish(call, call.status === 'in-progress' ? 'completed' : 'canceled');
    }
    for (const r of this.recordings) if (r.conference === conference.sid) await this.finishRecording(r);
  }

  private async endLegs(waiting: Waiting | null): Promise<void> {
    if (waiting?.kind !== 'dial') return;
    for (const leg of waiting.legs.map((l) => this.call(l))) await this.finish(leg, leg.status === 'in-progress' ? 'completed' : 'canceled', false);
  }

  private async redirect(call: TwilioCall, twiml: string): Promise<void> {
    if (OVER.includes(call.status) || this.stuck.has(call.sid)) return;
    const was = call.waiting;
    call.waiting = null;
    await this.endLegs(was);
    await this.leave(call);
    const parent = call.parent === null ? undefined : this.calls.get(call.parent);
    const bridged = parent?.waiting?.kind === 'dial' && parent.waiting.bridged === call.sid;
    await this.run(call, twiml);
    if (parent && bridged) await this.dialOver(parent, call);
  }

  private async finish(call: TwilioCall, status: CallStatus, tellParent = true): Promise<void> {
    if (OVER.includes(call.status)) return;
    call.status = status;
    if (call.transcription) call.transcription.on = false;
    const was = call.waiting;
    call.waiting = null;
    await this.endLegs(was);
    await this.leave(call);
    for (const r of this.recordings.filter((one) => one.call === call.sid)) {
      if (r.source !== 'RecordVerb') r.seconds = call.seconds;
      await this.finishRecording(r);
    }
    await this.progress(call, 'completed');
    const parent = call.parent === null ? undefined : this.calls.get(call.parent);
    if (tellParent && parent) await this.dialOver(parent, call);
  }
}
