//! Servidor MCP por stdio (JSON-RPC 2.0, un mensaje por línea).

use crate::calendar::{self, EventQuery};
use crate::google::Hub;
use crate::{drive, gmail};
use anyhow::{bail, Context, Result};
use chrono::{Duration, Local, NaiveDate, SecondsFormat, TimeZone, Utc};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Mutex;

const SUPPORTED_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

fn account_prop(allow_all: bool) -> Value {
    let desc = if allow_all {
        "Alias o email de la cuenta (ver list_accounts). \"all\" consulta todas en paralelo; también acepta varias separadas por coma."
    } else {
        "Alias o email de UNA cuenta (ver list_accounts)."
    };
    json!({ "type": "string", "description": desc })
}

pub fn tools() -> Value {
    json!([
        {
            "name": "list_accounts",
            "description": "Lista las cuentas de Google configuradas en gmux (alias y email). Usala primero para saber qué valores acepta el parámetro account.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": { "readOnlyHint": true }
        },
        {
            "name": "gmail_search",
            "description": "Busca correos con la sintaxis de Gmail (from:, to:, subject:, is:unread, newer_than:7d, in:inbox, has:attachment…). Devuelve asunto, remitente, fecha y snippet. Con account=\"all\" busca en todas las cuentas.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "account": account_prop(true),
                    "query": { "type": "string", "description": "Consulta de Gmail. Vacío = más recientes." },
                    "max_results": { "type": "integer", "minimum": 1, "maximum": 50, "default": 10 }
                },
                "required": ["account"]
            },
            "annotations": { "readOnlyHint": true }
        },
        {
            "name": "gmail_read_message",
            "description": "Lee un correo completo (encabezados, cuerpo en texto y adjuntos).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "account": account_prop(false),
                    "message_id": { "type": "string" },
                    "max_chars": { "type": "integer", "default": 20000 }
                },
                "required": ["account", "message_id"]
            },
            "annotations": { "readOnlyHint": true }
        },
        {
            "name": "gmail_read_thread",
            "description": "Lee todos los mensajes de un hilo de Gmail.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "account": account_prop(false),
                    "thread_id": { "type": "string" },
                    "max_chars_per_message": { "type": "integer", "default": 8000 }
                },
                "required": ["account", "thread_id"]
            },
            "annotations": { "readOnlyHint": true }
        },
        {
            "name": "gmail_create_draft",
            "description": "Crea un BORRADOR (no envía) en la cuenta indicada. Para responder, pasá reply_to_message_id: el borrador queda en el mismo hilo y, si omitís to/subject, se completan solos.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "account": account_prop(false),
                    "to": { "type": "string", "description": "Destinatarios separados por coma." },
                    "cc": { "type": "string" },
                    "bcc": { "type": "string" },
                    "subject": { "type": "string" },
                    "body": { "type": "string", "description": "Cuerpo en texto plano." },
                    "reply_to_message_id": { "type": "string" }
                },
                "required": ["account", "body"]
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false }
        },
        {
            "name": "calendar_list_calendars",
            "description": "Lista los calendarios de una o varias cuentas.",
            "inputSchema": {
                "type": "object",
                "properties": { "account": account_prop(true) },
                "required": ["account"]
            },
            "annotations": { "readOnlyHint": true }
        },
        {
            "name": "calendar_list_events",
            "description": "Lista eventos en un rango de fechas (por defecto: desde ahora; sin time_max, 7 días desde time_min). Acepta fechas RFC3339 (2026-09-28T00:00:00-03:00) o solo fecha (2026-09-28, en hora local).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "account": account_prop(true),
                    "calendar_id": { "type": "string", "default": "primary" },
                    "time_min": { "type": "string" },
                    "time_max": { "type": "string" },
                    "query": { "type": "string", "description": "Texto libre para filtrar eventos." },
                    "max_results": { "type": "integer", "minimum": 1, "maximum": 250, "default": 50 },
                    "time_zone": { "type": "string", "description": "Zona horaria IANA para las respuestas, p. ej. America/Argentina/Buenos_Aires." },
                    "include_description": { "type": "boolean", "default": false }
                },
                "required": ["account"]
            },
            "annotations": { "readOnlyHint": true }
        },
        {
            "name": "calendar_get_event",
            "description": "Detalle completo de un evento (descripción, invitados, adjuntos).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "account": account_prop(false),
                    "event_id": { "type": "string" },
                    "calendar_id": { "type": "string", "default": "primary" }
                },
                "required": ["account", "event_id"]
            },
            "annotations": { "readOnlyHint": true }
        },
        {
            "name": "drive_search",
            "description": "Busca archivos en Google Drive (Docs, Sheets, PDFs…). Sin texto devuelve los modificados más recientemente.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "account": account_prop(true),
                    "query": { "type": "string", "description": "Texto libre (busca en nombre y contenido)." },
                    "drive_query": { "type": "string", "description": "Filtro avanzado de Drive, p. ej. mimeType = 'application/vnd.google-apps.spreadsheet'." },
                    "max_results": { "type": "integer", "minimum": 1, "maximum": 100, "default": 20 }
                },
                "required": ["account"]
            },
            "annotations": { "readOnlyHint": true }
        },
        {
            "name": "drive_read_file",
            "description": "Lee el contenido de un archivo: Google Docs y Slides como texto, Google Sheets como tabla (todas las hojas o una), y archivos de texto plano.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "account": account_prop(false),
                    "file_id": { "type": "string" },
                    "sheet": { "type": "string", "description": "Solo Sheets: nombre de la hoja a leer (por defecto, todas)." },
                    "max_chars": { "type": "integer", "default": 50000 }
                },
                "required": ["account", "file_id"]
            },
            "annotations": { "readOnlyHint": true }
        }
    ])
}

