# madOps

Look up contacts and opportunities in [madOps](https://madops.ai), add notes, and create contacts and tasks, in any of the Sub-accounts your API key reaches.

## Set Up

1. **API Key**: in madOps, open **Settings, API keys** and choose **New key**. Under **Start from**, choose **Work with Contacts, Opportunities and Tasks**. Then also tick:
   - **Create** under **Notes**, for Add Note.
   - **View** under **Sub-accounts**, so Raycast can show each Sub-account's name.

   Copy the key when madOps shows it. It is shown only once.
2. **Default Sub-account ID** (optional): the part after `/s/` in the address when that Sub-account is open in madOps. If your key reaches some Sub-accounts but not the whole Account, enter all their IDs with commas between them.

The API key is kept in Raycast's preferences and is sent only to madOps.

If you host madOps yourself, change `ADDRESS` in `src/lib/api.ts` in your own copy to `https://api.` and your neutral domain (`MADOS_NEUTRAL_DOMAIN`), where every Brand's keys work.

## Several Sub-accounts

If your key reaches more than one Sub-account, choose it from the dropdown at the top right of a search, or in the first field of a form. Raycast remembers your last choice. The button that saves a form always names the Sub-account it saves in, such as **Create Contact in Acme Dental**.

## Good to Know

- **Create Contact** needs an email or a phone. If a contact already has it, only what was missing is added to that contact, and nothing is overwritten.
- If madOps doesn't answer in time, submit the form again as it is. Nothing is created twice.
- This extension never sends messages to your contacts.
