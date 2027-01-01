// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomBytes } from 'node:crypto';
import { notFound, ok, refuse, sid, type Posted, type TwilioAsk, type TwilioReply } from './fake.ts';
import { TwilioVoice } from './voice.ts';

export const USA2P = 'QE2c6890da8086d771620e9b13fadeba0b';

export interface TwilioService {
  readonly sid: string;
  readonly account: string;
  readonly form: URLSearchParams;
  readonly numbers: Set<string>;
  readonly names: Map<string, string>;
  pool: number;
}

const serviceJson = (s: TwilioService) => ({
  sid: s.sid,
  account_sid: s.account,
  friendly_name: s.form.get('FriendlyName'),
  inbound_request_url: s.form.get('InboundRequestUrl') || null,
  use_inbound_webhook_on_number: s.form.get('UseInboundWebhookOnNumber') === 'true',
});

export interface TwilioBrand {
  readonly sid: string;
  readonly account: string;
  readonly form: URLSearchParams;
  status: string;
  identity: string;
  failure: string | null;
  errors: unknown[];
  feedback: string[];
  score: number | null;
  registryId: string | null;
  updates: number;
  readonly vettings: Record<string, unknown>[];
  codesSent: number;
  emailsSent: number;
}

export interface TwilioCampaign {
  readonly id: string;
  readonly service: string;
  readonly account: string;
  form: URLSearchParams;
  updates: number;
  status: string;
  errors: unknown[];
  rates: unknown;
}

export interface TwilioVerification {
  readonly sid: string;
  readonly account: string;
  form: URLSearchParams;
  status: string;
  editable: boolean;
  editUntil: string | null;
  reasons: unknown[];
  edits: number;
}

export interface TwilioFiled {
  readonly sid: string;
  readonly account: string;
  readonly kind: string;
  form: URLSearchParams;
  status: string;
  readonly holds: string[];
}

const EVENT_TYPES = [
  ...['brand-registered', 'brand-failure', 'brand-unverified', 'brand-verified', 'brand-vetted-verified', 'brand-secondary-vetting-failure'].map((t) => `brand-registration.${t}`),
  ...['campaign-approved', 'campaign-deleted', 'campaign-failure', 'campaign-submitted', 'suspended-campaign-delete-submitted'].map((t) => `campaign-registration.${t}`),
  ...['pending', 'successful', 'failed'].flatMap((t) => [`number-registration.${t}`, `number-deregistration.${t}`]),
].map((t) => `com.twilio.messaging.compliance.${t}`);

const USECASES = ['2FA', 'ACCOUNT_NOTIFICATION', 'AGENTS_FRANCHISES', 'CUSTOMER_CARE', 'DELIVERY_NOTIFICATION', 'FRAUD_ALERT', 'HIGHER_EDUCATION', 'LOW_VOLUME', 'MARKETING', 'MIXED', 'POLLING_VOTING', 'PUBLIC_SERVICE_ANNOUNCEMENT', 'SECURITY_ALERT', 'SOLE_PROPRIETOR', 'CHARITY', 'EMERGENCY', 'K12_EDUCATION', 'PROXY', 'SOCIAL'];

const attributes = (form: URLSearchParams): Record<string, unknown> => JSON.parse(form.get('Attributes') ?? '{}') as Record<string, unknown>;

export class TwilioRegistrations extends TwilioVoice {
  readonly services = new Map<string, TwilioService>();
  readonly brands = new Map<string, TwilioBrand>();
  readonly campaigns = new Map<string, TwilioCampaign>();
  readonly verifications = new Map<string, TwilioVerification>();
  readonly filed = new Map<string, TwilioFiled>();
  readonly sinks: { sid: string; account: string; name: string; url: string }[] = [];
  readonly subscriptions: { sid: string; account: string; name: string; sink: string; types: string[] }[] = [];
  readonly deleted: string[] = [];
  readonly deregistering = new Set<string>();
  readonly registered = new Set<string>();
  usecases = USECASES.map((code) => ({ code, post_approval_required: ['EMERGENCY', 'K12_EDUCATION', 'PROXY', 'SOCIAL'].includes(code) }));
  regulations: Record<string, unknown>[] = [];

