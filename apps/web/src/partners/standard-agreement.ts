// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface AgreementInput {
  product: string;
  company: string;
  partner: string;
  law: string;
  currency: string;
  founding: boolean;
  affiliateBps: number | null;
  terms: {
    planName: string;
    directBps: number;
    secondBps: number;
    duration: 'lifetime' | 'first' | 'months';
    months: number;
    buyoutMultiple: number;
    waiverBps: number;
    canRecruit: boolean;
    noticeDays: number;
  };
}

type Clause = { key: string; text: string };
type Section = { key: string; title: string; clauses: Clause[] };

const pct = (bps: number) => `${Number((bps / 100).toFixed(2))}%`;
const sentence = (text: string) => text.trim().replace(/[.\s]+$/, '');

export function standardAgreement(input: AgreementInput): string {
  const { product, currency, founding, terms } = input;
  const second = terms.secondBps > 0;
  const recruit = terms.canRecruit;
  const waiver = terms.waiverBps > 0;
  const lifetime = terms.duration === 'lifetime';
  const capital = currency === 'USD' ? 'US$5,000' : `${currency} 5,000`;
  const span =
    terms.duration === 'lifetime'
      ? 'for as long as the customer pays for the subscription'
      : terms.duration === 'months'
        ? `to payments in the first ${terms.months} months after the customer's first payment`
        : "to the customer's first payment only";

  const sections: Section[] = [
    {
      key: 'appointment',
      title: 'Appointment and independence',
      clauses: [
        {
          key: 'appoint',
          text: `The Company appoints the Partner as a non-exclusive affiliate for ${product}. The Partner may promote ${product} through its own channels, publish tutorials and comparisons, and give feedback. The Partner must ensure that anyone acting for it complies with this agreement. It is responsible for their conduct.`,
        },
        ...(waiver
          ? [
              {
                key: 'waiver',
                text:
                  terms.waiverBps >= 10_000
                    ? `The Company will waive the subscription fee for the Partner's ${product} Account during the term. Usage charges still apply.`
                    : `The Company will reduce the subscription fee for the Partner's ${product} Account by ${pct(terms.waiverBps)} during the term. Usage charges still apply.`,
              },
            ]
          : []),
        {
          key: 'title',
          text: founding
            ? `During the term, the Partner may use the title “${terms.planName}” on its own or with the ${product} name, including on LinkedIn. No qualifier is required in the title. Clause §claims still applies to promotions. The title gives no equity or management rights. The parties are independent contractors. This agreement creates no employment, agency, partnership or joint venture.`
            : 'The parties are independent contractors. This agreement creates no employment, agency, partnership or joint venture.',
        },
        {
          key: 'impersonation',
          text: `The Partner and anyone acting for it may not present themselves as the Company or ${product}. They must not claim or imply, including through profile settings, that they are employees, owners, co-owners, founders, co-founders, directors or official representatives of the Company or ${product}. They have no authority to speak for or bind the Company. They may not collect payments, agree terms or promise discounts, refunds, support or future features on the Company's behalf.`,
        },
        {
          key: 'services',
          text: "The Partner may sell its own migration and implementation services. It sets its prices, keeps all service fees and is solely responsible for the work. It must contract and invoice in its own name and distinguish its services from the Company's subscriptions.",
        },
      ],
    },
    {
      key: 'brand',
      title: 'Brand use and promotions',
      clauses: [
        {
          key: 'licence',
          text: `The Company grants the Partner a non-exclusive, non-transferable licence during the term to use the ${product} name and approved, unaltered logos solely to promote ${product}. The Partner may identify the Company as operator but may not sublicense these rights or imply the Company endorses the Partner's products or services. The Company retains its brand rights.`,
        },
        {
          key: 'names',
          text: "The Partner must not use either party's brand or a confusing variation in a domain, social handle, email address, trade mark or business name, or make a channel look official. Paid ads using either brand and bids on branded search terms require the Company's prior written approval.",
        },
        {
          key: 'claims',
          text: 'The Partner must comply with all applicable advertising, marketing and privacy laws, including any requirements to disclose its commercial relationship with the Company. All promotional claims must be accurate and substantiated. Spam, fake reviews and misleading practices are prohibited.',
        },
        {
          key: 'suspend',
          text: 'The Company may request proof of compliance. For any breach of clause §appointment or §brand, it may suspend brand use immediately by email. Within 24 hours of notice, the Partner must correct or remove the offending content or, if a third party controls it, request removal and promptly follow up.',
        },
      ],
    },
    {
      key: 'commissions',
      title: lifetime ? 'Lifetime commissions' : 'Commissions',
      clauses: [
        {
          key: 'direct',
          text: `${pct(terms.directBps)} for direct referrals. The Company will pay the Partner ${pct(terms.directBps)} of subscription revenue from each customer it directly refers.`,
        },
        ...(second
          ? [
              {
                key: 'second',
                text: `${pct(terms.secondBps)} for second-tier referrals. The Company pays the Partner ${pct(terms.secondBps)} of subscription revenue from customers referred by affiliates the Partner recruits directly. This is separate from the affiliate's own commission${input.affiliateBps ? `, currently ${pct(input.affiliateBps)}` : ''}. Recruitment alone and deeper tiers earn nothing.`,
              },
            ]
          : []),
        {
          key: 'fixed',
          text: `${second ? 'Only one rate applies per customer. Both rates stay fixed despite programme changes and apply' : 'The rate stays fixed despite programme changes and applies'} ${span}, subject to clause §buyout.`,
        },
        {
          key: 'revenue',
          text: `Subscription revenue means ${product} subscription fees the Company actually receives, including renewals and upgrades, net of discounts, sales taxes (including VAT), refunds and chargebacks. Usage charges and separate service fees are excluded. No item is deducted twice.`,
        },
      ],
    },
    {
      key: 'attribution',
      title: 'Attribution and payment',
      clauses: [
        {
          key: 'record',
          text: `The Company records customer${recruit ? ' and affiliate' : ''} sign-ups through referral links or codes. If claims conflict, the tracking record at sign-up governs unless the parties agree otherwise. They may confirm or correct attribution by email. Self-referrals, fraudulent referrals and manipulated tracking do not qualify.`,
        },
        {
          key: 'pay',
          text: `Within 30 days after each month-end, the Company will pay the Partner in ${currency} and send a statement of referrals, revenue${second ? ' by tier' : ''}, adjustments and commissions. Commission accrues when the Company receives payment, including prepayments. Later refunds and chargebacks adjust the next statement.`,
        },
        {
          key: 'disputes',
          text: 'The parties will review disputes in good faith against the records. The Company must pay undisputed sums on time and correct agreed errors in the next statement. Each party bears its taxes and costs.',
        },
      ],
    },
    {
      key: 'buyout',
      title: "The Company's right to buy out future commissions",
      clauses: [
        {
          key: 'right',
          text: `The Company may buy out ${second ? 'both tiers of ' : ''}future commissions on all existing qualifying referrals, including trials, at any time during or after the term without further approval from the Partner.\n\nBuyout price = ${terms.buyoutMultiple} × average monthly commission`,
        },
        {
          key: 'average',
          text: `The average combines ${second ? 'both tiers' : 'all commissions'} over the six full calendar months before payment, including months with no commission. If fewer full months have passed since the first commission was earned on those referrals, use all available full months. If none have passed, use the current monthly equivalent of active commissions. For this calculation only, spread prepayments evenly over the months covered.`,
        },
        {
          key: 'effect',
          text: `The Company must email the Partner the calculation. The buyout takes effect only on full payment of a positive price. Earned commissions remain payable separately. If the agreement continues, referrals after payment qualify under clause §commissions${recruit ? ', including through previously recruited affiliates' : ''}.`,
        },
      ],
    },
    {
      key: 'confidential',
      title: 'Confidential information and customer data',
      clauses: [
        {
          key: 'secret',
          text: "Each party must keep the other's non-public information confidential, including product plans and customer data. It may use this only for this agreement and disclose it only as required by law or to those who need it and owe confidentiality duties. This excludes information already lawfully known, independently developed, lawfully obtained elsewhere or public without breach.",
        },
        {
          key: 'data',
          text: "The Partner must not use the Company's confidential information to develop competing products or solicit customers. No customer account access is granted. Migrations require customer permission. Each party must protect personal data and promptly report unauthorised disclosures affecting the other. Processing personal data for the other party requires separate written terms in advance.",
        },
      ],
    },
    {
      key: 'termination',
      title: 'Termination and existing referrals',
      clauses: [
        {
          key: 'notice',
          text: `Either party may terminate on ${terms.noticeDays} days' written notice. Either may terminate immediately by written notice if the other commits fraud, deliberate impersonation or a material breach that cannot be remedied, or fails to remedy a material breach within 10 days of written notice describing it. The Company may also terminate by written notice if the Partner misses the deadline in clause §suspend.`,
        },
        {
          key: 'after',
          text: `On termination the ${waiver ? 'fee waiver and ' : ''}brand licence end. The Partner must ${founding ? 'stop using the title and ' : ''}remove referral links, logos and claims of current affiliation from channels it controls. It must never imply that it represents the Company. Each party must return or delete confidential information except as needed for surviving obligations or required records.`,
        },
        {
          key: 'existing',
          text: `New referrals qualify until termination. Existing sign-ups, including trials that convert later, keep their rates subject to clause §buyout. Later sign-ups are excluded${recruit ? ' even through previously recruited affiliates' : ''}. Suspension or termination does not cancel valid commissions. Clauses §impersonation and §commissions to §general survive termination. Clause §secret applies while the information remains confidential.`,
        },
      ],
    },
    {
      key: 'liability',
      title: 'Liability and indemnity',
      clauses: [
        {
          key: 'indemnity',
          text: "Each party indemnifies the other against third-party claims to the extent caused by the indemnifying party's breach of this agreement or negligence in performing it. This covers reasonable defence costs, final judgments and agreed settlements. The party seeking reimbursement must promptly notify the other party, let it participate in the defence and obtain its written consent before settling. Consent must not be unreasonably withheld or delayed.",
        },
        {
          key: 'cap',
          text: `Each party has one liability cap for all claims under or relating to this agreement first made against it in a contract year, including claims under clause §indemnity. The cap is the greater of ${capital} and commissions earned in the 12 months before the first such claim against that party that year. Contract years run for 12 months from the last signature date and each anniversary.`,
        },
        {
          key: 'limits',
          text: `The cap does not reduce usage charges, commissions or the optional buyout price. Neither party limits its liability for fraud or fraudulent misrepresentation, for death or personal injury caused by negligence, or for any liability that cannot lawfully be limited.`,
        },
      ],
    },
    {
      key: 'general',
      title: 'General terms',
      clauses: [
        {
          key: 'notices',
          text: "Notices must be emailed to each party's contact address on record, or to a replacement notified in writing, and take effect on receipt. This agreement supersedes prior discussions on these referrals and prevails over conflicting programme terms. Changes require both parties' written agreement.",
        },
        {
          key: 'law',
          text: `The laws of ${sentence(input.law)} govern this agreement. The courts of ${sentence(input.law)} have exclusive jurisdiction. The parties sign electronically. Each signatory confirms authority to bind their company.`,
        },
      ],
    },
  ];

  const numbers = new Map<string, string>();
  sections.forEach((section, s) => {
    numbers.set(section.key, String(s + 1));
    section.clauses.forEach((clause, c) => numbers.set(clause.key, `${s + 1}.${c + 1}`));
  });
  const resolve = (text: string) => text.replace(/§([a-z]+)/g, (_, key: string) => numbers.get(key) ?? key);

  return [
    `${terms.planName} Agreement`,
    'The following parties enter into this agreement on the date of the last signature.',
    `${sentence(input.company)} (the “Company”).`,
    `${sentence(input.partner)} (the “Partner”).`,
    ...sections.flatMap((section, s) => [
      `${s + 1} ${section.title}`,
      ...section.clauses.map((clause, c) => `${s + 1}.${c + 1} ${resolve(clause.text)}`),
    ]),
  ].join('\n\n');
}
