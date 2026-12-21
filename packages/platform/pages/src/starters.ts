// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { FORMAT_VERSION, type Component, type Document, type Kind } from './format.ts';

export interface Starter {
  id: string;
  name: string;
  kind: Kind;
  document: Document;
  description?: string;
  subject?: string;
}

const c = (type: string, props: Record<string, unknown> = {}, children?: Component[]): Component => (children === undefined ? { type, props } : { type, props, children });
const doc = (kind: Kind, body: Component[]): Document => ({ format: FORMAT_VERSION, kind, body });

function sale(title: string, dates: string, closing: string): Component[] {
  return [
    c('page-header', {}, [c('columns', {}, [c('column', {}, [c('heading', { text: `{{sub_account.name|${title}}}`, level: 2 })]), c('column', {}, [c('text', { text: `${title} {{data.number|}}`, align: 'right' })])])]),
    c('page-footer', {}, [c('page-number', { align: 'center' })]),
    c('heading', { text: `${title} {{data.number|}}` }),
    c('text', { text: dates }),
    c('text', { text: 'For: {{contact.full_name|}}' }),
    c('line-items'),
    c('totals'),
    c('text', { text: closing }),
  ];
}

const logo = () => c('logo', { align: 'center' });
const heading = (text: string, level = 1) => c('heading', { text, level });
const words = (text: string) => c('text', { text, marks: true });
const button = (text: string, href: string) => c('button', { text, href, align: 'center' });
const footer = () => c('footer', { text: '{{business.name|}}\nYou are getting this email because you are a customer of ours.', marks: true });
const divider = () => c('divider');

const READY_EMAILS: readonly Starter[] = [
  {
    id: 'newsletter',
    name: 'Monthly newsletter',
    description: 'A few pieces of news, two side by side, and a way to book.',
    subject: 'What is new at {{business.name|our place}} this month',
    kind: 'email',
    document: doc('email', [
      logo(),
      heading('This month at {{business.name|our place}}'),
      words('Hi {{contact.first_name|there}},\n\nHere is a short round-up of what we have been working on, and what is coming up next.'),
      divider(),
      c('columns', {}, [
        c('column', {}, [heading('New this month', 2), words('We have added **evening appointments** on Thursdays until 8pm, so you can come by after work.')]),
        c('column', {}, [heading('Coming up', 2), words('Our open day is on the last Saturday of the month. Drop in for a chat and a coffee.')]),
      ]),
      divider(),
      heading('A tip from the team', 2),
      words('Small habits add up. Book your next visit before you leave, and we will send you a reminder the day before.'),
      button('Book your next visit', 'https://example.com/book'),
      c('social', { links: [] }),
      footer(),
    ]),
  },
  {
    id: 'promotion',
    name: 'Seasonal offer',
    description: 'One offer up front, the products it covers, and a clear end date.',
    subject: '{{contact.first_name|Hi}}, 20% off until Sunday',
    kind: 'email',
    document: doc('email', [
      logo(),
      heading('20% off, this week only'),
      words('Hi {{contact.first_name|there}},\n\nTo thank you for being a customer, everything below is **20% off until Sunday at midnight**. No code needed: the price you see at the till is the price you pay.'),
      c('products', { items: [], columns: '2', button: 'Shop now' }),
      button('See the whole range', 'https://example.com/offers'),
      words('*The offer ends on Sunday at midnight and cannot be combined with other offers.*'),
      footer(),
    ]),
  },
  {
    id: 'welcome',
    name: 'Welcome',
    description: 'A warm hello for someone who just joined, with what happens next.',
    subject: 'Welcome to {{business.name|the family}}, {{contact.first_name|friend}}',
    kind: 'email',
    document: doc('email', [
      logo(),
      heading('Welcome, {{contact.first_name|friend}}'),
      words('Thanks for joining us. We are a small team and we read every reply, so if you have a question, just answer this email.'),
      heading('What happens next', 2),
      words('1. We will send you a short note when there is news worth your time.\n2. You can book a visit online whenever suits you.\n3. Call us on {{business.phone|our usual number}} if you would rather talk.'),
      button('Book your first visit', 'https://example.com/book'),
      c('faq', {
        items: [
          { question: 'How often will you email me?', answer: 'About once a month, and never more than twice.' },
          { question: 'Can I change what I get?', answer: 'Yes. Every email has a link at the bottom to choose what you hear about, or to stop.' },
        ],
      }),
      footer(),
    ]),
  },
  {
    id: 'appointment-reminder',
    name: 'Appointment reminder',
    description: 'A friendly reminder the day before, with a way to change the time.',
    subject: 'See you tomorrow, {{contact.first_name|there}}',
    kind: 'email',
    document: doc('email', [
      logo(),
      heading('A reminder about your appointment'),
      words('Hi {{contact.first_name|there}},\n\nThis is a quick reminder that you have an appointment with us **tomorrow**. Please arrive five minutes early so we can start on time.'),
      button('Change or cancel', 'https://example.com/book'),
      words('If you need to talk to us, call {{business.phone|the front desk}}. We look forward to seeing you.'),
      footer(),
    ]),
  },
  {
    id: 'review-request',
    name: 'Review request',
    description: 'Ask a happy customer for a review in one tap.',
    subject: 'How did we do, {{contact.first_name|there}}?',
    kind: 'email',
    document: doc('email', [
      logo(),
      heading('Thank you for visiting'),
      words('Hi {{contact.first_name|there}},\n\nWe hope everything went well. Reviews help other people find a business they can trust, and it only takes a minute.'),
      c('review', { text: 'How would you rate your visit?', button: 'Leave a review', href: 'https://example.com/review', stars: true, align: 'center' }),
      words('Something not right? Just reply to this email and we will make it right.'),
      footer(),
    ]),
  },
  {
    id: 'reactivation',
    name: 'We miss you',
    description: 'Bring back a customer who has not visited in a while.',
    subject: 'It has been a while, {{contact.first_name|friend}}',
    kind: 'email',
    document: doc('email', [
      logo(),
      heading('We miss you, {{contact.first_name|friend}}'),
      words('It has been a while since your last visit, and a lot has changed. We would love to see you again.\n\nBook in the next two weeks and **your next visit is on us at 15% off**.'),
      button('Book a visit', 'https://example.com/book'),
      words('Not interested any more? You can choose what you hear from us using the link below.'),
      footer(),
    ]),
  },
  {
    id: 'holiday',
    name: 'Holiday greetings',
    description: 'Seasonal greetings with your opening hours over the holidays.',
    subject: 'Happy holidays from all of us at {{business.name|our team}}',
    kind: 'email',
    document: doc('email', [
      logo(),
      heading('Happy holidays'),
      words('Hi {{contact.first_name|there}},\n\nThank you for a wonderful year. From all of us at {{business.name|our team}}, we wish you and yours a restful break.'),
      heading('Our holiday hours', 2),
      words('- Christmas Eve: open until 1pm\n- Christmas Day and Boxing Day: closed\n- New Year\'s Day: closed\n- From 2 January: our usual hours'),
      button('Book for the new year', 'https://example.com/book'),
      footer(),
    ]),
  },
];