  constructor() {
    super();
    this.serviceSender = (service) => {
      const found = this.services.get(service);
      return found ? ([...found.numbers].map((n) => this.numbers.get(n)?.number)[0] ?? [...found.names.values()][0] ?? '') : null;
    };
    const when = () => new Date(this.now()).toISOString().replace(/\.[0-9]+Z$/, 'Z');
    const mine = <T extends { account: string }>(ask: TwilioAsk, found: T | undefined): T | undefined => (found?.account === ask.account ? found : undefined);
    const serviceAt = (ask: TwilioAsk) => mine(ask, this.services.get(ask.at[0] ?? ''));
    const file = (kind: string, prefix: string, status = 'draft') => (ask: TwilioAsk): TwilioReply => {
      const made: TwilioFiled = { sid: sid(prefix), account: ask.account, kind, form: ask.form, status, holds: [] };
      this.filed.set(made.sid, made);
      return ok(filedJson(made), 201);
    };
    const filedJson = (f: TwilioFiled) => ({
      sid: f.sid, account_sid: f.account, friendly_name: f.form.get('FriendlyName'), type: f.form.get('Type') ?? undefined, attributes: f.form.has('Attributes') ? attributes(f.form) : undefined, policy_sid: f.form.get('PolicySid') ?? undefined, regulation_sid: f.form.get('RegulationSid') ?? undefined,
      email: f.form.get('Email') ?? undefined, status: f.status, valid_until: null, date_created: when(), date_updated: when(),
    });
    const filedAt = (kind: string) => (ask: TwilioAsk): TwilioReply => {
      const found = mine(ask, this.filed.get(ask.at[0] ?? ''));
      return found?.kind === kind ? ok(filedJson(found)) : notFound(ask);
    };
    const change = (kind: string) => (ask: TwilioAsk): TwilioReply => {
      const found = mine(ask, this.filed.get(ask.at[0] ?? ''));
      if (found?.kind !== kind) return notFound(ask);
      const form = new URLSearchParams(found.form);
      for (const [name, value] of ask.form) form.set(name, value);
      found.form = form;
      found.status = ask.form.get('Status') ?? found.status;
      return ok(filedJson(found));
    };
    const assign = (ask: TwilioAsk): TwilioReply => {
      const found = mine(ask, this.filed.get(ask.at[0] ?? ''));
      if (!found) return notFound(ask);
      found.holds.push(ask.form.get('ObjectSid') ?? '');
      return ok({ sid: sid('BV'), account_sid: ask.account, object_sid: ask.form.get('ObjectSid'), date_created: when() }, 201);
    };
    const assigned = (ask: TwilioAsk): TwilioReply => this.paged(ask, 'results', (mine(ask, this.filed.get(ask.at[0] ?? ''))?.holds ?? []).map((o) => ({ sid: sid('BV'), account_sid: ask.account, object_sid: o })));
    const evaluate = (ask: TwilioAsk): TwilioReply => {
      const found = mine(ask, this.filed.get(ask.at[0] ?? ''));
      return found ? ok({ sid: sid('EL'), account_sid: ask.account, status: 'compliant', results: [], date_created: when() }, 201) : notFound(ask);
    };
    this.serve({
      'GET events /v1/Sinks': (ask) => this.paged(ask, 'sinks', this.sinks.filter((s) => s.account === ask.account).map((s) => ({ sid: s.sid, description: s.name, sink_type: 'webhook', status: 'active', sink_configuration: { destination: s.url, method: 'POST' } }))),
      'POST events /v1/Sinks': (ask) => {
        const config = JSON.parse(ask.form.get('SinkConfiguration') ?? '{}') as { destination?: string };
        const made = { sid: sid('DG'), account: ask.account, name: ask.form.get('Description') ?? '', url: config.destination ?? '' };
        this.sinks.push(made);
        return ok({ sid: made.sid, description: made.name, sink_type: 'webhook', status: 'initialized', sink_configuration: config }, 201);
      },
      'GET events /v1/Subscriptions': (ask) => this.paged(ask, 'subscriptions', this.subscriptions.filter((s) => s.account === ask.account && (ask.query.get('SinkSid') ?? s.sink) === s.sink).map((s) => ({ sid: s.sid, account_sid: s.account, sink_sid: s.sink, description: s.name }))),
      'POST events /v1/Subscriptions': (ask) => {
        const types = ask.form.getAll('Types').map((t) => (JSON.parse(t) as { type: string }).type);
        const unknown = types.find((t) => !EVENT_TYPES.includes(t));
        if (unknown !== undefined) return refuse(91104, `Invalid Event Type: ${unknown}`);
        const sink = this.sinks.find((s) => s.account === ask.account && s.sid === ask.form.get('SinkSid'));
        if (!sink) return notFound(ask);
        const made = { sid: sid('DF'), account: ask.account, name: ask.form.get('Description') ?? '', sink: sink.sid, types };
        this.subscriptions.push(made);
        return ok({ sid: made.sid, account_sid: ask.account, sink_sid: sink.sid, description: made.name }, 201);
      },
      'GET messaging /v1/Services': (ask) => {
        const [named, sender] = [ask.query.get('FriendlyNameQuery'), ask.query.get('SenderSidQuery')];
        return this.paged(ask, 'services', [...this.services.values()].filter((s) => s.account === ask.account && (named === null || (s.form.get('FriendlyName') ?? '').includes(named)) && (sender === null || s.numbers.has(sender))).map((s) => (serviceJson(s))));
      },
      'POST messaging /v1/Services': (ask) => {
        const made: TwilioService = { sid: sid('MG'), account: ask.account, form: ask.form, numbers: new Set(), names: new Map(), pool: 400 };
        this.services.set(made.sid, made);
        return ok(serviceJson(made), 201);
      },
      'POST messaging /v1/Services/{Sid}': (ask) => {
        const service = serviceAt(ask);
        if (!service) return notFound(ask);
        for (const [name, value] of ask.form) service.form.set(name, value);
        return ok(serviceJson(service));
      },
      'DELETE messaging /v1/Services/{Sid}': (ask) => {
        const service = serviceAt(ask);
        if (!service) return notFound(ask);
        for (const n of service.numbers) this.leaves(n);
        this.services.delete(service.sid);
        this.campaigns.delete(service.sid);
        this.deleted.push(service.sid);
        return { status: 204 };
      },
      'GET messaging /v1/Services/{ServiceSid}/AlphaSenders': (ask) => {
        const service = serviceAt(ask);
        return service ? this.paged(ask, 'alpha_senders', [...service.names].map(([s, name]) => ({ sid: s, account_sid: ask.account, service_sid: service.sid, alpha_sender: name, capabilities: ['SMS'] }))) : notFound(ask);
      },
      'POST messaging /v1/Services/{ServiceSid}/AlphaSenders': (ask) => {
        const service = serviceAt(ask);
        if (!service) return notFound(ask);
        const name = ask.form.get('AlphaSender') ?? '';
        if (!/^(?=.*[A-Za-z])[A-Za-z0-9 _+&-]{1,11}$/.test(name)) return refuse(21709, 'Alpha Sender ID contains invalid characters');
        if ([...service.names.values()].some((n) => n === name)) return refuse(21711, 'Alpha Sender is already in the Messaging Service');
        const made = sid('AI');
        service.names.set(made, name);
        return ok({ sid: made, account_sid: ask.account, service_sid: service.sid, alpha_sender: name, capabilities: ['SMS'] }, 201);
      },
      'DELETE messaging /v1/Services/{ServiceSid}/AlphaSenders/{Sid}': (ask) => (serviceAt(ask)?.names.delete(ask.at[1] ?? '') ? { status: 204 } : notFound(ask)),
      'GET messaging /v1/Services/{ServiceSid}/PhoneNumbers': (ask) => {
        const service = serviceAt(ask);
        return service ? this.paged(ask, 'phone_numbers', [...service.numbers].map((n) => ({ sid: n, account_sid: ask.account, service_sid: service.sid, phone_number: this.numbers.get(n)?.number }))) : notFound(ask);
      },
      'GET messaging /v1/Services/{ServiceSid}/PhoneNumbers/{Sid}': (ask) => (serviceAt(ask)?.numbers.has(ask.at[1] ?? '') ? ok({ sid: ask.at[1], service_sid: ask.at[0] }) : notFound(ask)),
      'POST messaging /v1/Services/{ServiceSid}/PhoneNumbers': (ask) => {
        const service = serviceAt(ask);
        const number = this.numbers.get(ask.form.get('PhoneNumberSid') ?? '');
        if (!service || number?.account !== ask.account) return notFound(ask);
        if (service.numbers.has(number.sid)) return refuse(21710, 'Phone Number or Short Code is already in the Messaging Service.', 409);
        if ([...this.services.values()].some((s) => s.numbers.has(number.sid))) return refuse(21712, 'Phone Number or Short Code is associated with another Messaging Service.', 409);
        if (this.deregistering.has(number.sid)) return { status: 400, body: { message: 'The phone number is being deregistered from its earlier campaign.', status: 400 } };
        if (service.numbers.size >= service.pool) return refuse(21714, 'Messaging Service Number Pool size limit reached', 409);
        service.numbers.add(number.sid);
        return ok({ sid: number.sid, account_sid: ask.account, service_sid: service.sid, phone_number: number.number, country_code: 'US', capabilities: ['SMS', 'MMS', 'Voice'] }, 201);
      },
      'DELETE messaging /v1/Services/{ServiceSid}/PhoneNumbers/{Sid}': (ask) => {
        if (!serviceAt(ask)?.numbers.delete(ask.at[1] ?? '')) return notFound(ask);
        this.leaves(ask.at[1] ?? '');
        return { status: 204 };
      },
      'POST messaging /v1/a2p/BrandRegistrations': (ask) => {
        const made: TwilioBrand = { sid: sid('BN'), account: ask.account, form: ask.form, status: 'PENDING', identity: 'SELF_DECLARED', failure: null, errors: [], feedback: [], score: null, registryId: null, updates: 0, vettings: [], codesSent: 0, emailsSent: 0 };
        this.brands.set(made.sid, made);
        return ok(this.brandJson(made), 201);
      },
      'GET messaging /v1/a2p/BrandRegistrations': (ask) => this.paged(ask, 'data', [...this.brands.values()].filter((b) => b.account === ask.account).map((b) => this.brandJson(b))),
      'GET messaging /v1/a2p/BrandRegistrations/{Sid}': (ask) => {
        const brand = mine(ask, this.brands.get(ask.at[0] ?? ''));
        return brand ? ok(this.brandJson(brand)) : notFound(ask);
      },
      'POST messaging /v1/a2p/BrandRegistrations/{Sid}': (ask) => {
        const brand = mine(ask, this.brands.get(ask.at[0] ?? ''));
        if (!brand) return notFound(ask);
        if (brand.status === 'SUSPENDED') return refuse(21731, 'Cannot perform operation on suspended brand');
        if (brand.status !== 'FAILED') return refuse(21725, 'Brand can only be updated when in FAILED state');
        if (brand.updates === 3) return refuse(21724, 'Brand update count exceeded');
        Object.assign(brand, { status: 'PENDING', failure: null, errors: [], feedback: [], updates: brand.updates + 1 });
        return ok(this.brandJson(brand));
      },
      'POST messaging /v1/a2p/BrandRegistrations/{BrandRegistrationSid}/SmsOtp': (ask) => {
        const brand = mine(ask, this.brands.get(ask.at[0] ?? ''));
        if (!brand) return notFound(ask);
        brand.codesSent++;
        return ok({ account_sid: ask.account, brand_registration_sid: brand.sid }, 201);
      },
      'POST messaging /v1/a2p/BrandRegistrations/{BrandSid}/2fa': (ask) => {
        const brand = mine(ask, this.brands.get(ask.at[0] ?? ''));
        if (!brand) return notFound(ask);
        brand.emailsSent++;
        return ok({}, 201);
      },
      'GET messaging /v1/a2p/BrandRegistrations/{BrandSid}/Vettings': (ask) => {
        const brand = mine(ask, this.brands.get(ask.at[0] ?? ''));
        return brand ? this.paged(ask, 'data', brand.vettings) : notFound(ask);
      },
      'POST messaging /v1/a2p/BrandRegistrations/{BrandSid}/Vettings': (ask) => {
        const brand = mine(ask, this.brands.get(ask.at[0] ?? ''));
        if (!brand) return notFound(ask);
        const made = { account_sid: ask.account, brand_sid: brand.sid, brand_vetting_sid: sid('VT'), vetting_provider: ask.form.get('VettingProvider'), vetting_id: ask.form.get('VettingId'), vetting_class: 'STANDARD', vetting_status: 'IN_PROGRESS', date_created: when(), date_updated: when() };
        brand.vettings.push(made);
        return ok(made, 201);
      },
      'GET messaging /v1/Services/{MessagingServiceSid}/Compliance/Usa2p/Usecases': (ask) => (serviceAt(ask) ? ok({ us_app_to_person_usecases: this.usecases.map((u) => ({ ...u, name: u.code, description: '' })) }) : notFound(ask)),
      'GET messaging /v1/Services/{MessagingServiceSid}/Compliance/Usa2p': (ask) => {
        const held = mine(ask, this.campaigns.get(ask.at[0] ?? ''));
        return serviceAt(ask) ? this.paged(ask, 'compliance', held ? [this.campaignJson(held)] : []) : notFound(ask);
      },
      'GET messaging /v1/Services/{MessagingServiceSid}/Compliance/Usa2p/{Sid}': (ask) => {
        const held = mine(ask, this.campaigns.get(ask.at[0] ?? ''));
        return held && ask.at[1] === USA2P ? ok(this.campaignJson(held)) : notFound(ask);
      },
      'POST messaging /v1/Services/{MessagingServiceSid}/Compliance/Usa2p': (ask) => this.fileCampaign(ask, serviceAt(ask)),
      'POST messaging /v1/Services/{MessagingServiceSid}/Compliance/Usa2p/{Sid}': (ask) => {
        const held = mine(ask, this.campaigns.get(ask.at[0] ?? ''));
        if (!held || ask.at[1] !== USA2P) return notFound(ask);
        if (held.status !== 'FAILED') return refuse(21604, 'Campaign update is allowed only for FAILURE state(s)');
        const form = new URLSearchParams(held.form);
        for (const name of new Set(ask.form.keys())) {
          form.delete(name);
          for (const value of ask.form.getAll(name)) form.append(name, value);
        }
        Object.assign(held, { form, status: 'IN_PROGRESS', errors: [], updates: held.updates + 1 });
        return ok(this.campaignJson(held));
      },
      'DELETE messaging /v1/Services/{MessagingServiceSid}/Compliance/Usa2p/{Sid}': (ask) => {
        const held = mine(ask, this.campaigns.get(ask.at[0] ?? ''));
        if (!held || ask.at[1] !== USA2P) return notFound(ask);
        if (held.status === 'SUSPENDED') return refuse(21729, 'A suspended campaign cannot be deleted.');
        this.campaigns.delete(held.service);
        this.deleted.push(`campaign@${held.service}`);
        return { status: 204 };
      },
      'GET messaging /v1/Tollfree/Verifications': (ask) => {
        const [number, status] = [ask.query.get('TollfreePhoneNumberSid'), ask.query.get('Status')];
        return this.paged(ask, 'verifications', [...this.verifications.values()].filter((v) => v.account === ask.account && (number === null || v.form.get('TollfreePhoneNumberSid') === number) && (status === null || v.status === status)).map((v) => this.verificationJson(v)));
      },
      'POST messaging /v1/Tollfree/Verifications': (ask) => {
        const made: TwilioVerification = { sid: sid('HH'), account: ask.account, form: ask.form, status: 'PENDING_REVIEW', editable: false, editUntil: null, reasons: [], edits: 0 };
        this.verifications.set(made.sid, made);
        return ok(this.verificationJson(made), 201);
      },
      'GET messaging /v1/Tollfree/Verifications/{Sid}': (ask) => {
        const found = mine(ask, this.verifications.get(ask.at[0] ?? ''));
        return found ? ok(this.verificationJson(found)) : notFound(ask);
      },
      'POST messaging /v1/Tollfree/Verifications/{Sid}': (ask) => {
        const found = mine(ask, this.verifications.get(ask.at[0] ?? ''));
        if (!found) return notFound(ask);
        if (!found.editable) return { status: 400, body: { message: 'This verification may not be edited.', status: 400 } };
        const form = new URLSearchParams(found.form);
        for (const [name, value] of ask.form) form.set(name, value);
        Object.assign(found, { form, status: 'PENDING_REVIEW', editable: false, editUntil: null, reasons: [], edits: found.edits + 1 });
        return ok(this.verificationJson(found));
      },
      'DELETE messaging /v1/Tollfree/Verifications/{Sid}': (ask) => {
        const found = mine(ask, this.verifications.get(ask.at[0] ?? ''));
        if (!found) return notFound(ask);
        this.verifications.delete(found.sid);
        this.deleted.push(found.sid);
        return { status: 204 };
      },
      'POST trusthub /v1/CustomerProfiles': file('profile', 'BU'),
      'GET trusthub /v1/CustomerProfiles/{Sid}': filedAt('profile'),
      'POST trusthub /v1/CustomerProfiles/{Sid}': change('profile'),
      'POST trusthub /v1/CustomerProfiles/{CustomerProfileSid}/EntityAssignments': assign,
      'POST trusthub /v1/CustomerProfiles/{CustomerProfileSid}/Evaluations': evaluate,
      'GET trusthub /v1/CustomerProfiles/{CustomerProfileSid}/EntityAssignments': assigned,
      'POST trusthub /v1/EndUsers': file('user', 'IT'),
      'GET trusthub /v1/EndUsers/{Sid}': filedAt('user'),
      'POST trusthub /v1/EndUsers/{Sid}': change('user'),
      'POST trusthub /v1/SupportingDocuments': file('document', 'RD'),
      'GET trusthub /v1/SupportingDocuments/{Sid}': filedAt('document'),
      'POST trusthub /v1/SupportingDocuments/{Sid}': change('document'),
      'POST trusthub /v1/TrustProducts': file('product', 'BU'),
      'GET trusthub /v1/TrustProducts/{TrustProductSid}/EntityAssignments': assigned,
      'POST trusthub /v1/TrustProducts/{TrustProductSid}/EntityAssignments': assign,
      'POST trusthub /v1/TrustProducts/{TrustProductSid}/Evaluations': evaluate,
      'GET trusthub /v1/TrustProducts/{Sid}': filedAt('product'),
      'POST trusthub /v1/TrustProducts/{Sid}': change('product'),
      'GET numbers /v2/RegulatoryCompliance/Regulations': (ask) => this.paged(ask, 'results', this.regulations.filter((r) => (['EndUserType', 'IsoCountry', 'NumberType'] as const).every((name) => ask.query.get(name) === null || r[{ EndUserType: 'end_user_type', IsoCountry: 'iso_country', NumberType: 'number_type' }[name]] === ask.query.get(name)))),
      'POST numbers /v2/RegulatoryCompliance/EndUsers': file('end-user', 'IT'),
      'POST numbers /v2/RegulatoryCompliance/SupportingDocuments': file('proof', 'RD', 'pending-review'),
      'GET numbers /v2/RegulatoryCompliance/SupportingDocuments/{Sid}': filedAt('proof'),
      'POST numbers /v2/RegulatoryCompliance/Bundles': file('bundle', 'BU'),
      'GET numbers /v2/RegulatoryCompliance/Bundles': (ask) => this.paged(ask, 'results', [...this.filed.values()].filter((f) => f.kind === 'bundle' && f.account === ask.account && f.status === (ask.query.get('Status') ?? f.status) && (f.form.get('FriendlyName') ?? '').includes(ask.query.get('FriendlyName') ?? '')).map(filedJson)),
      'GET numbers /v2/RegulatoryCompliance/Bundles/{Sid}': filedAt('bundle'),
      'POST numbers /v2/RegulatoryCompliance/Bundles/{Sid}': change('bundle'),
      'DELETE numbers /v2/RegulatoryCompliance/Bundles/{Sid}': (ask) => (mine(ask, this.filed.get(ask.at[0] ?? '')) && this.filed.delete(ask.at[0] ?? '') ? { status: 204 } : notFound(ask)),
      'POST numbers /v2/RegulatoryCompliance/Bundles/{BundleSid}/ItemAssignments': assign,
      'GET numbers /v2/RegulatoryCompliance/Bundles/{BundleSid}/ItemAssignments': assigned,
      'POST numbers /v2/RegulatoryCompliance/Bundles/{BundleSid}/Evaluations': evaluate,
      'GET numbers /v2/RegulatoryCompliance/Bundles/{BundleSid}/Evaluations': (ask) => this.paged(ask, 'results', []),
    });
  }

