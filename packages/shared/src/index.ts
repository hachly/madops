// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export const DEFAULT_PRODUCT_NAME = 'madOps';

export function productName(configured?: string): string {
  const name = configured?.trim();
  return name ? name : DEFAULT_PRODUCT_NAME;
}

export { AI_FEATURES, AI_FEATURES_SWITCHED, AI_REPLY_ESTIMATE, DictationAudio, notModelWords, AI_FEATURE_NAMES, aiFeaturesSwitchedOf, aiSwitchKey, isAiFeature, type AiFeature, type AiFeaturesSwitched } from './ai.ts';
export { CARD_FIELDS_CHECKED, CARD_FIELDS_ERROR, CARD_FIELDS_HEIGHT, CARD_FIELDS_TOKEN, CARD_FIELDS_TOKENIZE } from './card-fields.ts';
export { appCssProblem, scopedCssProblem } from './css.ts';
export { DOMAIN_NAME, DOMAIN_NAME_MAX, UNSET_NEUTRAL_DOMAIN, isDomainName, routable } from './domain-name.ts';
export { AUTO_GENERATED, EMAIL_VERDICTS, emailsIn, holdsEmail, isEmail, isEmailShaped, normaliseEmail, replaceEmails, senderProven, sentByMachine, type EmailVerdict, type SenderAuthentication, type EmailsInText, type TextSpan } from './email.ts';
export { escapeHtml } from './html.ts';
export { addressLines, type PostalAddress } from './address.ts';
export { DEFAULT_TOKEN_VALUES, EMAIL_LOOK } from './email-look.ts';
export { EMAIL_ACTION_END, EMAIL_ACTION_MARK, SystemEmailInput, emailActionHtml, emailBlocksHtml, emailBlocksText, layoutEmail, systemEmailAllowed, type EmailBlock, type EmailBrand, type EmailFooter, type LaidOutEmail, type LayoutEmail } from './email-layout.ts';
export { inlineMarks, markLink, markParts, markRuns, type MarkPart, type MarkRun } from './text-marks.ts';
export {
  SYSTEM_EMAIL_ACTIONS,
  SYSTEM_EMAIL_BODY_MAX,
  SYSTEM_EMAIL_DEFAULTS,
  SYSTEM_EMAIL_FIELD_MEANINGS,
  SYSTEM_EMAIL_FIELDS,
  SYSTEM_EMAIL_KINDS,
  SYSTEM_EMAIL_LINK,
  SYSTEM_EMAIL_PURPOSES,
  SYSTEM_EMAIL_SUBJECT_MAX,
  canonicalSystemEmails,
  renderSystemEmail,
  systemEmailFieldsIn,
  systemEmailProblem,
  type RenderedSystemEmail,
  type SystemEmailKind,
  type SystemEmailOptions,
  type SystemEmailOverride,
  type SystemEmailOverrides,
  type SystemEmailText,
} from './system-emails.ts';
export { HIDDEN_ADDRESS, NEVER_HIDDEN, SHOWN_TWICE, TOLD_OF, copyStopped, hiddenAddresses, hidesAny, withOtherForms, withoutAddresses, withoutCopyAddresses, type CopyRole, type HiddenAddresses } from './hidden-addresses.ts';
export { UNREAD_FILE, UNREAD_SENT_FILE, refusedForNow, reportedState } from './delivery.ts';
export { UNPRICED, WALLET_PAID_CHANNELS, WALLET_STOPS, isWalletRefusal, isWalletStop, walletCannotPay, walletCause, walletNotSent, walletRefused, walletReasonIn, walletRemedy, walletStop, walletStopped, toppingUpFixes, type SendingWallet, type WalletRefusalReason, type WalletStop } from './wallet-refusal.ts';
export { STILL_DUE_TOOLS, stillDueStop, type StillDue, type StillDueAsk } from './still-due.ts';
export { TEXT_ITEM, textCountryOf, textCharge, textItem, textSegments, withFooter, type TextEncoding } from './text-segments.ts';
export { isUuid, isUuidV7, newId } from './ids.ts';
export { own } from './own.ts';
export { addressAnswer, addressText, countryCode, postalAddressOf, type AddressAnswer } from './postal-address.ts';
export { splitName } from './person-name.ts';
export { splitDetails, withDetails } from './provider-details.ts';
export { canonicalJson, sameValue } from './same-value.ts';
export { LINK_GONE, SIGNED_OUT, linkOrigin, neutralPortalHost, type LinkHost, type LinkPlace } from './links.ts';
export { LINK_SCHEMES, safeUrl, WEB_SCHEMES } from './url.ts';
export { bracedIn, mergeFieldUses, onlyMergeField, replaceMergeFields, type Braced, type MergeFieldUse, type MergeGrammar } from './merge-fields.ts';
export {
  MAX_INTERVAL,
  RECURRENCE_LIMIT,
  RECURRENCE_YEARS,
  expandRecurrence,
  recurrenceDates,
  recurrenceInstant,
  nextRecurrence,
  parseRecurrence,
  type Frequency,
  type Occurrence,
  type RecurrenceProblem,
  type RecurrenceRule,
  type RecurrenceStart,
  type RuleDay,
} from './recurrence.ts';
export {
  BUILT_IN_RECORD_KINDS,
  PRINCIPAL_KINDS,
  SEND_LIMITED_AGENTS,
  INTERNAL_AGENTS,
  actingUserOf,
  actsForAUser,
  isInternalAgent,
  isAccountScope,
  ACCOUNT_UNSUBSCRIBE,
  OPERATOR_DUTY_PREFIX,
  operatorOnDuty,
  isPrincipalKind,
  sendLimitMayHold,
  type BuiltInRecordKind,
  type Principal,
  type PrincipalKind,
  type RecordKind,
  type TenantContext,
} from './tenancy.ts';
