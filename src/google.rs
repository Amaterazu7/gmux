//! Hub de cuentas: resuelve alias, mantiene tokens frescos y hace las llamadas HTTP.

use crate::auth;
use crate::config::{self, ClientSecret, StoredAccount};
use anyhow::{bail, Context, Result};
use futures::future::join_all;
use serde_json::{json, Value};
use std::future::Future;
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

pub struct Hub {
    http: reqwest::Client,
    secret: ClientSecret,
    accounts: Vec<Arc<Account>>,
}

pub type Query = Vec<(&'static str, String)>;

impl Hub {
    pub fn load() -> Result<Self> {
        let secret = config::load_client_secret()?;
        let accounts = config::load_accounts()?
            .into_iter()
            .map(|s| {
                Arc::new(Account {
                    alias: s.alias.clone(),
                    email: s.email.clone(),
                    state: Mutex::new(s),
                })
            })
            .collect();
        Ok(Self {
            http: http_client()?,
            secret,
            accounts,
        })
    }

    pub fn accounts(&self) -> &[Arc<Account>] {
        &self.accounts
    }

    /// Acepta un alias, un email, "all" o vacío (= todas).
    pub fn resolve(&self, selector: &str) -> Result<Vec<Arc<Account>>> {
        if self.accounts.is_empty() {
            bail!(
                "no hay cuentas configuradas. Agregá una con `gmux add <alias>` y reiniciá Claude"
            );
        }
        let sel = selector.trim();
        if sel.is_empty() || sel.eq_ignore_ascii_case("all") {
            return Ok(self.accounts.clone());
        }
        let mut out = Vec::new();
        for part in sel.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            let found = self.accounts.iter().find(|a| {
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
                    let known: Vec<String> = self
                        .accounts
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

    /// Devuelve un access token válido, refrescándolo si hace falta.
    pub async fn token(&self, acc: &Account) -> Result<String> {
        let mut st = acc.state.lock().await;
        if let Some(t) = &st.access_token {
            if st.expires_at > auth::now() + 60 {
                return Ok(t.clone());
            }
        }
        let tok = auth::refresh(&self.http, &self.secret, &st.refresh_token)
            .await
            .with_context(|| format!("cuenta \"{}\"", acc.alias))?;
        st.access_token = Some(tok.access_token.clone());
        st.expires_at = auth::now() + tok.expires_in.unwrap_or(3600);
        if let Some(rt) = tok.refresh_token {
            st.refresh_token = rt;
        }
        if let Err(e) = config::save_account(&st) {
            eprintln!("gmux: no pude guardar el token de {}: {e}", acc.alias);
        }
        Ok(tok.access_token)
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
