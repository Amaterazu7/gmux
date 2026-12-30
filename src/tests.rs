//! Pruebas de punta a punta contra un Google simulado (`wiremock`): ninguna sale a internet.

use crate::auth;
use crate::config::{self, ClientSecret, StoredAccount};
use crate::doctor::{self, Report, Status};
use crate::google::{Endpoints, Hub};
use crate::mcp::call_tool;
use base64::engine::general_purpose::URL_SAFE;
use base64::Engine;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;
use wiremock::matchers::{body_string_contains, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Google simulado más un directorio de cuentas temporal, que se borra al terminar.
struct Fake {
    google: MockServer,
    dir: PathBuf,
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Fake {
    async fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("gmux-test-{:016x}", rand::random::<u64>()));
        Self {
            google: MockServer::start().await,
            dir,
        }
    }

    /// Guarda una cuenta. `valid`: si su access token sigue vigente.
    fn save(&self, alias: &str, refresh_token: &str, valid: bool) {
        let acc = StoredAccount {
            alias: alias.into(),
            email: Some(format!("{alias}@x.com")),
            refresh_token: refresh_token.into(),
            access_token: Some(format!("access-{refresh_token}")),
            expires_at: if valid { auth::now() + 3600 } else { 0 },
            scopes: vec![],
        };
        config::save_account(&self.dir, &acc).unwrap();
    }

    fn stored(&self, alias: &str) -> Option<StoredAccount> {
        config::load_account(&self.dir, alias).unwrap()
    }

    fn urls(&self) -> Endpoints {
        let base = self.google.uri();
        Endpoints {
            token: format!("{base}/token"),
            gmail: format!("{base}/gmail"),
            calendar: format!("{base}/calendar"),
            drive: format!("{base}/drive"),
            sheets: format!("{base}/sheets"),
        }
    }

    fn hub(&self) -> Hub {
        let secret = ClientSecret {
            client_id: "id".into(),
            client_secret: "secret".into(),
        };
        Hub::new(secret, self.dir.clone(), self.urls()).unwrap()
    }

    /// Google responde `status` y `body` a los GET de `url`.
    async fn answers(&self, url: &str, status: u16, body: Value) {
        Mock::given(method("GET"))
            .and(path(url))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .mount(&self.google)
            .await;
    }

    /// Las cuatro APIs habilitadas. Lo que se haya simulado antes tiene prioridad.
    async fn all_apis_enabled(&self) {
        self.answers("/gmail/profile", 200, json!({})).await;
        self.answers("/calendar/users/me/calendarList", 200, json!({}))
            .await;
        self.answers("/drive", 200, json!({})).await;
        self.answers("/sheets/gmux-doctor", 404, json!({})).await;
    }

    /// Corre `gmux doctor` con un cliente OAuth del tipo indicado ("installed" o "web").
    async fn doctor(&self, client_type: &str) -> Report {
        let secret = self.dir.join("client_secret.txt");
        std::fs::create_dir_all(&self.dir).unwrap();
        let client = json!({ client_type: { "client_id": "id", "client_secret": "secret" } });
        std::fs::write(&secret, client.to_string()).unwrap();
        doctor::run(&secret, self.dir.clone(), self.urls())
            .await
            .unwrap()
    }

    /// Google acepta `refresh_token` y devuelve `access_token`, con demora opcional.
    async fn grants(&self, refresh_token: &str, access_token: &str, delay_ms: u64) {
        Mock::given(method("POST"))
            .and(path("/token"))
            .and(body_string_contains(format!(
                "refresh_token={refresh_token}&"
            )))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "access_token": access_token, "expires_in": 3600 }))
                    .set_delay(Duration::from_millis(delay_ms)),
            )
            .mount(&self.google)
            .await;
    }
}

#[tokio::test]
async fn refreshes_and_saves_expired_tokens() {
    let f = Fake::new().await;
    f.save("personal", "r1", false);
    f.grants("r1", "nuevo", 0).await;
    let hub = f.hub();
    let acc = hub.resolve_one("personal").unwrap();

    assert_eq!(hub.token(&acc).await.unwrap(), "nuevo");
    let saved = f.stored("personal").unwrap();
    assert_eq!(saved.access_token.as_deref(), Some("nuevo"));
    assert!(saved.expires_at > auth::now());
}

#[tokio::test]
async fn removed_account_does_not_come_back() {
    let f = Fake::new().await;
    f.save("personal", "r1", false);
    f.grants("r1", "nuevo", 0).await;
    let hub = f.hub();
    let acc = hub.resolve_one("personal").unwrap();

    // `gmux remove personal` con el servidor abierto.
    assert!(config::remove_account(&f.dir, "personal").unwrap());
    let err = hub.token(&acc).await.unwrap_err();
    assert!(err.to_string().contains("ya no está configurada"), "{err}");
    assert!(f.stored("personal").is_none());
}

