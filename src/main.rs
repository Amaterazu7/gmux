//! gmux — multiplexor MCP de cuentas de Google para Claude.

mod auth;
mod calendar;
mod config;
mod doctor;
mod drive;
mod gmail;
mod google;
mod mcp;
#[cfg(test)]
mod tests;

use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "gmux",
    version,
    about = "Varias cuentas de Google (Gmail, Calendar, Drive) en un solo servidor MCP"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Autoriza una cuenta de Google y la guarda con un alias (p. ej. personal, trabajo)
    Add {
        alias: String,
        /// Email para preseleccionar la cuenta en la pantalla de Google
        #[arg(long)]
        email: Option<String>,
    },
    /// Lista las cuentas configuradas
    List,
    /// Elimina una cuenta (borra su token local)
    Remove { alias: String },
    /// Verifica que cada cuenta pueda obtener un token
    Check,
    /// Revisa el cliente OAuth, las cuentas, los permisos y las APIs, y dice cómo arreglarlos
    Doctor,
    /// Muestra dónde se guarda la configuración
    Path,
    /// Inicia el servidor MCP por stdio (lo usa Claude)
    Serve,
}

#[tokio::main]
async fn main() {
    if let Err(e) = run().await {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    match Cli::parse().cmd {
        Cmd::Add { alias, email } => {
            config::validate_alias(&alias)?;
            let secret = config::load_client_secret()?;
            let http = google::http_client()?;
            let acc = auth::login(&http, &secret, &alias, email.as_deref()).await?;
            config::save_account(&config::accounts_dir()?, &acc)?;
            let missing: Vec<&str> = auth::SCOPES
                .iter()
                .filter(|s| s.starts_with("https://") && !acc.scopes.iter().any(|g| g == *s))
                .copied()
                .collect();
            println!(
                "✔ Cuenta \"{}\" guardada ({})",
                acc.alias,
                acc.email.as_deref().unwrap_or("email desconocido")
            );
            if !missing.is_empty() {
                println!(
                    "⚠ No se otorgaron estos permisos (tildalos todos al autorizar):\n  {}",
                    missing.join("\n  ")
                );
            }
            println!("Si Claude ya está usando gmux, puede usarla desde ahora, sin reiniciar.");
        }
        Cmd::List => {
            let accs = config::load_accounts(&config::accounts_dir()?)?;
            if accs.is_empty() {
                println!("No hay cuentas. Agregá una con: gmux add <alias>");
            }
            for a in accs {
                println!("{:<16} {}", a.alias, a.email.as_deref().unwrap_or("-"));
            }
        }
        Cmd::Remove { alias } => {
            if config::remove_account(&config::accounts_dir()?, &alias)? {
                println!("✔ Cuenta \"{alias}\" eliminada. Para revocar el acceso también en Google: https://myaccount.google.com/permissions");
            } else {
                println!("No existe la cuenta \"{alias}\"");
            }
        }
        Cmd::Check => {
            let hub = google::Hub::load()?;
            let accounts = hub.accounts()?;
            if accounts.is_empty() {
                println!("No hay cuentas configuradas.");
            }
            for a in &accounts {
                match hub.token(a).await {
                    Ok(_) => println!("✔ {:<16} {}", a.alias, a.email.as_deref().unwrap_or("-")),
                    Err(e) => println!("✘ {:<16} {e:#}", a.alias),
                }
            }
        }
        Cmd::Doctor => {
            let report = doctor::run(
                &config::client_secret_path()?,
                config::accounts_dir()?,
                google::Endpoints::default(),
            )
            .await?;
            println!("{report}");
            if report.failures() > 0 {
                std::process::exit(1);
            }
        }
        Cmd::Path => {
            println!("Configuración:   {}", config::config_dir()?.display());
            println!(
                "Cliente OAuth:   {}",
                config::client_secret_path()?.display()
            );
            println!("Cuentas:         {}", config::accounts_dir()?.display());
        }
        Cmd::Serve => {
            let hub = google::Hub::load()?;
            mcp::serve(hub).await?;
        }
    }
    Ok(())
}
