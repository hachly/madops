// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { tts } from '@livekit/agents';
import * as google from '@livekit/agents-plugin-google';
import { chirpVoice, GoogleTTS, type ChirpVoices } from './google-tts.ts';
import { GEMINI_VOICES } from './pipeline.ts';

const SAID: Record<string, string> = {
  ar: 'أهلًا، شكرًا لاتصالك! لدي موعد يوم الثلاثاء الساعة الرابعة أو يوم الخميس الساعة العاشرة. أيهما يناسبك أكثر؟',
  bn: 'হ্যালো, ফোন করার জন্য ধন্যবাদ! মঙ্গলবার চারটায় অথবা বৃহস্পতিবার দশটায় সময় আছে। কোনটা আপনার জন্য বেশি সুবিধাজনক?',
  cmn: '您好，感谢来电！周二下午四点和周四上午十点都有空位，您看哪个更方便？',
  de: 'Hallo, danke für Ihren Anruf! Ich habe Dienstag um vier oder Donnerstag um zehn frei. Was passt Ihnen besser?',
  en: 'Hi, thanks for calling! I have Tuesday at four or Thursday at ten. Which suits you better?',
  es: '¡Hola, gracias por llamar! Tengo el martes a las cuatro o el jueves a las diez. ¿Qué le viene mejor?',
  fr: "Bonjour, merci de votre appel ! J'ai mardi à seize heures ou jeudi à dix heures. Qu'est-ce qui vous convient le mieux ?",
  gu: 'નમસ્તે, ફોન કરવા બદલ આભાર! મંગળવારે ચાર વાગ્યે અથવા ગુરુવારે દસ વાગ્યે સમય છે. તમને કયો સમય વધુ અનુકૂળ રહેશે?',
  hi: 'नमस्ते, कॉल करने के लिए धन्यवाद! मंगलवार को चार बजे या गुरुवार को दस बजे का समय है। आपके लिए कौन सा बेहतर रहेगा?',
  id: 'Halo, terima kasih sudah menelepon! Ada waktu hari Selasa jam empat atau Kamis jam sepuluh. Mana yang lebih cocok untuk Anda?',
  it: 'Salve, grazie per aver chiamato! Ho posto martedì alle quattro o giovedì alle dieci. Quale preferisce?',
  ja: 'お電話ありがとうございます。火曜日の四時か木曜日の十時が空いております。どちらがご都合よろしいでしょうか？',
  ka: 'გამარჯობა, მადლობა დარეკვისთვის! თავისუფალია სამშაბათი ოთხი საათი ან ხუთშაბათი ათი საათი. რომელი უფრო გაწყობთ?',
  kn: 'ನಮಸ್ಕಾರ, ಕರೆ ಮಾಡಿದ್ದಕ್ಕೆ ಧನ್ಯವಾದಗಳು! ಮಂಗಳವಾರ ನಾಲ್ಕು ಗಂಟೆಗೆ ಅಥವಾ ಗುರುವಾರ ಹತ್ತು ಗಂಟೆಗೆ ಸಮಯವಿದೆ. ನಿಮಗೆ ಯಾವುದು ಹೆಚ್ಚು ಅನುಕೂಲ?',
  ko: '안녕하세요, 전화 주셔서 감사합니다! 화요일 네 시나 목요일 열 시에 가능합니다. 언제가 더 편하세요?',
  ml: 'നമസ്കാരം, വിളിച്ചതിന് നന്ദി! ചൊവ്വാഴ്ച നാലു മണിക്കോ വ്യാഴാഴ്ച പത്തു മണിക്കോ സമയമുണ്ട്. ഏതാണ് നിങ്ങൾക്ക് കൂടുതൽ സൗകര്യം?',
  mr: 'नमस्कार, फोन केल्याबद्दल धन्यवाद! मंगळवारी चार वाजता किंवा गुरुवारी दहा वाजता वेळ आहे. तुम्हाला कोणती वेळ अधिक सोयीची आहे?',
  nl: 'Hallo, bedankt voor het bellen! Dinsdag om vier uur of donderdag om tien uur kan. Wat komt u beter uit?',
  pl: 'Dzień dobry, dziękuję za telefon! Mam wolny termin we wtorek o szesnastej albo w czwartek o dziesiątej. Który będzie wygodniejszy?',
  pt: 'Olá, agradeço a sua ligação! Tenho terça às quatro ou quinta às dez. Qual fica melhor para você?',
  ro: 'Bună ziua, mulțumesc pentru apel! Am liber marți la ora patru sau joi la ora zece. Ce vi se potrivește mai bine?',
  ru: 'Здравствуйте, спасибо за звонок! Есть время во вторник в четыре или в четверг в десять. Что вам удобнее?',
  ta: 'வணக்கம், அழைத்ததற்கு நன்றி! செவ்வாய்க்கிழமை நான்கு மணிக்கு அல்லது வியாழக்கிழமை பத்து மணிக்கு நேரம் உள்ளது. உங்களுக்கு எது வசதியாக இருக்கும்?',
  te: 'నమస్కారం, కాల్ చేసినందుకు ధన్యవాదాలు! మంగళవారం నాలుగు గంటలకు లేదా గురువారం పది గంటలకు సమయం ఉంది. మీకు ఏది అనుకూలంగా ఉంటుంది?',
  th: 'สวัสดี ขอบคุณที่โทรมา มีเวลาว่างวันอังคารสี่โมงเย็นหรือวันพฤหัสบดีสิบโมงเช้า สะดวกวันไหนมากกว่ากัน',
  tr: 'Merhaba, aradığınız için teşekkürler! Salı saat dörtte ya da perşembe saat onda yerimiz var. Hangisi sizin için daha uygun?',
  uk: 'Добрий день, дякую за дзвінок! Є час у вівторок о четвертій або в четвер о десятій. Що вам зручніше?',
  vi: 'Xin chào, cảm ơn bạn đã gọi! Có lịch trống lúc bốn giờ chiều thứ Ba hoặc mười giờ sáng thứ Năm. Bạn thấy giờ nào tiện hơn?',
};

