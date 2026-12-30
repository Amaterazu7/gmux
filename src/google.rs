//! Hub de cuentas: resuelve alias, mantiene tokens frescos y hace las llamadas HTTP.

use crate::auth;
use crate::config::{self, ClientSecret, StoredAccount};
use anyhow::{bail, Context, Result};
use futures::future::join_all;
use serde_json::{json, Value};
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Mutex;

pub struct Account {
    pub alias: String,
    pub email: Option<String>,
    state: Mutex<StoredAccount>,
}

impl Account {
    pub fn label(&self) -> Value {
        json!({ "alias": self.alias, "email": self.email })
    }
}

/// URLs base de Google. Son configurables para poder probar contra un servidor falso.
pub struct Endpoints {
    pub token: String,
    pub gmail: String,
    pub calendar: String,
    pub drive: String,
    pub sheets: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            token: auth::TOKEN_URL.into(),
            gmail: "https://gmail.googleapis.com/gmail/v1/users/me".into(),
            calendar: "https://www.googleapis.com/calendar/v3".into(),
            drive: "https://www.googleapis.com/drive/v3/files".into(),
            sheets: "https://sheets.googleapis.com/v4/spreadsheets".into(),
        }
    }
}

pub struct Hub {
    http: reqwest::Client,
    secret: ClientSecret,
    accounts_dir: PathBuf,
    pub urls: Endpoints,
    accounts: std::sync::Mutex<Vec<Arc<Account>>>,
}

