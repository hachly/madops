// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { TwilioMoney } from './money.ts';

export { sid, signForm, type TwilioAsk, type TwilioFault } from './fake.ts';
export type { TwilioUsage } from './money.ts';
export type { TwilioMessage, TwilioNumber } from './numbers.ts';
export type { TwilioPort } from './porting.ts';
export { USA2P, type TwilioBrand, type TwilioCampaign, type TwilioService, type TwilioVerification } from './registrations.ts';
export type { TwilioCall, TwilioConference, TwilioRecording } from './voice.ts';

export class FakeTwilio extends TwilioMoney {
  static async open(): Promise<FakeTwilio> {
    const made = new FakeTwilio();
    await made.start();
    return made;
  }
}
