# gmux: varias cuentas de Google en Claude

> **English:** gmux is a local [MCP](https://modelcontextprotocol.io) server written in Rust that lets Claude (Claude Code / Claude Desktop) use **several Google accounts at once** — Gmail (search, read, create drafts; never sends), Calendar (read) and Drive (search/read Docs, Sheets, Slides). Each account is authorized separately under an alias, and every tool takes `account: "<alias>" | "all"`. Tokens never leave your machine. Setup steps below are in Spanish; the commands are the same.

Servidor MCP local, escrito en Rust, que conecta **varias cuentas de Google a la vez** (Gmail, Calendar y Drive) a Claude Code o Claude Desktop. Cada cuenta se autoriza por separado con un alias, y cada herramienta recibe `account: "personal" | "trabajo" | "all"`.

| Herramienta | Qué hace | `all` |
|---|---|---|
| `list_accounts` | Lista alias y emails | n/a |
| `gmail_search` | Busca con la sintaxis de Gmail (`is:unread`, `from:`, `newer_than:7d`…) | ✅ |
| `gmail_read_message` / `gmail_read_thread` | Lee un correo o un hilo completo | n/a |
| `gmail_create_draft` | Crea un **borrador** (nunca envía); con `reply_to_message_id` responde dentro del hilo | n/a |
| `calendar_list_calendars` / `calendar_list_events` / `calendar_get_event` | Agenda, en modo solo lectura | ✅ |
| `drive_search` / `drive_read_file` | Busca y lee Docs, Sheets (todas las hojas), Slides y archivos de texto | ✅ |

Los tokens se guardan **solo en tu máquina** (`~/Library/Application Support/gmux/accounts/*.json`, permisos 600). Nada pasa por servidores de terceros: gmux habla directo con las APIs de Google.

## Requisitos

| Qué | Para qué | Cómo instalarlo (macOS) |
|---|---|---|
| **Rust** (stable, ≥ 1.80) con `cargo` | Compilar gmux | `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \| sh` |
| **git** | Clonar el repo | Viene con las Xcode Command Line Tools: `xcode-select --install` |
| **Cuenta de Google Cloud** (gratis) | Crear tu propio cliente OAuth | <https://console.cloud.google.com/> |
| **Claude Code** y/o **Claude Desktop** | Usar las herramientas | <https://claude.com/download> |
| _Opcional:_ `gh` (GitHub CLI) | Clonar o pushear con tu sesión de GitHub | `brew install gh` |
| _Opcional:_ Node.js | Probar el servidor con MCP Inspector | `brew install node` |

---

## 1. Crear el cliente OAuth en Google Cloud (una sola vez, ~10 min)

1. Entrá a <https://console.cloud.google.com/> y creá un proyecto nuevo, por ejemplo "gmux".
2. **APIs y servicios → Biblioteca**: habilitá estas cuatro APIs:
   - Gmail API
   - Google Calendar API
   - Google Drive API
   - Google Sheets API
3. **Google Auth Platform → Branding**: nombre de la app "gmux" y tu email de soporte.
4. **Audiencia**: elegí tipo **Externo** y agregá como *usuarios de prueba* todas las cuentas que vas a conectar.
5. **Importante:** en la misma sección *Audiencia*, tocá **Publicar app** para pasarla a "En producción". Si la dejás en "Prueba", Google vence los tokens cada 7 días y tendrías que volver a autorizar todas las semanas. No hace falta verificar la app para uso personal: al autorizar vas a ver el aviso *"Google no verificó esta app"*, y tenés que tocar **Avanzado → Ir a gmux**.
6. **Clientes → Crear cliente → Tipo: App de escritorio**. Descargá el JSON.
7. Guardalo en la ruta que muestra `gmux path` (en macOS):

   ```bash
   mkdir -p ~/Library/Application\ Support/gmux
   mv ~/Downloads/client_secret_*.json ~/Library/Application\ Support/gmux/client_secret.json
   ```

> **Cuentas de trabajo (Google Workspace):** puede que el administrador tenga que permitir la app. Si al autorizar te aparece "acceso bloqueado", pedíselo a IT.

## 2. Compilar e instalar

```bash
git clone https://github.com/Amaterazu7/gmux.git
cd gmux
cargo install --path .        # deja el binario en ~/.cargo/bin/gmux
gmux --version
```

## 3. Agregar tus cuentas

```bash
gmux add personal --email tu.cuenta@gmail.com
gmux add trabajo  --email tu@empresa.com
gmux list
gmux check        # verifica que cada cuenta pueda obtener un token
```

Cada `add` abre el navegador. Elegí la cuenta correcta y **tildá todos los permisos**. Podés agregar todas las cuentas que quieras. Con `gmux remove <alias>` borrás una.

## 4. Registrarlo en Claude

**Claude Code** (disponible en todos tus proyectos):

```bash
claude mcp add --scope user gmux -- "$HOME/.cargo/bin/gmux" serve
```

Después, dentro de Claude Code, `/mcp` debería mostrar `gmux` conectado con 10 herramientas.

**Claude Desktop**: editá `~/Library/Application Support/Claude/claude_desktop_config.json`:

```json
{
  "mcpServers": {
    "gmux": {
      "command": "/Users/TU_USUARIO/.cargo/bin/gmux",
      "args": ["serve"]
    }
  }
}
```

Reiniciá Claude Desktop. También tenés que reiniciarlo cada vez que agregues una cuenta nueva.

## 5. Ejemplos de uso

- "¿Qué mails sin leer tengo en todas mis cuentas?"
- "Buscá en *trabajo* el último mail de Nindar y armá un borrador de respuesta."
- "Mostrame la agenda de esta semana de personal y trabajo juntas."
- "Buscá en Drive de todas las cuentas el Sheet de presupuesto y leelo."

## Notas y límites

- **Sin envío.** El scope `gmail.compose` técnicamente permitiría enviar, pero gmux no expone ninguna herramienta para hacerlo: los borradores se revisan y se envían desde Gmail.
- **Calendar y Drive son de solo lectura.** Para crear eventos, agregá el scope `calendar.events` en `src/auth.rs`, sumá la herramienta y volvé a correr `gmux add` en cada cuenta.
- **Sheets:** si la Sheets API no está habilitada, gmux exporta solo la primera hoja como CSV y te avisa.
- **Si una cuenta falla con `invalid_grant`**, el token fue revocado o venció: corré `gmux add <alias>` otra vez.
- **Para revocar el acceso por completo:** <https://myaccount.google.com/permissions>.
- **Si convive con el conector oficial de Gmail en Claude**, Claude puede usar cualquiera de los dos. Para una cuenta concreta, pedí explícitamente "usá gmux".

## Cómo correrlo (desarrollo)

```bash
cargo build                         # compila en modo debug (target/debug/gmux)
cargo run -- path                   # muestra las rutas de configuración
cargo run -- list                   # lista las cuentas
cargo run -- serve                  # inicia el servidor MCP (espera JSON-RPC por stdin)
cargo test                          # tests unitarios (MIME, PKCE, parsing, fechas, esquemas)
cargo clippy --all-targets -- -D warnings
cargo fmt
cargo install --path .              # instala la versión release en ~/.cargo/bin/gmux
```

**Usar otro directorio de configuración** (para pruebas, sin tocar tus cuentas reales):

```bash
GMUX_HOME=/tmp/gmux-test cargo run -- list
```

**Probar el servidor a mano** (sin Claude):

```bash
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' \
  '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_accounts","arguments":{}}}' \
  | gmux serve
```

**Probar con MCP Inspector** (interfaz web para llamar cada herramienta):

```bash
npx @modelcontextprotocol/inspector "$HOME/.cargo/bin/gmux" serve
```

Los logs del servidor salen por stderr. En Claude Code los ves con `claude --debug`; en Claude Desktop, en `~/Library/Logs/Claude/mcp-server-gmux.log`.

## Tecnologías

- **Lenguaje:** Rust (edición 2021), desarrollado y probado con Rust 1.95.
- **Protocolo:** [Model Context Protocol](https://modelcontextprotocol.io), transporte stdio. Implementado a mano sobre JSON-RPC 2.0, sin SDK.
- **APIs de Google:** Gmail API v1, Calendar API v3, Drive API v3, Sheets API v4 y OAuth 2.0 (loopback + PKCE, RFC 7636).
- **CI:** GitHub Actions (`fmt`, `clippy`, `test` en macOS, Linux y Windows).

| Crate | Uso |
|---|---|
| `tokio` | Runtime async, stdio, servidor TCP para el callback de OAuth |
| `reqwest` (rustls) | Cliente HTTP hacia Google |
| `serde`, `serde_json` | JSON: protocolo MCP y respuestas de Google |
| `clap` | CLI (`add`, `list`, `remove`, `check`, `path`, `serve`) |
| `futures` | Consultas en paralelo a varias cuentas (`join_all`) |
| `base64`, `sha2`, `rand` | Desafío PKCE, `state` OAuth, codificación MIME y base64url de Gmail |
| `url` | Construir y parsear URLs y query strings |
| `chrono` | Fechas RFC3339 y hora local para Calendar |
| `dirs` | Ruta de configuración según el sistema operativo |
| `anyhow` | Manejo de errores con contexto |

## Estructura del proyecto

```
src/
├── main.rs      CLI
├── mcp.rs       servidor MCP: herramientas, esquemas, despacho
├── google.rs    hub multi-cuenta: resolución de alias, tokens, fan-out en paralelo
├── auth.rs      OAuth loopback + PKCE, refresh de tokens
├── config.rs    rutas, client_secret.json, almacenamiento de cuentas
├── gmail.rs     búsqueda, lectura, borradores (MIME)
├── calendar.rs  calendarios y eventos
└── drive.rs     búsqueda y lectura (Docs, Sheets, Slides, texto)
```

Las decisiones de diseño, el estado actual y el roadmap están en [`plan-gmux.md`](plan-gmux.md).