  private leaves(number: string): void {
    if (this.registered.delete(number)) this.deregistering.add(number);
  }

  private brandJson(b: TwilioBrand) {
    return {
      sid: b.sid, account_sid: b.account, customer_profile_bundle_sid: b.form.get('CustomerProfileBundleSid'), a2p_profile_bundle_sid: b.form.get('A2PProfileBundleSid'), brand_type: b.form.get('BrandType') ?? 'STANDARD', status: b.status, tcr_id: b.registryId, failure_reason: b.failure, errors: b.errors,
      brand_score: b.score, brand_feedback: b.feedback, identity_status: b.identity, russell_3000: false, government_entity: false, tax_exempt_status: '', skip_automatic_sec_vet: b.form.get('SkipAutomaticSecVet') === 'true', mock: b.form.get('Mock') === 'true', url: `https://messaging.twilio.com/v1/a2p/BrandRegistrations/${b.sid}`, links: {},
    };
  }

  private campaignJson(c: TwilioCampaign) {
    const list = (name: string) => c.form.getAll(name);
    return {
      sid: USA2P, account_sid: c.account, brand_registration_sid: c.form.get('BrandRegistrationSid'), messaging_service_sid: c.service, description: c.form.get('Description'), message_samples: list('MessageSamples'), us_app_to_person_usecase: c.form.get('UsAppToPersonUsecase'),
      has_embedded_links: c.form.get('HasEmbeddedLinks') === 'true', has_embedded_phone: c.form.get('HasEmbeddedPhone') === 'true', subscriber_opt_in: c.form.get('SubscriberOptIn') === 'true', age_gated: c.form.get('AgeGated') === 'true', direct_lending: c.form.get('DirectLending') === 'true', campaign_status: c.status, campaign_id: c.id, is_externally_registered: false,
      rate_limits: c.rates, message_flow: c.form.get('MessageFlow'), opt_in_message: c.form.get('OptInMessage'), opt_out_message: c.form.get('OptOutMessage'), help_message: c.form.get('HelpMessage'), opt_in_keywords: list('OptInKeywords'), opt_out_keywords: list('OptOutKeywords'), help_keywords: list('HelpKeywords'), mock: false, errors: c.errors,
    };
  }