#[tokio::test]
async fn account_removed_during_refresh_does_not_come_back() {
    let f = Fake::new().await;
    f.save("personal", "r1", false);
    f.grants("r1", "nuevo", 500).await;
    let hub = f.hub();
    let acc = hub.resolve_one("personal").unwrap();

    let (token, ()) = tokio::join!(hub.token(&acc), async {
        // Esperar a que el pedido haya llegado a Google antes de eliminar la cuenta.
        while f.google.received_requests().await.unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        config::remove_account(&f.dir, "personal").unwrap();
    });
    assert!(token.is_err());
    assert!(f.stored("personal").is_none());
}

#[tokio::test]
async fn reauthorized_account_keeps_the_new_token() {
    let f = Fake::new().await;
    f.save("personal", "viejo", false);
    f.grants("viejo", "access-viejo-2", 0).await;
    let hub = f.hub();
    let acc = hub.resolve_one("personal").unwrap();

    // `gmux add personal` con el servidor abierto.
    f.save("personal", "nuevo", true);
    assert_eq!(hub.token(&acc).await.unwrap(), "access-nuevo");
    assert_eq!(f.stored("personal").unwrap().refresh_token, "nuevo");
}

#[tokio::test]
async fn one_failing_account_does_not_hide_the_others() {
    let f = Fake::new().await;
    f.save("personal", "r1", true);
    f.save("trabajo", "r2", true);
    Mock::given(path("/calendar/users/me/calendarList"))
        .and(header("authorization", "Bearer access-r1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "items": [{ "id": "c1", "summary": "Clases", "primary": true }]
        })))
        .mount(&f.google)
        .await;
    Mock::given(path("/calendar/users/me/calendarList"))
        .and(header("authorization", "Bearer access-r2"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({
            "error": { "message": "Google Calendar API has not been used in project 1" }
        })))
        .mount(&f.google)
        .await;

    let out = call_tool(
        &f.hub(),
        "calendar_list_calendars",
        &json!({ "account": "all" }),
    )
    .await
    .unwrap();
    assert_eq!(out[0]["account"]["alias"], "personal");
    assert_eq!(out[0]["result"]["calendars"][0]["summary"], "Clases");
    assert_eq!(out[1]["account"]["alias"], "trabajo");
    let err = out[1]["error"].as_str().unwrap();
    assert!(err.contains("habilitá esa API"), "{err}");
}

#[tokio::test]
async fn reply_draft_to_an_accented_sender_is_valid_mime() {
    let f = Fake::new().await;
    f.save("personal", "r1", true);
    Mock::given(method("GET"))
        .and(path("/gmail/messages/m1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "m1", "threadId": "t1",
            "payload": { "headers": [
                { "name": "From", "value": "José Pérez <jose@x.com>" },
                { "name": "Subject", "value": "Reunión" },
                { "name": "Message-ID", "value": "<abc@x.com>" }
            ]}
        })))
        .mount(&f.google)
        .await;
    Mock::given(method("POST"))
        .and(path("/gmail/drafts"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "d1", "message": { "id": "m2", "threadId": "t1" }
        })))
        .mount(&f.google)
        .await;

    let args = json!({ "account": "personal", "body": "¡Dale!", "reply_to_message_id": "m1" });
    let out = call_tool(&f.hub(), "gmail_create_draft", &args)
        .await
        .unwrap();
    assert_eq!(out["draft_id"], "d1");

    let requests = f.google.received_requests().await.unwrap();
    let sent: Value = serde_json::from_slice(&requests.last().unwrap().body).unwrap();
    assert_eq!(sent["message"]["threadId"], "t1");
    let raw = URL_SAFE
        .decode(sent["message"]["raw"].as_str().unwrap())
        .unwrap();
    let raw = String::from_utf8(raw).unwrap();
    assert!(raw.is_ascii(), "{raw}");
    assert!(raw.contains("\r\n <jose@x.com>\r\n"), "{raw}");
    assert!(raw.contains("In-Reply-To: <abc@x.com>\r\n"), "{raw}");
}

#[tokio::test]
async fn events_from_a_far_start_ask_for_a_valid_range() {
    let f = Fake::new().await;
    f.save("personal", "r1", true);
    Mock::given(path("/calendar/calendars/primary/events"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "items": [] })))
        .mount(&f.google)
        .await;

    let args = json!({ "account": "personal", "time_min": "2100-06-01T00:00:00Z" });
    call_tool(&f.hub(), "calendar_list_events", &args)
        .await
        .unwrap();

    let requests = f.google.received_requests().await.unwrap();
    let query: std::collections::HashMap<_, _> =
        requests[0].url.query_pairs().into_owned().collect();
    assert_eq!(query["timeMin"], "2100-06-01T00:00:00Z");
    assert_eq!(query["timeMax"], "2100-06-08T00:00:00Z");
}