export const STARTERS: readonly Starter[] = [
  {
    id: 'invoice',
    name: 'Invoice',
    kind: 'print',
    document: doc('print', sale('Invoice', 'Issued {{data.issuedOn|}}. Due {{data.dueOn|}}. {{data.status|}}', '{{data.note|Thank you for your business.}}')),
  },
  {
    id: 'estimate',
    name: 'Estimate',
    kind: 'print',
    document: doc('print', [...sale('Estimate', 'Issued {{data.issuedOn|}}. Valid until {{data.expiresOn|}}.', '{{data.note|We look forward to working with you.}}'), c('signature', { signer: 'Customer' }), c('signed-date', { signer: 'Customer' })]),
  },
  {
    id: 'receipt',
    name: 'Receipt',
    kind: 'print',
    document: doc('print', sale('Receipt', 'Paid {{data.paidOn|}}. {{data.method|}}', '{{data.note|Thank you for your payment.}}')),
  },
  {
    id: 'receipt-email',
    name: 'Receipt email',
    kind: 'email',
    document: doc('email', [
      c('heading', { text: 'Thanks for your payment' }),
      c('text', { text: 'Hi {{contact.first_name|there}}, we received {{data.amount|your payment}}. Your receipt is ready.' }),
      c('button', { text: 'View your receipt', href: '{{data.url|https://example.com}}' }),
      c('footer', { text: '{{sub_account.name|}}' }),
    ]),
  },
  {
    id: 'notification-email',
    name: 'Notification email',
    kind: 'email',
    document: doc('email', [
      c('heading', { text: '{{data.title|You have an update}}' }),
      c('text', { text: '{{data.message|Something changed that you asked to hear about.}}' }),
      c('button', { text: '{{data.action|Open it}}', href: '{{data.url|https://example.com}}' }),
      c('footer', { text: '{{sub_account.name|}}' }),
    ]),
  },
  {
    id: 'blank-page',
    name: 'Blank page',
    kind: 'web',
    document: doc('web', [c('section', {}, [c('heading', { text: 'Welcome to {{sub_account.name|our site}}' }), c('text', { text: 'Tell your visitors what you do.' })])]),
  },
  ...READY_EMAILS,
];