  private verificationJson(v: TwilioVerification) {
    return {
      sid: v.sid, account_sid: v.account, status: v.status, tollfree_phone_number_sid: v.form.get('TollfreePhoneNumberSid'), business_name: v.form.get('BusinessName'), rejection_reason: null, rejection_reasons: v.reasons, error_code: null, edit_allowed: v.status === 'TWILIO_REJECTED' ? v.editable : null, edit_expiration: v.editUntil,
    };
  }

  private fileCampaign(ask: TwilioAsk, service: TwilioService | undefined): TwilioReply {
    const { form } = ask;
    if (!service) return notFound(ask);
    if (this.campaigns.has(service.sid)) return refuse(21604, 'A Messaging Service can only be linked with one Campaign at a time.');
    const brand = this.brands.get(form.get('BrandRegistrationSid') ?? '');
    if (brand?.account !== ask.account) return notFound(ask);
    const problem = this.campaignProblem(form);
    if (problem !== null) return refuse(21604, problem);
    const made: TwilioCampaign = { id: `CM${randomBytes(3).toString('hex').toUpperCase()}`, service: service.sid, account: ask.account, form, updates: 0, status: 'PENDING', errors: [], rates: null };
    this.campaigns.set(service.sid, made);
    return ok(this.campaignJson(made), 201);
  }

