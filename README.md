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

## Desarrollo

```bash
cargo test          # unit tests (MIME, PKCE, parsing, fechas)
cargo clippy
GMUX_HOME=/tmp/gmux-test gmux list    # usar otro directorio de config
```

Estructura: `auth.rs` (OAuth loopback + PKCE), `config.rs` (almacenamiento), `google.rs` (hub multi-cuenta, refresco de tokens, fan-out en paralelo), `gmail.rs`, `calendar.rs`, `drive.rs`, `mcp.rs` (protocolo MCP por stdio, JSON-RPC).
