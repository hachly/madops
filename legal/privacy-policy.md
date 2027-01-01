# Privacy policy

Effective 28 November 2026. Updated 25 December 2026.

madOps™ (formerly madOS) is run by Hachly Limited.

## Google user data

**Limited Use.** madOps's use and transfer to any other app of information received from Google APIs will adhere to the [Google API Services User Data Policy](https://developers.google.com/terms/api-services-user-data-policy), including the Limited Use requirements. The use of raw or derived user data received from Google Workspace APIs will adhere to the Google User Data Policy, including the Limited Use requirements.

Hachly Limited operates madOps. This section explains what madOps does with data from your Google account when you connect it to a business's workspace in madOps. Each Google service is connected separately, by the person whose account it is, on Google's own screen:

- Gmail, in Settings › Email;
- Google Calendar and Google Meet together, in Calendars › Settings › Connections;
- Google Business Profile, in Settings › Social accounts (and Business Profile reviews in Settings › Review sites);
- YouTube, in Settings › Social accounts;
- Google Ads, in Marketing › Ad Manager › Settings.

For these Google connections you sign in on Google's own screen, and madOps never sees your Google password.

### What we access and why

**Your Google account.** We use your Google account's identifier and email address to link the right account to your workspace and to show which account is connected.

**Gmail.** madOps asks for two permissions: to read your email, and to send email for you. When you connect Gmail:

