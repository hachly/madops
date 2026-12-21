// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD};
use madops_base_core::collate::locale_compare;
use madops_base_shared::js::{nfc, nfkd, trim};

use super::{ImapError, Result, wire::Reply};

pub(super) fn quoted(value: &str) -> Result<String> {
    if value.contains(['\0', '\r', '\n']) {
        return Err(ImapError::new("InvalidStringValue", "Invalid IMAP string"));
    }
    Ok(format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\"")))
}

pub(super) fn mailbox(path: &str, utf8: bool) -> Result<String> {
    if utf8 {
        return quoted(path);
    }
    let mut line = String::new();
    let mut wide = Vec::new();
    let flush = |bytes: &mut Vec<u8>, line: &mut String| {
        if !bytes.is_empty() {
            line.push('&');
            line.push_str(&STANDARD_NO_PAD.encode(&*bytes).replace('/', ","));
            line.push('-');
            bytes.clear();
        }
    };
    for unit in path.encode_utf16() {
        if (32..=126).contains(&unit) {
            flush(&mut wide, &mut line);
            line.push(unit as u8 as char);
            if unit == b'&' as u16 {
                line.push('-');
            }
        } else {
            wide.extend_from_slice(&unit.to_be_bytes());
        }
    }
    flush(&mut wide, &mut line);
    quoted(&line)
}

fn decode(mut path: &str) -> Option<String> {
    let mut out = String::new();
    while let Some((plain, next)) = path.split_once('&') {
        out.push_str(plain);
        let (part, tail) = next.split_once('-')?;
        if part.is_empty() {
            out.push('&');
        } else {
            let bytes = STANDARD_NO_PAD.decode(part.replace(',', "/")).ok()?;
            if bytes.len() % 2 != 0 {
                return None;
            }
            let words: Vec<u16> = bytes.chunks_exact(2).map(|b| u16::from_be_bytes([b[0], b[1]])).collect();
            out.push_str(&String::from_utf16(&words).ok()?);
        }
        path = tail;
    }
    out.push_str(path);
    Some(out)
}

#[derive(Default)]
pub(super) struct Sent(Option<(u8, usize, String)>);

impl Sent {
    pub fn path(self) -> Option<String> {
        self.0.map(|(_, _, path)| path)
    }

    pub fn consider(&mut self, mut reply: Reply, utf8: bool, special_use: bool) {
        let mut fields = reply.fields().skip(3);
        let mut sent = false;
        let mut other = false;
        for flag in fields.by_ref() {
            match flag.to_ascii_uppercase().as_str() {
                ")" => break,
                "\\SENT" => sent = true,
                "\\NONEXISTENT" => return,
                "\\ALL" | "\\ARCHIVE" | "\\DRAFTS" | "\\FLAGGED" | "\\JUNK" | "\\TRASH" => other = true,
                _ => {}
            }
        }
        let (Some(delimiter), Some(value)) = (fields.next(), fields.next()) else {
            return;
        };
        let Some(path) = reply.data(&value).and_then(|data| String::from_utf8(data).ok()) else {
            return;
        };
        let path = if utf8 { path } else { decode(&path).unwrap_or(path) };
        let mut parts = path.rsplit(delimiter.as_str());
        let name = parts.next().unwrap_or_default();
        let depth = parts.count();
        let normalized = nfc(&nfkd(trim(&name.to_lowercase().replace(['\u{200e}', '\u{200f}'], ""))));
        let rank = if special_use && sent {
            0
        } else if special_use && other {
            return;
        } else if SENT_NAMES.contains(&normalized.as_str()) {
            1
        } else {
            let mut words = normalized
                .split(|c: char| c.is_whitespace() || "-_/.,()[]".contains(c))
                .filter(|s| !s.is_empty() && !GENERIC.contains(s));
            if words.next().is_some_and(|s| SENT_NAMES.contains(&s)) && words.next().is_none() {
                2
            } else {
                return;
            }
        };
        if self
            .0
            .as_ref()
            .is_none_or(|(r, d, p)| (rank, depth).cmp(&(*r, *d)).then_with(|| locale_compare(&path, p)).is_lt())
        {
            self.0 = Some((rank, depth, path));
        }
    }
}

