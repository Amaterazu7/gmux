//! `gmux doctor`: revisa la configuración de punta a punta y dice cómo arreglar lo que falte.

use crate::auth::SCOPES;
use crate::config;
use crate::google::{Account, Endpoints, Hub, Query};
use anyhow::Result;
use futures::future::join_all;
use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug)]
pub struct Check {
    pub status: Status,
    pub text: String,
}

fn ok(text: impl Into<String>) -> Check {
    Check {
        status: Status::Ok,
        text: text.into(),
    }
}

fn warn(text: impl Into<String>) -> Check {
    Check {
        status: Status::Warn,
        text: text.into(),
    }
}

fn fail(text: impl Into<String>) -> Check {
    Check {
        status: Status::Fail,
        text: text.into(),
    }
}

/// Resultados agrupados por sección (cliente OAuth y una por cuenta).
#[derive(Debug, Default)]
pub struct Report {
    pub sections: Vec<(String, Vec<Check>)>,
}

impl Report {
    pub fn failures(&self) -> usize {
        self.sections
            .iter()
            .flat_map(|(_, checks)| checks)
            .filter(|c| c.status == Status::Fail)
            .count()
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (title, checks) in &self.sections {
            writeln!(f, "{title}")?;
            for c in checks {
                let icon = match c.status {
                    Status::Ok => "✔",
                    Status::Warn => "⚠",
                    Status::Fail => "✘",
                };
                writeln!(f, "  {icon} {}", c.text)?;
            }
            writeln!(f)?;
        }
        match self.failures() {
            0 => write!(f, "Todo listo: gmux puede usar tus cuentas."),
            1 => write!(f, "Hay 1 problema para resolver."),
            n => write!(f, "Hay {n} problemas para resolver."),
        }
    }
}

/// Una API que usa gmux, con un pedido mínimo para saber si responde.
struct Api {
    name: &'static str,
    service: &'static str,
    scope: &'static str,
    url: String,
    query: Query,
    /// Estado que confirma que la API está habilitada.
    expected: u16,
}

fn apis(urls: &Endpoints) -> Vec<Api> {
    vec![
        Api {
            name: "Gmail",
            service: "gmail.googleapis.com",
            scope: "https://www.googleapis.com/auth/gmail.readonly",
            url: format!("{}/profile", urls.gmail),
            query: vec![],
            expected: 200,
        },
        Api {
            name: "Calendar",
            service: "calendar-json.googleapis.com",
            scope: "https://www.googleapis.com/auth/calendar.readonly",
            url: format!("{}/users/me/calendarList", urls.calendar),
            query: vec![("maxResults", "1".into())],
            expected: 200,
        },
        Api {
            name: "Drive",
            service: "drive.googleapis.com",
            scope: "https://www.googleapis.com/auth/drive.readonly",
            url: urls.drive.clone(),
            query: vec![("pageSize", "1".into()), ("fields", "files(id)".into())],
            expected: 200,
        },
        // Sheets no tiene un pedido sin planilla: se pide una que no existe. Con la API
        // habilitada responde 404; si no lo está, 403.
        Api {
            name: "Sheets",
            service: "sheets.googleapis.com",
            scope: "https://www.googleapis.com/auth/drive.readonly",
            url: format!("{}/gmux-doctor", urls.sheets),
            query: vec![("fields", "spreadsheetId".into())],
            expected: 404,
        },
    ]
}

async fn check_api(hub: &Hub, acc: &Account, api: &Api) -> Check {
    let (status, body) = match hub.probe(acc, &api.url, &api.query).await {
        Ok(r) => r,
        Err(e) => return fail(format!("{}: {e:#}", api.name)),
    };
    if status == api.expected {
        return ok(api.name);
    }
    let disabled = ["SERVICE_DISABLED", "accessNotConfigured"];
    if status == 403 && disabled.iter().any(|r| body.contains(r)) {
        return fail(format!(
            "{}: la API no está habilitada. Habilitala en https://console.cloud.google.com/apis/library/{} y esperá unos minutos",
            api.name, api.service
        ));
    }
    let detail = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| v["error"]["message"].as_str().map(String::from))
        .unwrap_or_default();
    fail(format!("{}: Google respondió {status} {detail}", api.name))
}

/// Permisos que pide gmux y que la cuenta no otorgó. Vacío si no se guardaron.
fn missing_scopes(granted: &[String]) -> Vec<&'static str> {
    if granted.is_empty() {
        return vec![];
    }
    SCOPES
        .iter()
        .filter(|s| s.starts_with("https://") && !granted.iter().any(|g| g == *s))
        .copied()
        .collect()
}

async fn check_account(hub: &Hub, acc: &Account, granted: &[String]) -> Vec<Check> {
    if let Err(e) = hub.token(acc).await {
        let error = format!("{e:#}");
        let mut text = format!("Sesión: {}", error.trim_end_matches('.'));
        if text.contains("invalid_grant") {
            text.push_str(
                ". Si pasa cada 7 días, la app de Google está en modo prueba: publicala (README, paso 1)",
            );
        } else if text.contains("invalid_client") {
            text.push_str(
                ". Google no reconoce el cliente OAuth: volvé a descargar client_secret.json (README, paso 1)",
            );
        }
        return vec![fail(text)];
    }
    let mut out = vec![ok("Sesión")];
    let missing = missing_scopes(granted);
    if !missing.is_empty() {
        let names: Vec<&str> = missing
            .iter()
            .map(|s| s.rsplit('/').next().unwrap_or(s))
            .collect();
        out.push(fail(format!(
            "Permisos sin otorgar: {}. Corré `gmux add {}` y tildá todas las casillas",
            names.join(", "),
            acc.alias
        )));
    }
    let apis = apis(&hub.urls);
    let usable = apis.iter().filter(|a| !missing.contains(&a.scope));
    out.extend(join_all(usable.map(|a| check_api(hub, acc, a))).await);
    out
}

pub async fn run(secret_path: &Path, accounts_dir: PathBuf, urls: Endpoints) -> Result<Report> {
    let mut report = Report::default();
    let client = "Cliente OAuth".to_string();
    let (secret, desktop) = match config::read_client_secret(secret_path) {
        Ok(s) => s,
        Err(e) => {
            report.sections.push((client, vec![fail(format!("{e:#}"))]));
            return Ok(report);
        }
    };
    let check = if desktop {
        ok(secret_path.display().to_string())
    } else {
        warn("es de tipo \"Aplicación web\" y `gmux add` puede fallar: creá uno de tipo \"App de escritorio\"")
    };
    report.sections.push((client, vec![check]));

    let hub = Hub::new(secret, accounts_dir.clone(), urls)?;
    let accounts = hub.accounts()?;
    if accounts.is_empty() {
        report.sections.push((
            "Cuentas".into(),
            vec![fail("no hay ninguna. Agregá una con `gmux add <alias>`")],
        ));
    }
    let stored = config::load_accounts(&accounts_dir)?;
    let checks = accounts.iter().map(|a| {
        let granted = stored
            .iter()
            .find(|s| s.alias == a.alias)
            .map_or(&[][..], |s| &s.scopes);
        check_account(&hub, a, granted)
    });
    let results = join_all(checks).await;
    for (acc, checks) in accounts.iter().zip(results) {
        let title = match &acc.email {
            Some(e) => format!("{} ({e})", acc.alias),
            None => acc.alias.clone(),
        };
        report.sections.push((title, checks));
    }
    Ok(report)
}
