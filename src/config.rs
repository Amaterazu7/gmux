//! Rutas de configuración, secreto del cliente OAuth y almacenamiento de cuentas.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Directorio base. Se puede sobreescribir con `GMUX_HOME`.
/// macOS: ~/Library/Application Support/gmux · Linux: ~/.config/gmux · Windows: %APPDATA%\gmux
pub fn config_dir() -> Result<PathBuf> {
    if let Ok(d) = std::env::var("GMUX_HOME") {
        if !d.is_empty() {
            return Ok(PathBuf::from(d));
        }
    }
    let base =
        dirs::config_dir().context("no se encontró el directorio de configuración del sistema")?;
    Ok(base.join("gmux"))
}

pub fn accounts_dir() -> Result<PathBuf> {
    Ok(config_dir()?.join("accounts"))
}

pub fn client_secret_path() -> Result<PathBuf> {
    Ok(config_dir()?.join("client_secret.json"))
}

#[derive(Debug, Clone, Deserialize)]
pub struct ClientSecret {
    pub client_id: String,
    pub client_secret: String,
}

#[derive(Deserialize)]
struct ClientSecretFile {
    installed: Option<ClientSecret>,
    web: Option<ClientSecret>,
}

pub fn load_client_secret() -> Result<ClientSecret> {
    let path = client_secret_path()?;
    let raw = std::fs::read_to_string(&path).with_context(|| {
        format!(
            "no pude leer {}. Descargá el JSON del cliente OAuth (tipo \"App de escritorio\") \
             desde Google Cloud Console y guardalo en esa ruta",
            path.display()
        )
    })?;
    let f: ClientSecretFile = serde_json::from_str(&raw).context("client_secret.json inválido")?;
    f.installed
        .or(f.web)
        .context("client_secret.json no tiene la sección \"installed\" (¿creaste un cliente de tipo App de escritorio?)")
}

/// Lo que se guarda en disco por cada cuenta.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredAccount {
    pub alias: String,
    #[serde(default)]
    pub email: Option<String>,
    pub refresh_token: String,
    #[serde(default)]
    pub access_token: Option<String>,
    /// Epoch en segundos.
    #[serde(default)]
    pub expires_at: u64,
    #[serde(default)]
    pub scopes: Vec<String>,
}

pub fn validate_alias(alias: &str) -> Result<()> {
    if alias.is_empty()
        || alias.len() > 32
        || !alias
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        bail!("alias inválido: usá letras, números, '-' o '_' (máx. 32 caracteres)");
    }
    if alias.eq_ignore_ascii_case("all") {
        bail!("\"all\" está reservado para consultar todas las cuentas");
    }
    Ok(())
}

fn account_path(alias: &str) -> Result<PathBuf> {
    Ok(accounts_dir()?.join(format!("{alias}.json")))
}

fn ensure_private_dir(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(dir)?;
    Ok(())
}

fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(data)?;
    }
    #[cfg(not(unix))]
    std::fs::write(path, data)?;
    Ok(())
}

pub fn save_account(acc: &StoredAccount) -> Result<()> {
    validate_alias(&acc.alias)?;
    ensure_private_dir(&config_dir()?)?;
    ensure_private_dir(&accounts_dir()?)?;
    let path = account_path(&acc.alias)?;
    let tmp = path.with_extension("json.tmp");
    write_private(&tmp, &serde_json::to_vec_pretty(acc)?)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

pub fn load_accounts() -> Result<Vec<StoredAccount>> {
    let dir = accounts_dir()?;
    let mut out = Vec::new();
    let entries = match std::fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(e.into()),
    };
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let raw = std::fs::read_to_string(&path)?;
        match serde_json::from_str::<StoredAccount>(&raw) {
            Ok(a) => out.push(a),
            Err(e) => eprintln!("gmux: ignorando {} ({e})", path.display()),
        }
    }
    out.sort_by(|a, b| a.alias.cmp(&b.alias));
    Ok(out)
}

pub fn remove_account(alias: &str) -> Result<bool> {
    validate_alias(alias)?;
    let path = account_path(alias)?;
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}