  private campaignProblem(form: URLSearchParams): string | null {
    const samples = form.getAll('MessageSamples');
    if (samples.length < 2 || samples.length > 5) return 'MessageSamples needs two to five samples';
    if (samples.some((s) => s.length < 20 || s.length > 1024)) return 'Each MessageSamples sample is 20 to 1024 characters';
    if ((form.get('Description') ?? '').length < 40) return 'Description is at least 40 characters';
    if ((form.get('MessageFlow') ?? '').length < 40) return 'MessageFlow is at least 40 characters';
    for (const name of ['OptOutMessage', 'HelpMessage', 'OptInMessage']) {
      const value = form.get(name);
      if (value !== null && (value.length < 20 || value.length > 320)) return `${name} is 20 to 320 characters`;
    }
    const keywords = form.getAll('OptInKeywords');
    if (keywords.some((k) => !/^[A-Za-z0-9]{1,255}$/.test(k))) return 'Each of OptInKeywords is alphanumeric, 255 characters at most';
    if (keywords.length > 0 && form.get('OptInMessage') === null) return 'OptInMessage is required with OptInKeywords';
    if (!USECASES.includes(form.get('UsAppToPersonUsecase') ?? '')) return 'UsAppToPersonUsecase is not a use case';
    return null;
  }

