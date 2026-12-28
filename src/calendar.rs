//! Google Calendar (solo lectura).

use crate::google::{truncate, Account, Hub, Query};
use anyhow::Result;
use serde_json::{json, Value};

fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

fn when(v: &Value) -> Value {
    // Eventos de todo el día traen "date"; los demás, "dateTime".
    v["dateTime"]
        .as_str()
        .or(v["date"].as_str())
        .map(Value::from)
        .unwrap_or(Value::Null)
}

fn compact_event(e: &Value, with_description: bool) -> Value {
    let mut out = json!({
        "id": e["id"],
        "summary": e["summary"],
        "start": when(&e["start"]),
        "end": when(&e["end"]),
        "all_day": e["start"]["date"].is_string(),
        "location": e["location"],
        "status": e["status"],
        "organizer": e["organizer"]["email"],
        "html_link": e["htmlLink"],
    });
    if let Some(att) = e["attendees"].as_array() {
        out["attendees"] = att
            .iter()
            .map(|a| json!({ "email": a["email"], "response": a["responseStatus"], "self": a["self"] }))
            .collect();
    }
    if let Some(meet) = e["hangoutLink"].as_str() {
        out["meet"] = json!(meet);
    }
    if with_description {
        if let Some(d) = e["description"].as_str() {
            out["description"] = json!(truncate(d, 500).0);
        }
    }
    out
}

pub struct EventQuery<'a> {
    pub calendar_id: &'a str,
    pub time_min: String,
    pub time_max: String,
    pub text: Option<&'a str>,
    pub max: u32,
    pub time_zone: Option<&'a str>,
    pub with_description: bool,
}

pub async fn list_events(hub: &Hub, acc: &Account, q: &EventQuery<'_>) -> Result<Value> {
    let base = &hub.urls.calendar;
    let mut query: Query = vec![
        ("singleEvents", "true".into()),
        ("orderBy", "startTime".into()),
        ("timeMin", q.time_min.clone()),
        ("timeMax", q.time_max.clone()),
        ("maxResults", q.max.to_string()),
    ];
    if let Some(t) = q.text.filter(|t| !t.is_empty()) {
        query.push(("q", t.to_string()));
    }
    if let Some(tz) = q.time_zone {
        query.push(("timeZone", tz.to_string()));
    }
    let v = hub
        .get_json(
            acc,
            &format!("{base}/calendars/{}/events", enc(q.calendar_id)),
            &query,
        )
        .await?;
    let events: Vec<Value> = v["items"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|e| e["status"] != "cancelled")
                .map(|e| compact_event(e, q.with_description))
                .collect()
        })
        .unwrap_or_default();
    Ok(json!({
        "calendar": v["summary"],
        "time_zone": v["timeZone"],
        "count": events.len(),
        "has_more": v["nextPageToken"].is_string(),
        "events": events,
    }))
}

pub async fn get_event(
    hub: &Hub,
    acc: &Account,
    calendar_id: &str,
    event_id: &str,
) -> Result<Value> {
    let base = &hub.urls.calendar;
    let e = hub
        .get_json(
            acc,
            &format!(
                "{base}/calendars/{}/events/{}",
                enc(calendar_id),
                enc(event_id)
            ),
            &vec![],
        )
        .await?;
    let mut out = compact_event(&e, false);
    out["description"] = e["description"].clone();
    out["attachments"] = e["attachments"].clone();
    Ok(out)
}

pub async fn list_calendars(hub: &Hub, acc: &Account) -> Result<Value> {
    let base = &hub.urls.calendar;
    let v = hub
        .get_json(acc, &format!("{base}/users/me/calendarList"), &vec![])
        .await?;
    let cals: Vec<Value> = v["items"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|c| {
                    json!({
                        "id": c["id"],
                        "summary": c["summaryOverride"].as_str().or(c["summary"].as_str()),
                        "primary": c["primary"].as_bool().unwrap_or(false),
                        "access_role": c["accessRole"],
                        "time_zone": c["timeZone"],
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(json!({ "calendars": cals }))
}