function wavOf(pcm: Int16Array, rate: number): Buffer {
  const head = Buffer.alloc(44);
  head.write('RIFF', 0, 'latin1');
  head.writeUInt32LE(36 + pcm.byteLength, 4);
  head.write('WAVEfmt ', 8, 'latin1');
  head.writeUInt32LE(16, 16);
  head.writeUInt16LE(1, 20);
  head.writeUInt16LE(1, 22);
  head.writeUInt32LE(rate, 24);
  head.writeUInt32LE(rate * 2, 28);
  head.writeUInt16LE(2, 32);
  head.writeUInt16LE(16, 34);
  head.write('data', 36, 'latin1');
  head.writeUInt32LE(pcm.byteLength, 40);
  return Buffer.concat([head, Buffer.from(pcm.buffer, pcm.byteOffset, pcm.byteLength)]);
}

async function spoken(speaker: tts.TTS, words: string): Promise<Buffer> {
  speaker.on('error', () => undefined);
  const speech = speaker.synthesize(words);
  const frame = await speech.collect().catch((error: unknown) => {
    throw speech.error ?? new Error('Google sent no sound', { cause: error });
  });
  if (speech.error) throw speech.error;
  return wavOf(frame.data, frame.sampleRate);
}

const samples = new Map<string, Promise<Buffer>>();

export async function voiceSample(voice: string, language: string, engine: string, chirp: ChirpVoices | null, project: string): Promise<Buffer> {
  const base = language.split('-')[0] ?? '';
  const words = SAID[base];
  if (words === undefined) throw new Error(`there is no sample sentence in ${language}`);
  if (chirp && !Object.values(chirp).some((voices) => voices.includes(voice))) throw new Error(`Google has no voice ${voice}`);
  const chirpName = engine === 'pipeline' ? chirpVoice(voice, language, chirp) : null;
  if (chirpName?.endsWith(`-${voice}`) === false) throw new Error(`Chirp 3 HD has no voice ${voice} in ${language}`);
  const model = GEMINI_VOICES[engine] ?? 'gemini-3.8-flash-tts';
  const key = chirpName ?? `${model} ${voice} ${base}`;
  const made = samples.get(key) ?? spoken(chirpName ? new GoogleTTS(chirpName) : new google.beta.TTS({ model, voiceName: voice, vertexai: true, project, location: 'global' }), words);
  samples.set(key, made);
  return made.catch((error: unknown) => {
    samples.delete(key);
    throw error;
  });
}