fn s<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

fn req<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    s(args, key)
        .filter(|v| !v.is_empty())
        .with_context(|| format!("falta el parámetro \"{key}\""))
}

fn num(args: &Value, key: &str, default: u64, min: u64, max: u64) -> u64 {
    args.get(key)
        .and_then(Value::as_u64)
        .unwrap_or(default)
        .clamp(min, max)
}

/// Normaliza fechas: RFC3339 pasa tal cual; "YYYY-MM-DD" se interpreta en hora local.
pub fn normalize_time(input: Option<&str>, default: chrono::DateTime<Utc>) -> Result<String> {
    match input.map(str::trim).filter(|t| !t.is_empty()) {
        None => Ok(default.to_rfc3339_opts(SecondsFormat::Secs, true)),
        Some(t) if t.len() == 10 => {
            let d = NaiveDate::parse_from_str(t, "%Y-%m-%d")
                .with_context(|| format!("fecha inválida: {t}"))?;
            let dt = Local
                .from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap())
                .earliest()
                .context("fecha local inválida")?;
            Ok(dt.to_rfc3339_opts(SecondsFormat::Secs, false))
        }
        Some(t) => {
            chrono::DateTime::parse_from_rfc3339(t)
                .with_context(|| format!("fecha inválida (usá RFC3339): {t}"))?;
            Ok(t.to_string())
        }
    }
}

/// Rango de fechas para listar eventos. Sin `time_max`, son 7 días desde el inicio pedido
/// (no desde ahora: con una fecha de inicio lejana, el rango quedaba al revés).
fn event_range(
    time_min: Option<&str>,
    time_max: Option<&str>,
    now: chrono::DateTime<Utc>,
) -> Result<(String, String)> {
    let min = normalize_time(time_min, now)?;
    let start = chrono::DateTime::parse_from_rfc3339(&min)?;
    let max = normalize_time(time_max, start.to_utc() + Duration::days(7))?;
    if chrono::DateTime::parse_from_rfc3339(&max)? <= start {
        bail!("time_max ({max}) tiene que ser posterior a time_min ({min})");
    }
    Ok((min, max))
}