  async event(account: string, type: string, data: Record<string, unknown>): Promise<Posted[]> {
    const full = `com.twilio.messaging.compliance.${type}`;
    if (!EVENT_TYPES.includes(full)) throw new Error(`Twilio documents no event ${full}`);
    const told: Posted[] = [];
    for (const s of this.subscriptions.filter((one) => one.account === account && one.types.includes(full))) {
      const sink = this.sinks.find((one) => one.sid === s.sink);
      const event = { specversion: '1.0', type: full, source: sid('AB'), id: sid('NO'), dataschema: 'https://events-schemas.twilio.com/', datacontenttype: 'application/json', time: new Date(this.now()).toISOString(), data: { accountsid: account, ...data } };
      if (sink) told.push(await this.postEvents(sink.url, [event], account));
    }
    return told;
  }

  async numberEvent(number: string, what: 'registration' | 'deregistration', state: 'pending' | 'successful' | 'failed', more: Record<string, unknown> = {}): Promise<Posted[]> {
    const held = this.numberHeld(number);
    if (what === 'registration' && state === 'successful') this.registered.add(held.sid);
    if (what === 'deregistration' && state !== 'pending') this.deregistering.delete(held.sid);
    const service = [...this.services.values()].find((s) => s.numbers.has(held.sid));
    return this.event(held.account, `number-${what}.${state}`, { phonenumbersid: held.sid, messagingservicesid: service?.sid, timestamp: this.now(), ...more });
  }

