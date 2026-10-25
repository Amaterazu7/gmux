//! Google Drive (solo lectura): buscar y leer Docs, Sheets, Slides y archivos de texto.

use crate::google::{truncate, Account, Hub, Query};
use anyhow::Result;
use serde_json::{json, Value};

const BASE: &str = "https://www.googleapis.com/drive/v3/files";
const SHEETS: &str = "https://sheets.googleapis.com/v4/spreadsheets";
const FIELDS: &str = "id,name,mimeType,modifiedTime,size,webViewLink,owners(emailAddress)";

fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

fn escape_q(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\'', "\\'")
}

fn compact(f: &Value) -> Value {
    json!({
        "id": f["id"],
        "name": f["name"],
        "mime_type": f["mimeType"],
        "modified": f["modifiedTime"],
        "size": f["size"],
        "link": f["webViewLink"],
        "owner": f["owners"][0]["emailAddress"],
    })
}

/// `text`: búsqueda libre en nombre y contenido. `drive_query`: sintaxis avanzada de Drive.
pub fn build_query(text: Option<&str>, drive_query: Option<&str>) -> String {
    let mut parts = vec!["trashed = false".to_string()];
    if let Some(t) = text.map(str::trim).filter(|t| !t.is_empty()) {
        let e = escape_q(t);
        parts.push(format!("(name contains '{e}' or fullText contains '{e}')"));
    }
    if let Some(dq) = drive_query.map(str::trim).filter(|d| !d.is_empty()) {
        parts.push(format!("({dq})"));
    }
    parts.join(" and ")
}

pub async fn search(
    hub: &Hub,
    acc: &Account,
    text: Option<&str>,
    drive_query: Option<&str>,
    max: u32,
) -> Result<Value> {
    let has_text = text.is_some_and(|t| !t.trim().is_empty());
    let mut q: Query = vec![
        ("q", build_query(text, drive_query)),
        ("pageSize", max.to_string()),
        ("fields", format!("nextPageToken,files({FIELDS})")),
        ("supportsAllDrives", "true".into()),
        ("includeItemsFromAllDrives", "true".into()),
    ];
    // Drive no permite orderBy junto con fullText.
    if !has_text {
        q.push(("orderBy", "modifiedTime desc".into()));
    }
    let v = hub.get_json(acc, BASE, &q).await?;
    let files: Vec<Value> = v["files"]
        .as_array()
        .map(|a| a.iter().map(compact).collect())
        .unwrap_or_default();
    Ok(json!({ "files": files, "has_more": v["nextPageToken"].is_string() }))
}

async fn read_spreadsheet(
    hub: &Hub,
    acc: &Account,
    id: &str,
    sheet: Option<&str>,
) -> Result<Value> {
    let meta = hub
        .get_json(
            acc,
            &format!("{SHEETS}/{}", enc(id)),
            &vec![("fields", "sheets.properties.title".into())],
        )
        .await?;
    let titles: Vec<String> = meta["sheets"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| s["properties"]["title"].as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let wanted: Vec<String> = match sheet {
        Some(s) if !s.is_empty() => vec![s.to_string()],
        _ => titles.clone(),
    };
    let mut q: Query = vec![("valueRenderOption", "FORMATTED_VALUE".into())];
    for t in &wanted {
        q.push(("ranges", format!("'{}'", t.replace('\'', "''"))));
    }
    let v = hub
        .get_json(acc, &format!("{SHEETS}/{}/values:batchGet", enc(id)), &q)
        .await?;
    let mut text = String::new();
    if let Some(ranges) = v["valueRanges"].as_array() {
        for (i, r) in ranges.iter().enumerate() {
            let name = wanted.get(i).cloned().unwrap_or_default();
            text.push_str(&format!("## Hoja: {name}\n"));
            if let Some(rows) = r["values"].as_array() {
                for row in rows {
                    let cells: Vec<String> = row
                        .as_array()
                        .map(|c| {
                            c.iter()
                                .map(|x| x.as_str().unwrap_or("").replace('\t', " "))
                                .collect()
                        })
                        .unwrap_or_default();
                    text.push_str(&cells.join("\t"));
                    text.push('\n');
                }
            }
            text.push('\n');
        }
    }
    Ok(json!({ "sheets": titles, "format": "tsv por hoja", "text": text }))
}

pub async fn read_file(
    hub: &Hub,
    acc: &Account,
    id: &str,
    sheet: Option<&str>,
    max_chars: usize,
) -> Result<Value> {
    let url = format!("{BASE}/{}", enc(id));
    let meta = hub
        .get_json(
            acc,
            &url,
            &vec![
                ("fields", FIELDS.into()),
                ("supportsAllDrives", "true".into()),
            ],
        )
        .await?;
    let mime = meta["mimeType"].as_str().unwrap_or("").to_string();
    let mut out = compact(&meta);

    let export = |m: &'static str| -> Query { vec![("mimeType", m.into())] };
    let content: Option<(String, &str)> = match mime.as_str() {
        "application/vnd.google-apps.document" => Some((
            hub.get_text(acc, &format!("{url}/export"), &export("text/plain"))
                .await?,
            "text/plain",
        )),
        "application/vnd.google-apps.presentation" => Some((
            hub.get_text(acc, &format!("{url}/export"), &export("text/plain"))
                .await?,
            "text/plain",
        )),
        "application/vnd.google-apps.spreadsheet" => {
            match read_spreadsheet(hub, acc, id, sheet).await {
                Ok(v) => {
                    out["sheets"] = v["sheets"].clone();
                    Some((v["text"].as_str().unwrap_or("").to_string(), "tsv"))
                }
                Err(e) => {
                    // Si la Sheets API no está habilitada, caemos a CSV (solo la primera hoja).
                    out["warning"] = json!(format!("Sheets API no disponible ({e:#}); se exportó solo la primera hoja como CSV"));
                    Some((
                        hub.get_text(acc, &format!("{url}/export"), &export("text/csv"))
                            .await?,
                        "csv",
                    ))
                }
            }
        }
        m if m.starts_with("text/")
            || m == "application/json"
            || m == "application/xml"
            || m == "application/x-yaml"
            || m == "application/javascript" =>
        {
            let q: Query = vec![
                ("alt", "media".into()),
                ("supportsAllDrives", "true".into()),
            ];
            Some((hub.get_text(acc, &url, &q).await?, "text"))
        }
        _ => None,
    };

    match content {
        Some((text, fmt)) => {
            let (t, truncated) = truncate(&text, max_chars);
            out["format"] = json!(fmt);
            out["content"] = json!(t);
            out["truncated"] = json!(truncated);
        }
        None => {
            out["content"] = Value::Null;
            out["note"] = json!("Tipo de archivo no soportado para lectura de texto (p. ej. PDF, imagen). Usá el link para abrirlo.");
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_building() {
        assert_eq!(build_query(None, None), "trashed = false");
        assert_eq!(
            build_query(Some("presupuesto d'oro"), Some("mimeType = 'application/vnd.google-apps.spreadsheet'")),
            "trashed = false and (name contains 'presupuesto d\\'oro' or fullText contains 'presupuesto d\\'oro') \
             and (mimeType = 'application/vnd.google-apps.spreadsheet')"
        );
    }
}