pub async fn call_tool(hub: &Hub, name: &str, args: &Value) -> Result<Value> {
    let account = s(args, "account").unwrap_or("all");
    match name {
        "list_accounts" => Ok(json!({
            "accounts": hub.accounts()?.iter().map(|a| a.label()).collect::<Vec<_>>()
        })),

        "gmail_search" => {
            let query = s(args, "query").unwrap_or("");
            let max = num(args, "max_results", 10, 1, 50) as u32;
            hub.fan_out(account, |a| async move {
                gmail::search(hub, &a, query, max).await
            })
            .await
        }
        "gmail_read_message" => {
            let a = hub.resolve_one(account)?;
            let max = num(args, "max_chars", 20_000, 500, 200_000) as usize;
            gmail::read_message(hub, &a, req(args, "message_id")?, max).await
        }
        "gmail_read_thread" => {
            let a = hub.resolve_one(account)?;
            let max = num(args, "max_chars_per_message", 8_000, 500, 100_000) as usize;
            gmail::read_thread(hub, &a, req(args, "thread_id")?, max).await
        }
        "gmail_create_draft" => {
            let a = hub.resolve_one(account)?;
            let input = gmail::DraftInput {
                to: s(args, "to"),
                cc: s(args, "cc"),
                bcc: s(args, "bcc"),
                subject: s(args, "subject"),
                body: req(args, "body")?,
                reply_to_message_id: s(args, "reply_to_message_id").filter(|v| !v.is_empty()),
            };
            gmail::create_draft(hub, &a, input).await
        }

        "calendar_list_calendars" => {
            hub.fan_out(account, |a| async move {
                calendar::list_calendars(hub, &a).await
            })
            .await
        }
        "calendar_list_events" => {
            let (time_min, time_max) =
                event_range(s(args, "time_min"), s(args, "time_max"), Utc::now())?;
            let q = EventQuery {
                calendar_id: s(args, "calendar_id")
                    .filter(|c| !c.is_empty())
                    .unwrap_or("primary"),
                time_min,
                time_max,
                text: s(args, "query"),
                max: num(args, "max_results", 50, 1, 250) as u32,
                time_zone: s(args, "time_zone").filter(|t| !t.is_empty()),
                with_description: args
                    .get("include_description")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            };
            let q = &q;
            hub.fan_out(account, |a| async move {
                calendar::list_events(hub, &a, q).await
            })
            .await
        }
        "calendar_get_event" => {
            let a = hub.resolve_one(account)?;
            let cal = s(args, "calendar_id")
                .filter(|c| !c.is_empty())
                .unwrap_or("primary");
            calendar::get_event(hub, &a, cal, req(args, "event_id")?).await
        }

        "drive_search" => {
            let text = s(args, "query");
            let dq = s(args, "drive_query");
            let max = num(args, "max_results", 20, 1, 100) as u32;
            hub.fan_out(account, |a| async move {
                drive::search(hub, &a, text, dq, max).await
            })
            .await
        }
        "drive_read_file" => {
            let a = hub.resolve_one(account)?;
            let max = num(args, "max_chars", 50_000, 500, 500_000) as usize;
            drive::read_file(hub, &a, req(args, "file_id")?, s(args, "sheet"), max).await
        }

        other => bail!("herramienta desconocida: {other}"),
    }
}

