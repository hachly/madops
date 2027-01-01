// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

export interface Entry {
  name: string;
  email: string;
  phone: string;
  message: string;
  page: string;
}

export type Checked =
  | { kind: "entry"; entry: Entry }
  | { kind: "spam" }
  | { kind: "refused"; field: "name" | "email" | "phone" | "message"; reason: string };

export const TRAP = "homepage";

const LONGEST = { name: 200, email: 254, phone: 40, message: 5000, page: 1000 };
const MOST_LINKS = 3;
const EMAIL = /^[^\s@<>()",;:\\[\]]+@(?:[^\s@.<>()",;:\\[\]]+\.)+[^\s@.<>()",;:\\[\]]{2,}$/;
const PHONE = /^[\d\s()+./x#-]+$/i;
const LINK = /https?:\/\/|www\.|\[url/gi;
const UNPRINTABLE = /(?![\t\n\r])\p{Cc}|[\u202a-\u202e\u2066-\u2069]/gu;

const oneLine = (text: string) => text.replace(/\s+/g, " ").trim();

function webPage(text: string): string {
  if (text === "" || text.length > LONGEST.page || !URL.canParse(text)) return "";
  const url = new URL(text);
  if (url.protocol !== "https:" && url.protocol !== "http:") return "";
  url.username = "";
  url.password = "";
  url.hash = "";
  return url.href;
}

export function checkEntry(fields: ReadonlyMap<string, string>, referer: string): Checked {
  const text = (name: string) => (fields.get(name) ?? "").replace(/\r\n?/g, "\n").replace(UNPRINTABLE, "").trim();
  if (text(TRAP) !== "") return { kind: "spam" };

  const name = oneLine(text("name"));
  const email = text("email");
  const phone = oneLine(text("phone"));
  const message = text("message");

  if (name.length > LONGEST.name) return { kind: "refused", field: "name", reason: "Please enter a shorter name." };
  if (name.search(LINK) !== -1) return { kind: "refused", field: "name", reason: "Please enter a name without a link." };
  if (email !== "" && (email.length > LONGEST.email || !EMAIL.test(email))) {
    return { kind: "refused", field: "email", reason: "Please check the email address." };
  }
  if (phone !== "" && (phone.length > LONGEST.phone || !PHONE.test(phone) || phone.replace(/\D/g, "").length < 5)) {
    return { kind: "refused", field: "phone", reason: "Please check the phone number." };
  }
  if (email === "" && phone === "") {
    return { kind: "refused", field: "email", reason: "Please enter an email address or a phone number." };
  }
  if (message.length > LONGEST.message) {
    return { kind: "refused", field: "message", reason: `Please keep the message under ${LONGEST.message} characters.` };
  }
  if ((message.match(LINK)?.length ?? 0) > MOST_LINKS) {
    return { kind: "refused", field: "message", reason: `Please put at most ${MOST_LINKS} links in the message.` };
  }
  return { kind: "entry", entry: { name, email, phone, message, page: webPage(text("page")) || webPage(referer) } };
}
