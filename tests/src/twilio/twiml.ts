// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface Verb {
  readonly name: string;
  readonly attrs: Readonly<Record<string, string>>;
  readonly inside: readonly Verb[];
  readonly text: string;
}

const plain = (text: string): string => text.replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&quot;/g, '"').replace(/&apos;/g, "'").replace(/&#39;/g, "'").replace(/&amp;/g, '&');

const KNOWN: Record<string, string> = {
  Response: '',
  Say: 'voice loop language',
  Play: 'digits loop',
  Pause: 'length',
  Hangup: '',
  Reject: 'reason',
  Redirect: 'method',
  Gather: 'action finishOnKey hints input language method numDigits partialResultCallback partialResultCallbackMethod profanityFilter speechTimeout timeout speechModel enhanced actionOnEmptyResult',
  Record: 'action method timeout finishOnKey maxLength playBeep trim recordingStatusCallback recordingStatusCallbackMethod recordingStatusCallbackEvent transcribe transcribeCallback',
  Start: 'action method',
  Transcription: 'name statusCallbackUrl languageCode track inboundTrackLabel outboundTrackLabel transcriptionEngine speechModel enableProviderData profanityFilter partialResults hints enableAutomaticPunctuation intelligenceService conversationConfiguration conversationId',
  Recording: 'name recordingStatusCallback recordingStatusCallbackMethod recordingStatusCallbackEvent trim track channels recordingConfigurationId',
  Dial: 'action answerOnBridge callerId callReason callerDisplayName hangupOnStar method record recordingStatusCallback recordingStatusCallbackMethod recordingStatusCallbackEvent recordingTrack referUrl referMethod ringTone timeLimit timeout trim sequential recordingConfigurationId',
  Number: 'sendDigits url method byoc statusCallbackEvent statusCallback statusCallbackMethod machineDetection machineDetectionTimeout machineDetectionSpeechThreshold machineDetectionSpeechEndThreshold machineDetectionSilenceTimeout amdStatusCallback amdStatusCallbackMethod',
  Client: 'url method statusCallbackEvent statusCallback statusCallbackMethod clientNotificationUrl',
  Identity: '',
  Parameter: 'name value',
  Sip: 'username password url method statusCallbackEvent statusCallback statusCallbackMethod machineDetection machineDetectionTimeout amdStatusCallback amdStatusCallbackMethod',
  Conference: 'muted beep startConferenceOnEnter endConferenceOnExit participantLabel jitterBufferSize waitUrl waitMethod maxParticipants record region trim coach statusCallbackEvent statusCallback statusCallbackMethod recordingStatusCallback recordingStatusCallbackMethod recordingStatusCallbackEvent eventCallbackUrl recordingConfigurationId',
};

export function readTwiml(xml: string): readonly Verb[] {
  const root: { name: string; attrs: Record<string, string>; inside: Verb[]; text: string } = { name: '', attrs: {}, inside: [], text: '' };
  const open = [root];
  let at = 0;
  for (const m of xml.matchAll(/<\?[^>]*\?>|<(\/?)([A-Za-z]+)((?:\s+[A-Za-z]+="[^"<]*")*)\s*(\/?)>/g)) {
    const top = open.at(-1);
    if (!top) throw new Error(`12100 the TwiML closes more than it opens: ${xml}`);
    const between = xml.slice(at, m.index);
    if (/[<>]/.test(between) || /&(?!(?:amp|lt|gt|quot|apos|#39);)/.test(between + (m[3] ?? ''))) throw new Error(`12100 the TwiML is not well formed: ${xml}`);
    top.text += plain(between);
    at = m.index + m[0].length;
    const name = m[2];
    if (name === undefined) continue;
    if (m[1] === '/') {
      open.pop();
      if (top.name !== name) throw new Error(`12100 </${name}> closes <${top.name}>: ${xml}`);
      continue;
    }
    const allowed = KNOWN[name]?.split(' ');
    if (!allowed) throw new Error(`12200 TwiML has no <${name}>: ${xml}`);
    const attrs = Object.fromEntries([...(m[3] ?? '').matchAll(/([A-Za-z]+)="([^"]*)"/g)].map(([, key = '', value = '']) => [key, plain(value)]));
    for (const key of Object.keys(attrs)) if (!allowed.includes(key)) throw new Error(`12200 <${name}> takes no ${key}: ${xml}`);
    const verb = { name, attrs, inside: [], text: '' };
    top.inside.push(verb);
    if (m[4] !== '/') open.push(verb);
  }
  const [response, more] = root.inside;
  if (open.length !== 1 || response?.name !== 'Response' || more || xml.slice(at).trim() !== '') throw new Error(`12100 the TwiML is not one <Response>: ${xml}`);
  return response.inside;
}