  async decideBrand(brand: TwilioBrand, status: 'APPROVED' | 'FAILED', more: { identity?: string; failure?: string; feedback?: string[]; score?: number; registryId?: string | null; errors?: { error_code: number; description: string; fields: string[] }[] } = {}): Promise<Posted[]> {
    Object.assign(brand, { status, feedback: more.feedback ?? [], score: more.score ?? null, registryId: more.registryId === undefined ? 'BXXXXXX' : more.registryId, identity: more.identity ?? (status === 'APPROVED' ? 'VERIFIED' : 'UNVERIFIED'), failure: more.failure ?? null, errors: more.errors ?? [] });
    return this.event(brand.account, `brand-registration.${status === 'APPROVED' ? 'brand-registered' : 'brand-failure'}`, { brandsid: brand.sid, brandstatus: status === 'APPROVED' ? 'registered' : 'registration_failed', updateddate: this.now() });
  }

  async decideCampaign(campaign: TwilioCampaign, status: 'VERIFIED' | 'FAILED' | 'SUSPENDED', more: { errors?: unknown[]; rates?: unknown } = {}): Promise<Posted[]> {
    Object.assign(campaign, { status, errors: more.errors ?? [], rates: more.rates ?? null });
    if (status === 'SUSPENDED') return [];
    return this.event(campaign.account, `campaign-registration.${status === 'VERIFIED' ? 'campaign-approved' : 'campaign-failure'}`, { brandsid: campaign.form.get('BrandRegistrationSid'), messagingservicesid: campaign.service, campaignsid: campaign.id, updateddate: this.now() });
  }
}