pub type Query = Vec<(&'static str, String)>;

impl Hub {
    pub fn load() -> Result<Self> {
        Self::new(
            config::load_client_secret()?,
            config::accounts_dir()?,
            Endpoints::default(),
        )
    }

    pub fn new(secret: ClientSecret, accounts_dir: PathBuf, urls: Endpoints) -> Result<Self> {
        let hub = Self {
            http: http_client()?,
            secret,
            accounts_dir,
            urls,
            accounts: std::sync::Mutex::default(),
        };
        hub.accounts()?;
        Ok(hub)
    }

    /// Cuentas configuradas en este momento. Se releen del disco en cada llamada, así las
    /// que se agregan o eliminan con el servidor abierto se ven sin reiniciar Claude.
    pub fn accounts(&self) -> Result<Vec<Arc<Account>>> {
        let stored = config::load_accounts(&self.accounts_dir)?;
        let mut accounts = self.accounts.lock().unwrap_or_else(|e| e.into_inner());
        let updated = stored
            .into_iter()
            .map(|s| {
                // Conservar las que no cambiaron: su mutex evita refrescos simultáneos.
                let known = accounts
                    .iter()
                    .find(|a| a.alias == s.alias && a.email == s.email);
                known.cloned().unwrap_or_else(|| {
                    Arc::new(Account {
                        alias: s.alias.clone(),
                        email: s.email.clone(),
                        state: Mutex::new(s),
                    })
                })
            })
            .collect();
        *accounts = updated;
        Ok(accounts.clone())
    }

    /// Acepta un alias, un email, "all" o vacío (= todas).
    pub fn resolve(&self, selector: &str) -> Result<Vec<Arc<Account>>> {
        let accounts = self.accounts()?;
        if accounts.is_empty() {
            bail!("no hay cuentas configuradas. Agregá una con `gmux add <alias>`");
        }
        let sel = selector.trim();
        if sel.is_empty() || sel.eq_ignore_ascii_case("all") {
            return Ok(accounts);
        }
        let mut out = Vec::new();
        for part in sel.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            let found = accounts.iter().find(|a| {
                a.alias.eq_ignore_ascii_case(part)
                    || a.email
                        .as_deref()
                        .is_some_and(|e| e.eq_ignore_ascii_case(part))
            });
            match found {
                Some(a) if !out.iter().any(|x: &Arc<Account>| Arc::ptr_eq(x, a)) => {
                    out.push(a.clone())
                }
                Some(_) => {}
                None => {
                    let known: Vec<String> = accounts
                        .iter()
                        .map(|a| match &a.email {
                            Some(e) => format!("{} ({e})", a.alias),
                            None => a.alias.clone(),
                        })
                        .collect();
                    bail!(
                        "cuenta desconocida \"{part}\". Disponibles: {}",
                        known.join(", ")
                    );
                }
            }
        }
        Ok(out)
    }

    /// Resuelve exactamente una cuenta (para acciones que no tienen sentido en "all").
    pub fn resolve_one(&self, selector: &str) -> Result<Arc<Account>> {
        let v = self.resolve(selector)?;
        if v.len() != 1 {
            bail!(
                "esta herramienta necesita una sola cuenta; indicá un alias o email en \"account\""
            );
        }
        Ok(v.into_iter().next().unwrap())
    }

    /// Lee la cuenta del disco, que es la fuente de verdad: otro proceso pudo haberla
    /// eliminado (`gmux remove`) o reautorizado (`gmux add`) con el servidor abierto.
    fn stored(&self, acc: &Account) -> Result<StoredAccount> {
        config::load_account(&self.accounts_dir, &acc.alias)?.with_context(|| {
            format!(
                "la cuenta \"{}\" ya no está configurada en gmux; volvé a agregarla con `gmux add {}`",
                acc.alias, acc.alias
            )
        })
    }

    /// Devuelve un access token válido, refrescándolo si hace falta.
    pub async fn token(&self, acc: &Account) -> Result<String> {
        let mut st = acc.state.lock().await;
        loop {
            let disk = self.stored(acc)?;
            if disk.refresh_token != st.refresh_token {
                *st = disk;
            }
            if let Some(t) = &st.access_token {
                if st.expires_at > auth::now() + 60 {
                    return Ok(t.clone());
                }
            }
            let tok = auth::refresh(
                &self.http,
                &self.urls.token,
                &self.secret,
                &st.refresh_token,
            )
            .await
            .with_context(|| format!("cuenta \"{}\"", acc.alias))?;
            // Mientras esperábamos a Google la cuenta pudo eliminarse o reautorizarse:
            // en ese caso no hay que revivirla ni pisar el token nuevo.
            if self.stored(acc)?.refresh_token != st.refresh_token {
                continue;
            }
            st.access_token = Some(tok.access_token.clone());
            st.expires_at = auth::now() + tok.expires_in.unwrap_or(3600);
            if let Some(rt) = tok.refresh_token {
                st.refresh_token = rt;
            }
            if let Err(e) = config::save_account(&self.accounts_dir, &st) {
                eprintln!("gmux: no pude guardar el token de {}: {e}", acc.alias);
            }
            return Ok(tok.access_token);
        }
    }

    async fn send(&self, acc: &Account, req: reqwest::RequestBuilder) -> Result<reqwest::Response> {
        let token = self.token(acc).await?;
        let resp = req.bearer_auth(token).send().await?;
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        let body = resp.text().await.unwrap_or_default();
        let v: Value = serde_json::from_str(&body).unwrap_or_default();
        let msg = v["error"]["message"]
            .as_str()
            .map(String::from)
            .unwrap_or(body);
        let hint = match status.as_u16() {
            401 => " (la sesión expiró; si persiste, corré `gmux add` para esta cuenta)",
            403 if msg.contains("has not been used") || msg.contains("disabled") => {
                " (habilitá esa API en tu proyecto de Google Cloud)"
            }
            403 => " (sin permiso: puede faltar un scope; reautorizá con `gmux add`)",
            _ => "",
        };
        bail!("Google API {status}: {msg}{hint}");
    }

    /// Hace un GET y devuelve el estado y el cuerpo tal cual, sin tratar los 4xx como error.
    pub async fn probe(&self, acc: &Account, url: &str, query: &Query) -> Result<(u16, String)> {
        let token = self.token(acc).await?;
        let req = self.http.get(url).query(query).bearer_auth(token);
        let resp = req.send().await?;
        Ok((resp.status().as_u16(), resp.text().await?))
    }

    pub async fn get_json(&self, acc: &Account, url: &str, query: &Query) -> Result<Value> {
        let resp = self.send(acc, self.http.get(url).query(query)).await?;
        Ok(resp.json().await?)
    }

    pub async fn get_text(&self, acc: &Account, url: &str, query: &Query) -> Result<String> {
        let resp = self.send(acc, self.http.get(url).query(query)).await?;
        Ok(resp.text().await?)
    }

    pub async fn post_json(&self, acc: &Account, url: &str, body: &Value) -> Result<Value> {
        let resp = self.send(acc, self.http.post(url).json(body)).await?;
        Ok(resp.json().await?)
    }

    /// Ejecuta `f` en paralelo para cada cuenta seleccionada.
    /// Con una sola cuenta devuelve `{account, result}`; con varias, una lista,
    /// y los errores de una cuenta no tiran abajo a las demás.
    pub async fn fan_out<'a, F, Fut>(&'a self, selector: &str, f: F) -> Result<Value>
    where
        F: Fn(Arc<Account>) -> Fut,
        Fut: Future<Output = Result<Value>> + 'a,
    {
        let accs = self.resolve(selector)?;
        let futs = accs.iter().cloned().map(|a| {
            let fut = f(a.clone());
            async move { (a, fut.await) }
        });
        let results = join_all(futs).await;
        if results.len() == 1 {
            let (a, r) = results.into_iter().next().unwrap();
            return Ok(json!({ "account": a.label(), "result": r? }));
        }
        Ok(Value::Array(
            results
                .into_iter()
                .map(|(a, r)| match r {
                    Ok(v) => json!({ "account": a.label(), "result": v }),
                    Err(e) => json!({ "account": a.label(), "error": format!("{e:#}") }),
                })
                .collect(),
        ))
    }
}

pub fn http_client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(concat!("gmux/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(60))
        .build()?)
}

/// Recorta un texto a `max` caracteres respetando UTF-8.
pub fn truncate(s: &str, max: usize) -> (String, bool) {
    match s.char_indices().nth(max) {
        Some((i, _)) => (format!("{}…", &s[..i]), true),
        None => (s.to_string(), false),
    }
}
