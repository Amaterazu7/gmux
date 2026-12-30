//! Flujo OAuth 2.0 para apps de escritorio (loopback + PKCE) y refresco de tokens.

use crate::config::{ClientSecret, StoredAccount};
use anyhow::{anyhow, bail, Context, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rand::RngCore;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

/// Permisos pedidos: leer correo + crear borradores, leer calendario y Drive.
/// Nota: gmail.compose técnicamente permite enviar, pero gmux no expone ninguna herramienta de envío.
pub const SCOPES: &[&str] = &[
    "openid",
    "email",
    "https://www.googleapis.com/auth/gmail.readonly",
    "https://www.googleapis.com/auth/gmail.compose",
    "https://www.googleapis.com/auth/calendar.readonly",
    "https://www.googleapis.com/auth/drive.readonly",
];

const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
pub const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const USERINFO_URL: &str = "https://openidconnect.googleapis.com/v1/userinfo";

#[derive(Deserialize)]
pub struct TokenResponse {
    pub access_token: String,
    #[serde(default)]
    pub expires_in: Option<u64>,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn random_token(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    URL_SAFE_NO_PAD.encode(buf)
}

fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// Autoriza una cuenta nueva abriendo el navegador. Devuelve la cuenta lista para guardar.
pub async fn login(
    http: &reqwest::Client,
    secret: &ClientSecret,
    alias: &str,
    login_hint: Option<&str>,
) -> Result<StoredAccount> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .context("no pude abrir un puerto local")?;
    let port = listener.local_addr()?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}");

    let verifier = random_token(48);
    let state = random_token(24);

    let mut url = Url::parse(AUTH_URL)?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("client_id", &secret.client_id)
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("response_type", "code")
            .append_pair("scope", &SCOPES.join(" "))
            .append_pair("access_type", "offline")
            .append_pair("prompt", "consent select_account")
            .append_pair("code_challenge", &pkce_challenge(&verifier))
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", &state);
        if let Some(h) = login_hint {
            q.append_pair("login_hint", h);
        }
    }

    eprintln!("\nAbrí este enlace e iniciá sesión con la cuenta que querés asociar a \"{alias}\":\n\n{url}\n");
    try_open_browser(url.as_str());

    let code = tokio::time::timeout(Duration::from_secs(300), wait_for_code(&listener, &state))
        .await
        .map_err(|_| anyhow!("se agotó el tiempo de espera (5 min) para la autorización"))??;

    let resp = http
        .post(TOKEN_URL)
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("client_id", secret.client_id.as_str()),
            ("client_secret", secret.client_secret.as_str()),
            ("redirect_uri", redirect_uri.as_str()),
            ("code_verifier", verifier.as_str()),
        ])
        .send()
        .await?;
    let tok: TokenResponse = parse_token_response(resp).await?;
    let refresh_token = tok
        .refresh_token
        .clone()
        .context("Google no devolvió refresh_token; revocá el acceso de la app en myaccount.google.com/permissions y reintentá")?;

    let email = fetch_email(http, &tok.access_token).await.ok();

    Ok(StoredAccount {
        alias: alias.to_string(),
        email,
        refresh_token,
        access_token: Some(tok.access_token),
        expires_at: now() + tok.expires_in.unwrap_or(3600),
        scopes: tok
            .scope
            .map(|s| s.split_whitespace().map(String::from).collect())
            .unwrap_or_default(),
    })
}

/// Pide un access token nuevo usando el refresh token.
pub async fn refresh(
    http: &reqwest::Client,
    token_url: &str,
    secret: &ClientSecret,
    refresh_token: &str,
) -> Result<TokenResponse> {
    let resp = http
        .post(token_url)
        .form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("client_id", secret.client_id.as_str()),
            ("client_secret", secret.client_secret.as_str()),
        ])
        .send()
        .await?;
    parse_token_response(resp).await
}

async fn parse_token_response(resp: reqwest::Response) -> Result<TokenResponse> {
    let status = resp.status();
    let body = resp.text().await?;
    if !status.is_success() {
        let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
        let err = v["error"].as_str().unwrap_or("");
        let desc = v["error_description"].as_str().unwrap_or(&body);
        if err == "invalid_grant" {
            bail!("el token fue revocado o venció (invalid_grant: {desc}). Volvé a autorizar la cuenta con `gmux add <alias>`");
        }
        bail!("error de OAuth ({status}): {err} {desc}");
    }
    serde_json::from_str(&body).context("respuesta de token inválida")
}

async fn fetch_email(http: &reqwest::Client, access_token: &str) -> Result<String> {
    let v: serde_json::Value = http
        .get(USERINFO_URL)
        .bearer_auth(access_token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    v["email"]
        .as_str()
        .map(String::from)
        .context("sin email en userinfo")
}

async fn wait_for_code(listener: &TcpListener, expected_state: &str) -> Result<String> {
    loop {
        let (mut sock, _) = listener.accept().await?;
        let mut buf = vec![0u8; 16 * 1024];
        let n = sock.read(&mut buf).await.unwrap_or(0);
        let req = String::from_utf8_lossy(&buf[..n]);
        let path = req
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .unwrap_or("/");
        let url = Url::parse(&format!("http://127.0.0.1{path}"))?;
        let params: HashMap<String, String> = url.query_pairs().into_owned().collect();

        if params.is_empty() {
            // favicon u otra petición del navegador
            let _ = respond(&mut sock, 404, "No encontrado").await;
            continue;
        }
        if let Some(err) = params.get("error") {
            let _ = respond(
                &mut sock,
                400,
                &format!("Autorización cancelada: {err}. Podés cerrar esta pestaña."),
            )
            .await;
            bail!("autorización rechazada: {err}");
        }
        if params.get("state").map(String::as_str) != Some(expected_state) {
            let _ = respond(&mut sock, 400, "Estado OAuth inválido.").await;
            bail!("el parámetro state no coincide (posible CSRF); reintentá");
        }
        if let Some(code) = params.get("code") {
            let _ = respond(
                &mut sock,
                200,
                "Listo ✅ Cuenta autorizada en gmux. Ya podés cerrar esta pestaña.",
            )
            .await;
            return Ok(code.clone());
        }
        let _ = respond(&mut sock, 400, "Respuesta inesperada.").await;
    }
}

async fn respond(sock: &mut tokio::net::TcpStream, status: u16, msg: &str) -> std::io::Result<()> {
    let body = format!(
        "<!doctype html><meta charset=utf-8><title>gmux</title>\
         <body style=\"font-family:system-ui;padding:3rem;text-align:center\"><h2>{msg}</h2></body>"
    );
    let reason = if status == 200 { "OK" } else { "Error" };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    sock.write_all(head.as_bytes()).await?;
    sock.write_all(body.as_bytes()).await?;
    sock.shutdown().await
}

fn try_open_browser(url: &str) {
    use std::process::{Command, Stdio};
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg(url);
        c
    };
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = Command::new("rundll32");
        c.args(["url.dll,FileProtocolHandler", url]);
        c
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(url);
        c
    };
    let _ = cmd.stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_rfc7636_vector() {
        // Vector de ejemplo del RFC 7636, apéndice B.
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }
}