#[tokio::test]
async fn doctor_passes_when_everything_is_set_up() {
    let f = Fake::new().await;
    f.save("personal", "r1", true);
    f.all_apis_enabled().await;

    let report = f.doctor("installed").await;
    assert_eq!(report.failures(), 0, "{report}");
    assert_eq!(report.sections[1].0, "personal (personal@x.com)");
    assert_eq!(report.sections[1].1.len(), 5, "{report}");
    assert!(report.to_string().contains("Todo listo"));
}

#[tokio::test]
async fn doctor_explains_a_missing_client() {
    let f = Fake::new().await;
    let report = doctor::run(&f.dir.join("no-existe"), f.dir.clone(), f.urls())
        .await
        .unwrap();
    assert_eq!(report.failures(), 1);
    let text = report.to_string();
    assert!(text.contains("App de escritorio"), "{text}");
}

#[tokio::test]
async fn doctor_warns_about_web_clients_and_missing_accounts() {
    let f = Fake::new().await;
    let report = f.doctor("web").await;
    assert_eq!(report.sections[0].1[0].status, Status::Warn);
    assert_eq!(report.failures(), 1);
    assert!(report.to_string().contains("gmux add <alias>"));
}

#[tokio::test]
async fn doctor_points_to_disabled_apis() {
    let f = Fake::new().await;
    f.save("personal", "r1", true);
    let disabled = json!({ "error": {
        "code": 403, "message": "Google Sheets API has not been used", "status": "PERMISSION_DENIED",
        "details": [{ "reason": "SERVICE_DISABLED" }]
    }});
    f.answers("/sheets/gmux-doctor", 403, disabled).await;
    f.all_apis_enabled().await;

    let report = f.doctor("installed").await;
    assert_eq!(report.failures(), 1, "{report}");
    let text = report.to_string();
    assert!(
        text.contains("Sheets: la API no está habilitada")
            && text.contains("sheets.googleapis.com"),
        "{text}"
    );
}

#[tokio::test]
async fn doctor_reports_expired_and_healthy_accounts_separately() {
    let f = Fake::new().await;
    f.save("personal", "r1", true);
    f.save("trabajo", "r2", false);
    Mock::given(path("/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "error": "invalid_grant", "error_description": "Token has been expired or revoked."
        })))
        .mount(&f.google)
        .await;
    f.all_apis_enabled().await;

    let report = f.doctor("installed").await;
    assert_eq!(report.failures(), 1, "{report}");
    let work = &report.sections[2].1;
    assert_eq!(work.len(), 1);
    assert!(work[0].text.contains("modo prueba"), "{report}");
}

#[tokio::test]
async fn doctor_names_missing_permissions_and_skips_those_apis() {
    let f = Fake::new().await;
    f.save("personal", "r1", true);
    let mut acc = f.stored("personal").unwrap();
    acc.scopes = auth::SCOPES
        .iter()
        .filter(|s| !s.ends_with("calendar.readonly"))
        .map(|s| s.to_string())
        .collect();
    config::save_account(&f.dir, &acc).unwrap();
    f.all_apis_enabled().await;

    let report = f.doctor("installed").await;
    assert_eq!(report.failures(), 1, "{report}");
    let text = report.to_string();
    assert!(
        text.contains("Permisos sin otorgar: calendar.readonly"),
        "{text}"
    );
    assert!(!text.contains("✔ Calendar"), "{text}");
}

#[tokio::test]
async fn accounts_added_or_removed_while_running_are_seen() {
    let f = Fake::new().await;
    let hub = f.hub();
    let aliases = |v: Value| -> Vec<String> {
        let accounts = v["accounts"].as_array().unwrap();
        accounts
            .iter()
            .map(|a| a["alias"].as_str().unwrap().to_string())
            .collect()
    };
    let list = || call_tool(&hub, "list_accounts", &Value::Null);
    assert!(aliases(list().await.unwrap()).is_empty());

    f.save("trabajo", "r2", true);
    f.save("personal", "r1", true);
    assert_eq!(aliases(list().await.unwrap()), ["personal", "trabajo"]);
    let acc = hub.resolve_one("trabajo@x.com").unwrap();
    assert_eq!(hub.token(&acc).await.unwrap(), "access-r2");

    config::remove_account(&f.dir, "trabajo").unwrap();
    assert_eq!(aliases(list().await.unwrap()), ["personal"]);
    let err = hub.resolve_one("trabajo").err().unwrap();
    assert!(err.to_string().contains("cuenta desconocida"), "{err}");
}

#[tokio::test]
async fn simultaneous_calls_refresh_the_token_once() {
    let f = Fake::new().await;
    f.save("personal", "r1", false);
    f.grants("r1", "nuevo", 50).await;
    let hub = f.hub();

    // Cada llamada resuelve la cuenta de nuevo, pero comparten el mismo mutex.
    let call = || async {
        let acc = hub.resolve_one("personal").unwrap();
        hub.token(&acc).await.unwrap()
    };
    let tokens = tokio::join!(call(), call(), call());
    assert_eq!(tokens, ("nuevo".into(), "nuevo".into(), "nuevo".into()));
    assert_eq!(f.google.received_requests().await.unwrap().len(), 1);
}