- madOps reads the messages in your Inbox and Sent mail from the last 30 days, then new messages as they arrive. Google tells madOps when there is new mail, and madOps also checks about every five minutes. It skips drafts, chats, spam and trash.
- For each message it reads the sender, recipients, date, subject, body and the identifiers that group a conversation. It also reads the authentication results Google records, which show whether the sender is genuine.
- Messages with the business's Contacts are added to that Contact's conversation in the business's madOps inbox, so the team can see and answer them. madOps does not copy attachments from synced mail.
- For messages with anyone who is not a Contact, madOps keeps only their identifiers, so it does not read them twice. It keeps none of their content.
- When you send an email from madOps (a reply in a conversation, or a new email to one of the business's Contacts), madOps sends it through your Gmail, so it comes from your address and appears in your Sent mail. madOps adds no open or click tracking to these emails.
- A mailbox is private when you connect it: only you, and assistants acting for you, can see its synced mail in madOps. You can choose to share it with the business's team. Then the team, and the business's AI agents and workflows, can see it according to their roles.

**Google Calendar.** madOps reads the list of your calendars, so you can choose which ones block your time and which one receives new appointments. It reads the times of events on the calendars you choose, from the day before to about four years ahead, so those times are not offered for booking.

- For busy events it stores only their times and identifiers, not their titles or details. When one of your appointments clashes with an event, madOps records that event's title in the clash notice, which only you (and an assistant acting for you) can see.
- When someone books, moves or cancels an appointment with you, madOps creates, updates or removes the matching event in the calendar you chose. The event holds the appointment's title (or just "Busy", if the business chose that), its time and its video link.
- madOps notices if you move or delete one of its events in Google Calendar, so the business can fix the appointment.

**Google Meet.** For a video appointment, madOps creates a Google Meet meeting and puts its link in the appointment and the calendar event. When the appointment is cancelled, madOps closes the meeting to anyone who was not invited. madOps reads and changes only meetings it created.

**Google Business Profile.** Where enabled and connected, madOps reads the business locations you manage and lets you choose which to connect. For each location it reads public details (name, address, categories, hours, phone number, website, description and photos), updates them when you ask, reads reviews, posts or removes replies written and sent by a person, and publishes or deletes scheduled updates.

**YouTube.** madOps uses YouTube API Services. When you connect a YouTube channel, madOps asks for two permissions: to see your YouTube account, and to upload videos. It reads your channel's name and its videos, with their titles, descriptions and view, like and comment counts, to show them with the business's posts and in its reports. When you publish a video post from madOps, madOps uploads the video to your channel with the title, description and privacy setting you chose. You can also work with YouTube from your own AI assistant through madOps's MCP server or API. The assistant signs in as you and acts on your behalf, with your permissions, on the channel you connected, and only when you ask it to. madOps's own AI never uploads without your approval. Please keep a person in the loop: you remain responsible for reviewing what is published, and you can delete a published video or disconnect YouTube at any time, in madOps or in your [Google Account connections](https://myaccount.google.com/connections). By connecting a channel you agree to the [YouTube Terms of Service](https://www.youtube.com/t/terms). Google's own use of your data is described in the [Google Privacy Policy](https://policies.google.com/privacy).

**Google Ads.** Where enabled and connected, madOps asks for two permissions: to manage your Google Ads accounts, and to send data to Google Ads through Google's Data Manager. madOps lists the ad accounts you can access and lets you choose which to connect. For each connected account it reads campaigns, ad groups, ads, keywords, budgets, bidding settings, audiences and conversion actions, their daily figures (impressions, clicks, cost and conversions) and when the account last changed, so the business sees its ads beside its Contacts and reports. When you ask, madOps creates, changes, pauses, resumes or removes campaigns, ad groups, ads and keywords in that account. When the business chooses, madOps sends to that account through Data Manager customer lists for audiences, made of SHA-256 hashes of the chosen Contacts' email addresses and phone numbers, and conversions (such as a new lead, a booking, a won deal or a payment) with the ad click identifier, value and currency. These come from the business's own records, not from your Google account.

### How we use Google user data

We use Google user data only to provide and improve the features you connect, as described above, in the business's workspace. We do not use it to advertise to anyone, other than running a business's own Google Ads campaigns at its request, and we do not sell it. We do not create aggregated or anonymised data sets from Google user data, and we do not use it, raw or aggregated, for any purpose other than those features.

**AI features.** If the business uses madOps's AI features, the text of a conversation, including email synced from Gmail, can be sent to an AI model to produce what the person or the business asked for (a draft reply or summary, an answer from the in-app assistant, a reply from a Live AI agent set up to answer email, or a workflow AI step). Google review text can be used to draft a reply, which a person then sends. Calendar event details are not sent to AI models (AI booking tools see only free times, except when you ask the in-app assistant about your own calendar clashes).

We do not use Google user data, or data derived from it, to develop, improve or train generalised or non-personalised AI or machine learning models. We do not allow any AI provider we use to train on it.

### Sharing, security, retention and deletion

We do not sell Google user data or transfer it to advertising platforms, data brokers or information resellers. We share it only with the service providers that run madOps for us (Google Cloud and Google Gemini, section 6), with apps or AI assistants you or your business connect yourselves through madOps's API or MCP, which act on your behalf with your permissions (following the mailbox visibility rules above), when the law or security requires it, or in a merger or sale only after asking for your explicit consent. People at Hachly Limited do not read Google user data except with the business's time-limited approval (recorded in the Activity log), for security, or where the law requires it.

Connection credentials are encrypted with per-Account keys protected by Google Cloud KMS, access tokens are held in memory only, and synced records are stored on Google Cloud in the United States with encrypted connections and database-enforced tenant separation.

You can disconnect Gmail, Calendar, Meet, YouTube, Business Profile or Google Ads in madOps settings, or remove madOps's access at any time in your [Google Account connections](https://myaccount.google.com/connections). When disconnecting Gmail in madOps, syncing stops immediately, tokens are deleted and access is revoked (unless your Calendar connection still uses the same grant), and you choose whether synced Contact messages stay in Conversations (visible to the team by role) or are deleted; identifiers of non-Contact mail are deleted, while emails originally sent from madOps remain as the business's record. Synced messages stay until deleted, removed by the business's retention setting (90, 180, 365 or 730 days, or kept by default), or purged 90 days after a workspace is deleted (backup copies expire within 90 days). YouTube data is refreshed each time madOps reads your channel. madOps deletes YouTube data it has not refreshed for 30 days, so after you remove its access in Google it is gone within 30 days, and deletes it at once when you disconnect the channel in madOps. It keeps only the videos' identifiers (and any notes or tags the business added in madOps), so a later connection links them again and a video published from madOps can still be removed. You can remove madOps's access to YouTube at any time on [Google's security settings page](https://security.google.com/settings/security/permissions). For questions or deletion requests, see [data deletion](https://madops.ai/data-deletion) or write to privacy@madops.ai. If a business controls the record, we pass your request to that business and help it act.

## Privacy notice for Meta connections in madOps

Hachly Limited operates madOps. This notice applies when a business connects its WhatsApp number, Facebook Page, Instagram account or Meta ad account to its workspace in madOps. Each one is connected separately, through Meta's own sign-in, and the business chooses which assets to share.

### WhatsApp
madOps receives the messages people send to the connected number, with their phone number, WhatsApp profile name and any files they send, and the delivery and read status of messages the business sends. It sends the messages and templates the business writes, and submits the business's templates to Meta for review. If the number stays on the WhatsApp Business app, madOps also receives the messages the business sends from the app and, once, the contacts and recent chat history the business chooses to share as it connects.

### Facebook Pages and Messenger
madOps receives the messages people send to the connected Page, with their name and profile picture, and the comments on the Page's posts. It sends the replies the business writes, can hide or answer comments when the business asks, and publishes and reads the engagement of the posts the business schedules.

### Instagram
madOps receives the direct messages people send to the connected account, with their username, name and profile picture, and the comments on its posts. It sends the replies the business writes, can hide or answer comments, and publishes and reads the engagement of the posts the business schedules.

### Meta ads
madOps reads the connected ad accounts, campaigns, ads and their results, and the leads people submit through the business's lead forms. It creates and changes campaigns, ad sets and ads when the business asks. If the business turns on conversion reporting, madOps sends Meta hashed contact details of the people involved, never in readable form.

### Storage, sharing and your choices
We store access tokens encrypted and store messages, contacts and results in our hosted service on Google Cloud. We use data from Meta only to provide the features the business connects. We do not sell it, use it for our own advertising, or use it to train general-purpose AI models. If the business turns on AI features, message content is processed by the AI model providers listed in section 6 to produce the replies and summaries the business asks for.

A business can disconnect any WhatsApp number, Page, Instagram account or ad account in madOps settings, and can delete conversations and contacts at any time. People who messaged a business can ask that business to delete their data. To have madOps delete data it received from Meta, see [data deletion](https://madops.ai/data-deletion) or contact privacy@madops.ai. If a business controls the record, we will direct the request to that business.

## Privacy notice for connected work apps in madOps

Hachly Limited operates madOps. This notice applies when a business connects a work app its team uses, such as Slack, to its workspace in madOps.

**The business decides, and we act for it.** The business chooses whether to connect an app, which places in it madOps may use (such as channels), and what its workflows do with what arrives. For that data the business is the controller and we are its processor, under our [data processing agreement](data-processing-agreement.md). The business is responsible for having the right to connect the app and for telling the people who use it.

### What we handle, and why
What we receive depends on the app, the permissions shown on its own approval screen, and what the business sets up. It can include:
- **To set up and run the connection:** the name and identifier of the app's workspace, the names and identifiers of places in it the business can choose from (such as public channels), access tokens, and which User connected it.
- **To start the business's workflows:** events from the app, such as a message's text, its sender's identifier, where it was posted and when. An app may send us more than the business chose, for example messages from other public channels madOps has joined. Workflows do not start from those.
- **To do what a workflow or a User asks:** what the business tells madOps to post or create in the app, which may include details from its records, and a link to the result.
- **To show the business what became of it:** later changes to something it connected to a record, such as the status of an issue made from a support ticket.

One workspace of an app can be connected to several businesses in madOps. Each one's workflows use only the places it chose.

### Use and sharing
We use this data to provide, secure, support and repair the features the business connects, and where the law requires it. We do not sell it, use it for advertising, or use it to train general-purpose AI models. If a workflow has an AI step, the text given to that step is processed by the AI model providers listed in section 6. We may also share data as section 5 describes.

What madOps posts or creates in an app is then held by that app. The app is not our sub-processor. Its provider handles data under its own terms and privacy policy, and we do not control what it does.

### Storage and deletion
We store access tokens encrypted, and the rest in our hosted service on Google Cloud. We take the measures in section 10, but no system is perfectly secure.

We keep events as they arrived for up to 30 days, or longer if we need them to investigate an incident. What a workflow took from an event stays in its history, and in anything it saved, until the business's retention setting or the business deletes it. Backup copies expire within a further 90 days.

A business can disconnect an app in madOps settings at any time. We then delete its token from our live systems and, where the app allows it and no other connected business uses the same workspace, ask the app to end our access. Where the access belongs to the person who approved it, as with Asana and Basecamp, we instead keep it for as long as another connection that person approved still uses it. An administrator of the app's workspace can also remove madOps there. Disconnecting does not delete what was already posted to the app or saved in madOps.

To ask for a copy of your data or have it deleted, contact the business that connected the app first. You can also see [data deletion](https://madops.ai/data-deletion) or write to privacy@madops.ai. Where the business controls the data, we will pass your request on to it.

## General privacy policy

This policy explains how Hachly Limited handles personal data for madOps, the hosted service at madops.ai, and for our website. It is written to be read in a few minutes. If anything is unclear, write to us (section 13).

## 1. Who we are

madOps is run by Hachly Limited, a company registered in England and Wales.

- Company number: 15234648.
- Registered office: 124 City Road, London, England, EC1V 2NX.
- UK Information Commissioner's Office (ICO) registration: ZB751885.
- Privacy contact: privacy@madops.ai.

In this policy, "we" and "us" mean Hachly Limited. "You" means the person reading it.

## 2. Two roles: when this policy applies

We handle personal data in two different roles. Which one applies decides who you should talk to.

**We decide (we are the controller)** for:

- the details of the businesses that open an Account with us, and of their Users;
- billing, Wallet and payment records;
- records of how our service is set up, used and performing;
- security, fraud and abuse records;
- people who visit our website, contact us, or sign up for news from us.

This policy covers all of that.

**A business decides (we act for them)** for everything a business puts in or collects through madOps. That includes its Sub-accounts, its Contacts, its conversations, calls and recordings, its forms and bookings, its Client portal and its Members. Many of our customers are agencies who run Sub-accounts for their own clients. In that case the client usually decides, the agency acts for the client, and we act for the agency.

When we act for a business, that business's own privacy notice applies, not this one. Our duties to them are in our data processing agreement. If you are a Contact or a Member, see section 11.

**Self-hosted installs** are outside this policy. madOps is open-source software. Anyone can run their own copy, and whoever runs it is responsible for the personal data in it. The self-hosted software is not designed to send personal data to us.

## 3. What we collect

**When you open an Account or are added as a User:**

- your name, work email, phone number, job title and the business you work for;
- your sign-in details: a password (stored only as a hash), passkeys and second-factor settings;
- your Role, your settings and your language.

**When you pay or use the Wallet:**

- the Plan you chose, invoices, Wallet top-ups, Reservations and usage charges;
- your billing address and tax number;
- payment details. Stripe takes card details directly. We never see or store full card numbers.

**When you register a sending business** (needed to send texts and make calls):

- the business's legal name, company number or tax number, country, postal address and website;
- the name, email and phone number of the person responsible for it.

Carriers and our telecom providers require this. We pass it to them to register your numbers and sending.

**When you use the service:**

- your device and browser, your IP address, the pages and tools you use, and when;
- records of what you changed, kept in the Activity log;
- counts of what you used (texts, emails, minutes, AI), for billing;
- signals that help us spot fraud and spam, such as bounce and complaint rates and unusual spending.

**Product and website analytics.** We collect information about how people use our website and the app, to run, secure and improve them and to measure our marketing. This may include:

- the pages and screens you open, what you click and do there, and when;
- the address of each page, including any campaign details in it, and the site or ad that brought you to us;
- your browser, operating system, device, screen size and language;
- your IP address, and your approximate location worked out from it;
- identifiers that let us recognise a visit, a browser or a signed-in User.

We may collect this ourselves or through providers that work for us, using cookies or similar technologies as our [cookie notice](cookie-notice.md) explains.

**Setup, usage and support.** We collect information about how each Account and its Sub-accounts are set up and used, to run, secure and improve the service and to help our customers. This may include:

- sign-up details, such as your name, email address, country, sign-in method and how you found us. If you start signing up and do not finish, this includes the step you reached and, once you have confirmed it, your email address;
- Users, their Roles and when they last signed in;
- the status of setup steps and connected services, with dates;
- activity and usage, by feature or area;
- errors and failures, such as an action or message that failed, and the reason;
- Plan, trial, payment, Wallet, cancellation and partner referral details, and changes to them.

Our team, and the providers and tools that work for us, including AI assistants, may use this information to run the service and to offer help by email or in the app. It does not include the content of Contacts, messages, calls or files. Our team can see that only as our [data processing agreement](data-processing-agreement.md) allows.

**When you contact us or visit our website:**

- what you tell us, such as support requests and sales enquiries;
- technical data about your visit, and how you use our website (see product and website analytics above).

We do not ask for special category data, such as health or religion, about you as a User.

## 4. Why we use it, and our legal basis

UK and EU data protection law requires a legal basis for each use. Ours are:

| What we do | Legal basis |
|---|---|
| Create and run your Account, sign you in, provide the features you use | Contract with you (or with the business you work for, where our legitimate interest is to serve that business) |
| Bill Plans and usage, run the Wallet, issue invoices and receipts | Contract |
| Keep tax and accounting records | Legal obligation |
| Register sending businesses and numbers with carriers | Contract, and the carriers' legal duties |
| Keep the service secure, detect fraud, spam and abuse, and enforce our terms | Legitimate interests: protecting our customers, the people they message and our service |
| Answer support requests and sales enquiries | Contract, or legitimate interests where there is no contract yet |
| Help each Account get set up and use the service, and offer help when it is stuck (see "Setup, usage and support" in section 3) | Legitimate interests: helping our customers get what they pay for |
| Send service messages (security alerts, billing notices, changes to terms) | Contract and legitimate interests |
| Send product news and offers | Legitimate interests for business contacts who are customers, with an unsubscribe link in every email. Consent where the law requires it. |
| Understand how our website and the service are used, improve them and measure our marketing, including product and website analytics (section 3) | Legitimate interests. Consent where the law requires it. |
| Answer lawful requests from courts, regulators and police | Legal obligation |
| Set cookies that are not strictly necessary | Consent |

You can object to any use based on legitimate interests (section 9).

**Automated checks.** We use automated checks to catch fraud and spam, such as stolen cards and sudden bursts of complaints. A check can pause sending or ask for more verification. If one affects you, you can ask a person to review it and explain the outcome.

**We do not sell personal data.** We do not use the calls, messages or Contacts that businesses keep in madOps for our own purposes, and we do not use them to train AI models. Mobile phone numbers, text messaging originator opt-in data and SMS consent are never shared with or sold to third parties or affiliates for marketing or promotional purposes, excluding the telecom carriers, aggregators and providers needed to deliver the messaging service.

## 5. Who we share it with

We share personal data only as this section says.

- **Our service providers,** described in section 6. They act on our instructions under written contracts.
- **Carriers and email providers** that carry your messages and calls. Mobile carriers and telecom regulators set their own rules, and carriers act on their own account under telecom law.
- **The business you work for.** If you are a User in an Account, its Owners and admins can see your profile and what you did in the Activity log.
- **Agencies.** If you use madOps under an agency's Brand, that agency can see your User details and activity in the Sub-accounts it runs.
- **Advisers** such as accountants and auditors, under a duty of confidence.
- **Authorities,** when the law requires it. We check each request, and disclose only what the request lawfully requires.
- **A buyer or successor,** if our business or its assets are sold or merged. This policy would still protect your data, and we would tell you first.

## 6. Sub-processors

These providers help us run madOps. For data a business keeps in madOps, they are our sub-processors under our [data processing agreement](data-processing-agreement.md). This list is the one that agreement refers to.

| Provider | What it does for us | Where |
|---|---|---|
| Google Cloud | Hosts the service: servers, databases, file storage, backups, logs and monitoring. Also runs our managed AI (Gemini). | United States, with a second US region for recovery |
| Cloudflare | Delivers our website and customer domains, manages DNS and certificates, and protects against attacks and bots | Global network |
| Twilio | Sends and receives texts, places and receives phone calls, provides phone numbers, and registers senders with carriers | United States, and the countries a message or call reaches |
| Amazon Web Services (Amazon SES) | Sends email, and receives replies on our reply domains | United States |
| Stripe | Takes payment for Plans and Wallet top-ups, and checks payments for fraud | United States and other countries where Stripe operates |
| AI model providers | Run AI features through our model gateway. Google's Gemini by default. A business can pick others for its AI agent, such as Deepgram, ElevenLabs, Fish Audio, Phonic, OpenAI and Meta, and only then do they receive its data. Optional web search grounding is off by default; when a business turns it on for an agent, Google logs the derived search queries and supplied context for up to three days for debugging, without associating them with a customer or end user ([Google's retention details](https://cloud.google.com/vertex-ai/generative-ai/docs/vertex-ai-zero-data-retention)). | As for each provider |

Some services are not on this list because we run them ourselves inside our Google Cloud project: sign-in (Zitadel), real-time voice routing for AI calls (LiveKit) and our own analytics (Umami).

**Our website and our own email.** These providers handle only data we control, never the data a business keeps in madOps. Vercel hosts our website, madops.ai, and stores waitlist sign-ups (United States). Resend emails us each waitlist sign-up (United States). Cloudflare Email Routing and Google Workspace handle our own business email, including the addresses on this page (global / United States). We may use other providers for data we control, such as tools for customer support, email, analytics and running our business.

**Services a business connects itself are not our sub-processors.** These include its own provider keys (for example its own Twilio or email account), its own payment accounts (for example its own Stripe account), Channels such as WhatsApp or a connected mailbox, Apps and outside AI tools. Those services act under the business's own agreement with them.

**Changes.** We may add or replace sub-processors. This page has the current list, and our data processing agreement explains how to object.

## 7. Where your data is stored, and international transfers

At launch, madOps stores data in one region: the United States, on Google Cloud. A copy is kept in a second US region for recovery. An EU region may follow later.

So personal data moves from the UK and the EU to the United States. Some providers also handle data in other countries. We protect these transfers with one of the following:

- a finding by the UK or EU that the country protects data adequately, including the UK-US data bridge and the EU-US Data Privacy Framework, where the provider is certified;
- the EU standard contractual clauses, with the UK addendum for UK data, or the UK international data transfer agreement;
- our own check that the provider's protections work in practice.

Ask us for a copy of the safeguards that apply (section 13).

## 8. How long we keep it

We keep personal data only as long as we need it.

| Data | How long |
|---|---|
| Account and User details | While the Account is open. After it closes, 30 days in case it is reopened, then deleted. Backup copies expire within a further 90 days. |
| Invoices, Wallet and payment records | 6 years from the end of the financial year they relate to, as UK tax law requires |
| Sending business and registration details | While the registration is active, then 6 years |
| Activity log and security records | Activity log up to 730 days (365 days by default, configurable by the Account); security records up to 13 months |
| Raw request logs | Up to 30 days, unless we need them to investigate an incident |
| Unfinished sign-ups, and records of failed actions | Up to 3 months. Backup copies expire within a further 90 days. |
| Product and website analytics | Up to 13 months. Backup copies expire within a further 90 days. |
| Support conversations | 3 years after the request is closed |
| Sales enquiries from people who did not become customers | 2 years after our last contact |
| Marketing preferences | Until you unsubscribe. We then keep a short note of the opt-out, so we never email you again. |

We may keep data longer when the law requires it, or to deal with a legal claim. Data that no longer identifies anyone can be kept as counts and trends.

## 9. Your rights

Under UK and EU law you have the right to:

- get a copy of your personal data;
- have wrong data corrected;
- have your data deleted, where we have no good reason to keep it;
- limit how we use it while a question is sorted out;
- receive data you gave us in a common format, or have it sent to someone else;
- object to uses based on our legitimate interests, and to direct marketing at any time;
- withdraw consent at any time, without affecting what happened before;
- ask a person to review an automated decision that affects you.

To use a right, write to privacy@madops.ai. We may ask you to prove who you are. We answer within one month. If a request is complex, we may take up to two more months, and we will tell you why. We do not charge, unless a request is plainly unfounded or excessive.

Most User data can also be seen, changed and exported in the app.

You can complain to the UK Information Commissioner's Office (ico.org.uk) or to the data protection authority where you live or work in the EU. We would like the chance to fix the problem first.

**US state privacy rights.** If you live in California, Colorado, Connecticut, Texas, Virginia or another US state with a consumer privacy law, you may have the right to know what personal information we hold about you, to access, correct or delete it, to appeal a refusal, and not to be discriminated against for exercising these rights. We do not "sell" personal information or "share" it for cross-context behavioural advertising, and we do not share mobile opt-in data or SMS consent with third parties for marketing. Write to privacy@madops.ai to make a request or appeal.

If you live somewhere else, you may have similar rights under local law. Write to us and we will help.

## 10. Security

We protect personal data with technical and organisational measures that fit the risk. Data is encrypted in transit and at rest. Each Account's stored secrets are encrypted under its own key. Customers' data is kept apart by rules the database itself enforces. Our staff's access is limited to what their work needs. Our data processing agreement summarises our measures.

No system is perfectly secure. If a breach puts your rights at risk, we will tell you and the regulator as the law requires. To report a security problem, write to security@madops.ai.

## 11. If you are a Contact or a Member

If a business messaged you, booked you, or holds your details in madOps, **that business decides how your data is used.** We store and process it for them. Please send requests about your data to that business. If you write to us instead, we will pass your request to the business and tell you we did.

- **To stop texts,** reply STOP to the message. To stop emails, use the unsubscribe link in the email.
- **If you are a Member of a Client portal,** you can delete your portal account in the portal. That removes your sign-in, your access, your portal profile and your community posts at once. It also asks the business to erase the rest of your data. The business decides on that request and must answer within the time the law allows.
- **After an erasure,** we keep only a minimal record that your number or address opted out, so that you are not messaged again, and any financial records the law requires.

## 12. Children

madOps is a service for businesses. It is not meant for anyone under 18, and we do not knowingly collect children's data as a controller.

## 13. Contact and changes

Write to privacy@madops.ai, or by post to Hachly Limited at the registered office in section 1.

We may update this policy from time to time. The latest version is always on this page, with the date it was last updated. Where the law requires it, we will also let you know in another way.