const SENT_NAMES: &[&str] = &[
    "aika",
    "air a chur",
    "am post cuirte",
    "anfonwyd",
    "bidalia",
    "bidaliak",
    "bidalita",
    "bidalitakoak",
    "currieru mandatu",
    "danfonwyd",
    "dihantar",
    "e rometsweng",
    "e tindami",
    "elementos enviados",
    "elküldött",
    "elküldött elemek",
    "elküldött üzenetek",
    "elküldöttek",
    "enviadas",
    "enviados",
    "enviat",
    "enviats",
    "envoyés",
    "ethunyelweyo",
    "expediate",
    "ezipuru",
    "ferstjoerd",
    "gesendet",
    "gesendete",
    "gesendete elemente",
    "gestuur",
    "gönderilmiş",
    "gönderilmiş öğeler",
    "göndərilənlər",
    "hantar",
    "iberilen",
    "inviata",
    "inviate",
    "inviati",
    "išsiųsti",
    "išsiųsti laiškai",
    "išsiųstieji",
    "jo`natilgan xatlar",
    "jo‘natilgan",
    "kaset",
    "kuthunyelwe",
    "küldöttek",
    "lasa",
    "lähetetyt",
    "mesaje trimise",
    "messages envoyés",
    "naipadala",
    "nalefa",
    "napadala",
    "nosūtīts",
    "nosūtītās",
    "nosūtītās ziņas",
    "odeslaná pošta",
    "odeslané",
    "odoslaná",
    "odoslaná pošta",
    "odoslané",
    "padala",
    "poslana pošta",
    "poslane",
    "poslano",
    "poslané",
    "poslato",
    "posta inviata",
    "pósłane",
    "pósłany",
    "saadetud",
    "saadetud kirjad",
    "saadetud üksused",
    "senditujo",
    "sendt",
    "sendt post",
    "sendte",
    "sendte beskeder",
    "sent",
    "sent items",
    "sent messages",
    "seolta",
    "siūsti",
    "skickat",
    "sända poster",
    "sänt",
    "sūtīt",
    "terkirim",
    "thư đã gửi",
    "ti fi ranṣẹ",
    "titaq",
    "tramess",
    "trimis",
    "trimise",
    "ttwaznen",
    "të dërguar",
    "të dërguara",
    "unviaos",
    "unvios fechos",
    "verschéckt",
    "verzonden",
    "verzonden berichten",
    "vilivyotumwa",
    "wysłane",
    "éléments envoyés",
    "đã gửi",
    "şandî",
    "απεσταλμένα",
    "σταλθέντα",
    "адпраўлена",
    "жиберилген",
    "жіберілген",
    "жіберілген хаттар",
    "жіберілгендер",
    "изпратени",
    "изпратени писма",
    "илгээсэн",
    "ирсол шуд",
    "испратени",
    "испратено",
    "надіслані",
    "отправленные",
    "пасланыя",
    "послате",
    "послато",
    "пратени",
    "юборилган",
    "ուղարկուած",
    "ուղարկված",
    "נשלח",
    "נשלחו",
    "פריטים שנשלחו",
    "ئەۋەتىلگەن",
    "ارسال شده",
    "ارسالی",
    "البريد المرسل",
    "المرسل",
    "المرسلة",
    "المُرسَل",
    "بھیجا ہوا میل",
    "بھیجے گئے",
    "سوزمژہ",
    "لېږل شوي ليکونه",
    "لېګل شوی",
    "موارد ارسال شده",
    "مُرسَل",
    "نێردراو",
    "पठईएका मेलहरु",
    "पाठवलेले",
    "पाठविले",
    "पाठविलेले",
    "प्रेषित",
    "भेजा गया",
    "भेजे गए",
    "পাঠানো হয়েছে",
    "প্রেরিত",
    "প্রেরিত(পাঠানো মেইল)",
    "প্ৰেৰিত",
    "ਭੇਜੇ",
    "મોકલેલા",
    "મોકલેલ્યા",
    "ପଠାଗଲା",
    "அனுப்பிய அஞ்சல்",
    "அனுப்பியவை",
    "పంపించబడింది",
    "ಕಳುಹಿಸಲಾದ",
    "അയച്ചവ",
    "അയച്ചു",
    "යැවු පණිවුඩ",
    "යැවූ",
    "ที่ส่งแล้ว",
    "ส่ง",
    "ส่งแล้ว",
    "გაგზავნილი",
    "ዝተለኣኸ",
    "የተላኩ",
    "បាន​ផ្ញើ",
    "សំបុត្រដែលបានបញ្ជូន",
    "寄件備份",
    "已发信息",
    "已发送",
    "已发送消息",
    "已发送邮件",
    "送信済み",
    "送信済みアイテム",
    "送信済みトレイ",
    "送信済みメール",
    "발신 메시지",
    "보낸 편지함",
    "보냄",
];

const GENERIC: &[&str] = &[
    "e",
    "mail",
    "mails",
    "email",
    "emails",
    "message",
    "messages",
    "item",
    "items",
    "folder",
    "my",
    "objekt",
    "objekte",
    "objekten",
    "objekter",
    "elemente",
    "elementen",
    "elementer",
    "nachrichten",
    "berichten",
    "post",
    "poster",
    "viestit",
    "kirjad",
    "meldinger",
    "beskeder",
    "correo",
    "posta",
    "courrier",
    "elementos",
    "elementi",
    "éléments",
    "mensajes",
    "messaggi",
    "mensagens",
    "itens",
    "poczta",
    "pošta",
    "elementy",
    "wiadomości",
    "položky",
    "správy",
    "письма",
    "письмо",
    "элементы",
    "сообщения",
    "пошта",
    "öğeler",
    "mesajlar",
    "μηνύματα",
    "στοιχεία",
];
