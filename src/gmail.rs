//! Gmail: buscar, leer mensajes e hilos, crear borradores. No hay envío.

use crate::google::{truncate, Account, Hub, Query};
use anyhow::{bail, Context, Result};
use base64::alphabet;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig, STANDARD};
use base64::engine::DecodePaddingMode;
use base64::Engine;
use futures::future::join_all;
use serde_json::{json, Value};

const B64URL: GeneralPurpose = GeneralPurpose::new(
    &alphabet::URL_SAFE,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

fn header<'a>(payload: &'a Value, name: &str) -> Option<&'a str> {
    payload["headers"]
        .as_array()?
        .iter()
        .find(|h| {
            h["name"]
                .as_str()
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
        })
        .and_then(|h| h["value"].as_str())
}

fn summarize(msg: &Value) -> Value {
    let p = &msg["payload"];
    let labels: Vec<&str> = msg["labelIds"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    json!({
        "id": msg["id"],
        "thread_id": msg["threadId"],
        "date": header(p, "Date"),
        "from": header(p, "From"),
        "to": header(p, "To"),
        "subject": header(p, "Subject"),
        "snippet": msg["snippet"],
        "unread": labels.contains(&"UNREAD"),
        "labels": labels,
    })
}

pub async fn search(hub: &Hub, acc: &Account, query: &str, max: u32) -> Result<Value> {
    let base = &hub.urls.gmail;
    let mut q: Query = vec![("maxResults", max.to_string())];
    if !query.is_empty() {
        q.push(("q", query.to_string()));
    }
    let list = hub.get_json(acc, &format!("{base}/messages"), &q).await?;
    let ids: Vec<String> = list["messages"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|m| m["id"].as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();

    let meta_q: Query = vec![
        ("format", "metadata".into()),
        ("metadataHeaders", "From".into()),
        ("metadataHeaders", "To".into()),
        ("metadataHeaders", "Subject".into()),
        ("metadataHeaders", "Date".into()),
    ];
    let urls: Vec<String> = ids
        .iter()
        .map(|id| format!("{base}/messages/{id}"))
        .collect();
    let msgs = join_all(urls.iter().map(|u| hub.get_json(acc, u, &meta_q))).await;
    let mut out = Vec::with_capacity(msgs.len());
    for m in msgs {
        match m {
            Ok(v) => out.push(summarize(&v)),
            Err(e) => out.push(json!({ "error": format!("{e:#}") })),
        }
    }
    Ok(json!({
        "messages": out,
        "result_size_estimate": list["resultSizeEstimate"],
        "has_more": list["nextPageToken"].is_string(),
    }))
}

/// Extrae el cuerpo de texto (prefiere text/plain) y la lista de adjuntos.
fn extract(
    payload: &Value,
    plain: &mut Vec<String>,
    html: &mut Vec<String>,
    attachments: &mut Vec<Value>,
) {
    let mime = payload["mimeType"].as_str().unwrap_or("");
    let filename = payload["filename"].as_str().unwrap_or("");
    let body = &payload["body"];
    if !filename.is_empty() {
        attachments.push(json!({
            "filename": filename,
            "mime_type": mime,
            "size": body["size"],
            "attachment_id": body["attachmentId"],
        }));
    } else if let Some(data) = body["data"].as_str() {
        if let Ok(bytes) = B64URL.decode(data) {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            match mime {
                "text/plain" => plain.push(text),
                "text/html" => html.push(text),
                _ => {}
            }
        }
    }
    if let Some(parts) = payload["parts"].as_array() {
        for p in parts {
            extract(p, plain, html, attachments);
        }
    }
}

/// Conversión muy simple de HTML a texto (sin dependencias).
pub fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut in_tag = false;
    let mut tag = String::new();
    let mut skip = false;
    for c in html.chars() {
        match c {
            '<' => {
                in_tag = true;
                tag.clear();
            }
            '>' if in_tag => {
                in_tag = false;
                let t = tag
                    .trim_start_matches('/')
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if t == "style" || t == "script" {
                    skip = !tag.starts_with('/');
                }
                if matches!(
                    t.as_str(),
                    "br" | "p" | "div" | "tr" | "li" | "h1" | "h2" | "h3" | "table"
                ) {
                    out.push('\n');
                }
            }
            _ if in_tag => tag.push(c),
            _ if skip => {}
            _ => out.push(c),
        }
    }
    let out = out
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    // Colapsar líneas vacías repetidas.
    let mut result = String::new();
    let mut blank = 0;
    for line in out.lines() {
        let l = line.trim_end();
        if l.trim().is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        result.push_str(l);
        result.push('\n');
    }
    result.trim().to_string()
}

fn full_message(msg: &Value, max_chars: usize) -> Value {
    let (mut plain, mut html, mut atts) = (vec![], vec![], vec![]);
    extract(&msg["payload"], &mut plain, &mut html, &mut atts);
    let body = if !plain.is_empty() {
        plain.join("\n")
    } else {
        html.iter()
            .map(|h| html_to_text(h))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let (body, truncated) = truncate(&body, max_chars);
    let mut v = summarize(msg);
    let p = &msg["payload"];
    v["cc"] = json!(header(p, "Cc"));
    v["reply_to"] = json!(header(p, "Reply-To"));
    v["body"] = json!(body);
    v["body_truncated"] = json!(truncated);
    v["attachments"] = json!(atts);
    v
}

pub async fn read_message(hub: &Hub, acc: &Account, id: &str, max_chars: usize) -> Result<Value> {
    let base = &hub.urls.gmail;
    let msg = hub
        .get_json(
            acc,
            &format!("{base}/messages/{}", enc(id)),
            &vec![("format", "full".into())],
        )
        .await?;
    Ok(full_message(&msg, max_chars))
}

pub async fn read_thread(hub: &Hub, acc: &Account, id: &str, max_chars: usize) -> Result<Value> {
    let base = &hub.urls.gmail;
    let t = hub
        .get_json(
            acc,
            &format!("{base}/threads/{}", enc(id)),
            &vec![("format", "full".into())],
        )
        .await?;
    let msgs: Vec<Value> = t["messages"]
        .as_array()
        .map(|a| a.iter().map(|m| full_message(m, max_chars)).collect())
        .unwrap_or_default();
    Ok(json!({ "thread_id": t["id"], "message_count": msgs.len(), "messages": msgs }))
}

fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

fn no_newlines(field: &str, v: &str) -> Result<()> {
    if v.contains('\r') || v.contains('\n') {
        bail!("el campo {field} no puede tener saltos de línea");
    }
    Ok(())
}

/// Codifica un texto con RFC 2047 si no es ASCII. Cada bloque codificado admite hasta
/// 75 caracteres, así que los textos largos se parten (sin cortar letras) y se pliegan.
fn encode_header(v: &str) -> String {
    const MAX_BYTES: usize = 39;
    if v.is_ascii() {
        return v.to_string();
    }
    let mut chunks = vec![String::new()];
    for c in v.chars() {
        if chunks.last().unwrap().len() + c.len_utf8() > MAX_BYTES {
            chunks.push(String::new());
        }
        chunks.last_mut().unwrap().push(c);
    }
    chunks
        .iter()
        .map(|c| format!("=?UTF-8?B?{}?=", STANDARD.encode(c)))
        .collect::<Vec<_>>()
        .join("\r\n ")
}

/// Separa una lista de direcciones por comas, sin cortar dentro de comillas ni de `<...>`.
fn split_addresses(list: &str) -> Vec<&str> {
    let (mut out, mut start) = (vec![], 0);
    let (mut quoted, mut angle, mut escaped) = (false, false, false);
    for (i, c) in list.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            '<' if !quoted => angle = true,
            '>' if !quoted => angle = false,
            ',' if !quoted && !angle => {
                out.push(&list[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&list[start..]);
    out.into_iter()
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .collect()
}

/// Codifica los nombres con acentos de una lista de direcciones. Las direcciones no se tocan.
fn encode_addresses(list: &str) -> String {
    if list.is_ascii() {
        return list.to_string();
    }
    split_addresses(list)
        .into_iter()
        .map(|a| match a.rfind('<') {
            Some(i) if !a[..i].is_ascii() => {
                let name = a[..i].trim();
                let name = match name.strip_prefix('"').and_then(|n| n.strip_suffix('"')) {
                    // Dentro de comillas, `\"` y `\\` son caracteres escapados.
                    Some(q) => q.replace("\\\"", "\"").replace("\\\\", "\\"),
                    None => name.to_string(),
                };
                format!("{}\r\n {}", encode_header(&name), &a[i..])
            }
            _ => a.to_string(),
        })
        .collect::<Vec<_>>()
        .join(",\r\n ")
}

pub struct DraftInput<'a> {
    pub to: Option<&'a str>,
    pub cc: Option<&'a str>,
    pub bcc: Option<&'a str>,
    pub subject: Option<&'a str>,
    pub body: &'a str,
    pub reply_to_message_id: Option<&'a str>,
}

#[allow(clippy::too_many_arguments)]
pub fn build_mime(
    from: Option<&str>,
    to: &str,
    cc: Option<&str>,
    bcc: Option<&str>,
    subject: &str,
    body: &str,
    in_reply_to: Option<&str>,
    references: Option<&str>,
) -> Result<String> {
    for (k, v) in [
        ("to", Some(to)),
        ("cc", cc),
        ("bcc", bcc),
        ("subject", Some(subject)),
        ("from", from),
    ] {
        if let Some(v) = v {
            no_newlines(k, v)?;
        }
    }
    let mut m = String::new();
    if let Some(f) = from {
        m.push_str(&format!("From: {f}\r\n"));
    }
    m.push_str(&format!("To: {}\r\n", encode_addresses(to)));
    if let Some(c) = cc.filter(|c| !c.is_empty()) {
        m.push_str(&format!("Cc: {}\r\n", encode_addresses(c)));
    }
    if let Some(b) = bcc.filter(|b| !b.is_empty()) {
        m.push_str(&format!("Bcc: {}\r\n", encode_addresses(b)));
    }
    m.push_str(&format!("Subject: {}\r\n", encode_header(subject)));
    if let Some(irt) = in_reply_to {
        no_newlines("in_reply_to", irt)?;
        m.push_str(&format!("In-Reply-To: {irt}\r\n"));
        let refs = match references {
            Some(r) if !r.is_empty() => format!("{r} {irt}"),
            _ => irt.to_string(),
        };
        no_newlines("references", &refs)?;
        m.push_str(&format!("References: {refs}\r\n"));
    }
    m.push_str("MIME-Version: 1.0\r\nContent-Type: text/plain; charset=\"UTF-8\"\r\nContent-Transfer-Encoding: base64\r\n\r\n");
    let encoded = STANDARD.encode(body.as_bytes());
    for chunk in encoded.as_bytes().chunks(76) {
        m.push_str(std::str::from_utf8(chunk).unwrap());
        m.push_str("\r\n");
    }
    Ok(m)
}

pub async fn create_draft(hub: &Hub, acc: &Account, input: DraftInput<'_>) -> Result<Value> {
    let base = &hub.urls.gmail;
    let mut to = input.to.map(String::from);
    let mut subject = input.subject.map(String::from);
    let (mut in_reply_to, mut references, mut thread_id) = (None, None, None);

    if let Some(orig_id) = input.reply_to_message_id {
        let q: Query = vec![
            ("format", "metadata".into()),
            ("metadataHeaders", "Message-ID".into()),
            ("metadataHeaders", "References".into()),
            ("metadataHeaders", "Subject".into()),
            ("metadataHeaders", "From".into()),
            ("metadataHeaders", "Reply-To".into()),
        ];
        let orig = hub
            .get_json(acc, &format!("{base}/messages/{}", enc(orig_id)), &q)
            .await?;
        let p = &orig["payload"];
        thread_id = orig["threadId"].as_str().map(String::from);
        in_reply_to = header(p, "Message-ID").map(String::from);
        references = header(p, "References").map(String::from);
        if to.as_deref().is_none_or(str::is_empty) {
            to = header(p, "Reply-To")
                .or(header(p, "From"))
                .map(String::from);
        }
        if subject.as_deref().is_none_or(str::is_empty) {
            let s = header(p, "Subject").unwrap_or("");
            subject = Some(if s.to_ascii_lowercase().starts_with("re:") {
                s.to_string()
            } else {
                format!("Re: {s}")
            });
        }
    }

    let to = to
        .filter(|t| !t.is_empty())
        .context("falta el destinatario (to)")?;
    let subject = subject.unwrap_or_default();
    let raw = build_mime(
        acc.email.as_deref(),
        &to,
        input.cc,
        input.bcc,
        &subject,
        input.body,
        in_reply_to.as_deref(),
        references.as_deref(),
    )?;

    let mut message = json!({ "raw": B64URL.encode(raw.as_bytes()) });
    if let Some(t) = &thread_id {
        message["threadId"] = json!(t);
    }
    let draft = hub
        .post_json(
            acc,
            &format!("{base}/drafts"),
            &json!({ "message": message }),
        )
        .await?;
    let authuser = acc.email.clone().unwrap_or_default();
    Ok(json!({
        "draft_id": draft["id"],
        "message_id": draft["message"]["id"],
        "thread_id": draft["message"]["threadId"],
        "to": to,
        "subject": subject,
        "open_in_gmail": format!("https://mail.google.com/mail/?authuser={authuser}#drafts"),
        "note": "Borrador creado. gmux no envía correos: revisalo y envialo desde Gmail.",
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mime_rejects_header_injection() {
        assert!(build_mime(
            None,
            "a@b.com\r\nBcc: x@y.com",
            None,
            None,
            "hola",
            "x",
            None,
            None
        )
        .is_err());
    }

    #[test]
    fn mime_encodes_utf8_subject_and_body() {
        let m = build_mime(
            Some("yo@x.com"),
            "a@b.com",
            None,
            None,
            "Reunión mañana",
            "¡Hola!",
            Some("<id@x>"),
            None,
        )
        .unwrap();
        assert!(m.contains("Subject: =?UTF-8?B?"));
        assert!(m.contains("In-Reply-To: <id@x>\r\nReferences: <id@x>\r\n"));
        let body = m.split("\r\n\r\n").nth(1).unwrap().replace("\r\n", "");
        assert_eq!(STANDARD.decode(body).unwrap(), "¡Hola!".as_bytes());
    }

    #[test]
    fn mime_encodes_accented_names_but_not_addresses() {
        let m = build_mime(
            None,
            "José Pérez <jose@x.com>, \"Núñez, Ana\" <ana@x.com>, luis@x.com",
            Some("\"Gómez, Eva\" <eva@x.com>"),
            None,
            "hola",
            "x",
            None,
            None,
        )
        .unwrap();
        let headers = m.split("\r\n\r\n").next().unwrap();
        assert!(headers.is_ascii(), "{headers}");
        let word = |s: &str| format!("=?UTF-8?B?{}?=", STANDARD.encode(s));
        let to = format!(
            "To: {}\r\n <jose@x.com>,\r\n {}\r\n <ana@x.com>,\r\n luis@x.com\r\n",
            word("José Pérez"),
            word("Núñez, Ana")
        );
        assert!(headers.contains(&to), "{headers}");
        assert!(headers.contains(&format!("Cc: {}\r\n <eva@x.com>", word("Gómez, Eva"))));
    }

    #[test]
    fn ascii_addresses_are_untouched() {
        let list = "\"Perez, Jose\" <jose@x.com>, ana@x.com";
        assert_eq!(encode_addresses(list), list);
    }

    #[test]
    fn long_subjects_are_split_and_folded() {
        let subject = "Reunión de cátedra: planificación del próximo cuatrimestre 🎓 ".repeat(3);
        let encoded = encode_header(&subject);
        let mut decoded = String::new();
        for line in encoded.split("\r\n ") {
            assert!(line.len() <= 75, "{line}");
            let b64 = line
                .strip_prefix("=?UTF-8?B?")
                .and_then(|l| l.strip_suffix("?="))
                .unwrap();
            decoded.push_str(&String::from_utf8(STANDARD.decode(b64).unwrap()).unwrap());
        }
        assert_eq!(decoded, subject);
    }

    #[test]
    fn extracts_plain_body_and_attachments() {
        let msg = json!({
            "id": "1", "threadId": "t", "snippet": "s", "labelIds": ["UNREAD"],
            "payload": {
                "mimeType": "multipart/mixed",
                "headers": [{"name": "Subject", "value": "Hola"}],
                "parts": [
                    {"mimeType": "text/plain", "filename": "", "body": {"data": B64URL.encode("cuerpo ñ")}},
                    {"mimeType": "application/pdf", "filename": "f.pdf", "body": {"attachmentId": "A", "size": 10}}
                ]
            }
        });
        let v = full_message(&msg, 1000);
        assert_eq!(v["body"], "cuerpo ñ");
        assert_eq!(v["subject"], "Hola");
        assert_eq!(v["unread"], true);
        assert_eq!(v["attachments"][0]["filename"], "f.pdf");
    }

    #[test]
    fn html_fallback() {
        let t = html_to_text("<style>x{}</style><p>Hola&nbsp;mundo</p><br><b>chau</b>");
        assert_eq!(t, "Hola mundo\n\nchau");
    }
}