async fn handle(hub: &Hub, msg: &Value) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(Value::Null);

    // Notificaciones (sin id) y respuestas del cliente: no se contestan.
    let id = id?;
    if method.is_empty() {
        return None;
    }

    let result: std::result::Result<Value, (i64, String)> = match method {
        "initialize" => {
            let requested = params["protocolVersion"].as_str().unwrap_or("");
            let version = if SUPPORTED_VERSIONS.contains(&requested) {
                requested
            } else {
                SUPPORTED_VERSIONS[0]
            };
            Ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "gmux", "title": "Google multi-cuenta", "version": env!("CARGO_PKG_VERSION") },
                "instructions": "gmux da acceso a varias cuentas de Google (Gmail, Calendar, Drive). \
                    Llamá list_accounts para ver los alias. Casi todas las herramientas aceptan account=\"all\". \
                    Al mostrar resultados de varias cuentas, indicá de qué cuenta viene cada uno. \
                    gmux solo crea borradores: nunca envía correos."
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools() })),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or("");
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            Ok(match call_tool(hub, name, &args).await {
                Ok(v) => json!({
                    "content": [{ "type": "text", "text": serde_json::to_string_pretty(&v).unwrap_or_default() }],
                    "isError": false
                }),
                Err(e) => json!({
                    "content": [{ "type": "text", "text": format!("Error: {e:#}") }],
                    "isError": true
                }),
            })
        }
        "resources/list" => Ok(json!({ "resources": [] })),
        "prompts/list" => Ok(json!({ "prompts": [] })),
        _ => Err((-32601, format!("método no soportado: {method}"))),
    };

    Some(match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err((code, message)) => {
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
        }
    })
}

pub async fn serve(hub: Hub) -> Result<()> {
    let hub = Arc::new(hub);
    let out = Arc::new(Mutex::new(tokio::io::stdout()));
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    eprintln!(
        "gmux: servidor MCP listo con {} cuenta(s)",
        hub.accounts()?.len()
    );

    let mut tasks = tokio::task::JoinSet::new();
    while let Some(line) = lines.next_line().await? {
        // Liberar las tareas que ya terminaron.
        while tasks.try_join_next().is_some() {}
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                let err = json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": format!("JSON inválido: {e}") } });
                write_line(&out, &err).await;
                continue;
            }
        };
        let (hub, out) = (hub.clone(), out.clone());
        // Cada pedido corre en su propia tarea para que una consulta lenta no bloquee las demás.
        tasks.spawn(async move {
            if let Some(resp) = handle(&hub, &msg).await {
                write_line(&out, &resp).await;
            }
        });
    }
    // stdin se cerró: esperar a que terminen las respuestas pendientes antes de salir.
    while tasks.join_next().await.is_some() {}
    Ok(())
}

async fn write_line(out: &Mutex<tokio::io::Stdout>, v: &Value) {
    let mut line = serde_json::to_vec(v).unwrap_or_default();
    line.push(b'\n');
    let mut o = out.lock().await;
    let _ = o.write_all(&line).await;
    let _ = o.flush().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_schemas_are_objects() {
        for t in tools().as_array().unwrap() {
            assert_eq!(t["inputSchema"]["type"], "object", "{}", t["name"]);
        }
    }

    #[test]
    fn time_normalization() {
        let d = Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap();
        assert_eq!(normalize_time(None, d).unwrap(), "2026-01-02T03:04:05Z");
        assert_eq!(
            normalize_time(Some("2026-09-28T10:00:00-03:00"), d).unwrap(),
            "2026-09-28T10:00:00-03:00"
        );
        assert!(normalize_time(Some("2026-09-28"), d)
            .unwrap()
            .starts_with("2026-09-28T00:00:00"));
        assert!(normalize_time(Some("mañana"), d).is_err());
    }

    #[test]
    fn event_range_defaults_to_a_week_from_the_start() {
        let now = Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap();
        assert_eq!(
            event_range(None, None, now).unwrap(),
            ("2026-01-02T03:04:05Z".into(), "2026-01-09T03:04:05Z".into())
        );
        // Una fecha de inicio lejana no puede dejar el rango al revés.
        assert_eq!(
            event_range(Some("2026-06-01T09:00:00-03:00"), None, now).unwrap(),
            (
                "2026-06-01T09:00:00-03:00".into(),
                "2026-06-08T12:00:00Z".into()
            )
        );
    }

    #[test]
    fn event_range_rejects_inverted_ranges() {
        let now = Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap();
        let err = event_range(Some("2026-06-02"), Some("2026-06-01"), now).unwrap_err();
        assert!(err.to_string().contains("posterior"), "{err}");
    }
}
