# Plan de gmux

Este documento sirve para retomar el proyecto en otro momento, sea con o sin Claude. Explica qué es gmux, qué decisiones se tomaron y por qué, en qué estado está y cómo seguir. Las instrucciones de instalación y uso están en el [README](README.md).

_Última actualización: 28/12/2026_

---

## 1. Qué es y qué problema resuelve

El conector oficial de Google en Claude (Gmail, Calendar y Drive) **se vincula a una sola cuenta de Google por vez**. Si tenés varias cuentas (personal, trabajo, etc.), hay que desconectar y reconectar cada vez que querés cambiar, o reenviar todo a una sola casilla y perder la separación entre ellas.

**gmux** es un servidor MCP local, escrito en Rust, que:

- autoriza **cada cuenta por separado** y la guarda con un alias (`personal`, `trabajo`…);
- expone a Claude las mismas herramientas para todas las cuentas, con un parámetro `account` que acepta un alias, un email, varios separados por coma o `"all"`;
- con `"all"` consulta todas las cuentas **en paralelo** y devuelve los resultados etiquetados por cuenta. Si una cuenta falla, las demás siguen respondiendo.

Objetivo final: tener las cuentas separadas, pero todas accesibles desde Claude Code y Claude Desktop, y que cualquiera pueda usar el proyecto (repo público).

## 2. Estado actual

| Ítem | Estado |
|---|---|
| Código v0.1.0 (10 herramientas MCP + CLI) | ✅ Escrito |
| Compila sin advertencias (`cargo clippy -D warnings`) | ✅ (Linux, Rust 1.95) |
| Tests unitarios y de punta a punta contra un Google simulado (26) | ✅ Pasan |
| Handshake MCP (`initialize`, `tools/list`, `tools/call`) | ✅ Probado con cuentas falsas |
| Errores aislados por cuenta con `all` | ✅ Probado |
| Prueba contra las APIs reales de Google | ❌ **Pendiente.** Nunca se ejecutó contra Google real |
| Compilado en la Mac (arm64) | ❌ Pendiente |
| Cliente OAuth en Google Cloud | ❌ Pendiente |
| Repo `github.com/Amaterazu7/gmux` | ✅ Publicado |
| CI (GitHub Actions: macOS, Linux, Windows) | ✅ En verde |

**Bugs corregidos**
- _28/12/2026:_ con el servidor abierto, una cuenta eliminada con `gmux remove` volvía a aparecer al refrescar su token, y una reautorizada con `gmux add` perdía el token nuevo. Ahora el archivo en disco es la fuente de verdad.
- _28/12/2026:_ en los borradores, los nombres con acentos de To, Cc y Bcc iban sin codificar (RFC 2047), y los asuntos largos iban en un solo bloque de más de 75 caracteres.
- _28/12/2026:_ `calendar_list_events` con un `time_min` lejano y sin `time_max` pedía un rango al revés. Ahora son 7 días desde `time_min`.
- _27/10/2026:_ al cerrarse stdin con respuestas pendientes, `gmux serve` terminaba antes de escribirlas y entraba en pánico ("JoinHandle polled after completion"). Ahora espera a que terminen todas las tareas (`JoinSet`). Con Claude no pasaba, porque mantiene stdin abierto, pero sí al probar a mano con `printf … | gmux serve`.

El repo local está en `~/Workspace/gmux`, con el remoto `origin` configurado.

## 3. Decisiones tomadas (y por qué)

| # | Decisión | Motivo | Alternativas descartadas |
|---|---|---|---|
| D1 | **Servidor local por stdio**, no remoto | Los tokens nunca salen de la máquina; no hace falta hosting, HTTPS ni OAuth propio del servidor | Servidor remoto (para usarlo también en claude.ai web/móvil): más trabajo y más superficie de ataque |
| D2 | **Rust** | Pedido del usuario; además queda un binario único, rápido y sin runtime | — |
| D3 | **Gmail + Calendar + Drive** | Cubre lo mismo que el conector oficial | Solo Gmail como primera versión |
| D4 | **Gmail: leer y crear borradores, sin envío** | Seguridad: nada sale sin revisión humana | Permitir enviar; solo lectura |
| D5 | **Calendar y Drive en solo lectura** | Primera versión de bajo riesgo; ampliar después | — |
| D6 | **Protocolo MCP implementado a mano** (JSON-RPC por líneas en stdio) en lugar del SDK `rmcp` | El SDK cambiaba seguido de API; a mano son ~150 líneas, sin dependencias extra y fácil de auditar | `rmcp` |
| D7 | **OAuth "App de escritorio" con redirect loopback + PKCE** | Es el flujo que recomienda Google para apps locales; no requiere servidor | Device flow (no soporta los scopes de Gmail) |
| D8 | **Cada usuario crea su propio cliente OAuth** en Google Cloud; el repo no trae credenciales | No se puede publicar un `client_secret` compartido de forma segura ni pasar la verificación de Google para scopes restringidos | Distribuir un cliente propio verificado (requiere auditoría CASA de Google) |
| D9 | **Un solo cliente OAuth para todas las cuentas** del usuario | Simplicidad: cada cuenta solo agrega un refresh token | Un proyecto por cuenta |
| D10 | **App OAuth "En producción" sin verificar** | En modo "Prueba", Google vence los refresh tokens cada 7 días | Mantenerla en Prueba |
| D11 | **Tokens en JSON con permisos 600** en el directorio de configuración del sistema | Simple y multiplataforma | Llavero del sistema (anotado como mejora, ver R1) |
| D12 | **Sheets mediante Sheets API** (todas las hojas, en TSV) con **fallback a CSV** (solo primera hoja) si la API no está habilitada | La exportación de Drive a CSV solo trae la primera hoja | Solo exportar CSV |
| D13 | Scopes: `gmail.readonly`, `gmail.compose`, `calendar.readonly`, `drive.readonly`, `openid`, `email` | Mínimos para lo que hace hoy. `gmail.compose` permite enviar, pero no hay ninguna herramienta que lo haga | `gmail.modify` (más amplio) |
| D14 | **Repo público, licencia MIT**, README bilingüe (resumen en inglés) | La idea es compartirlo | — |
| D15 | Commits con el email `noreply` de GitHub | No exponer el email personal en un repo público | — |
| D16 | `.gitignore` bloquea `client_secret*.json` y `accounts/` | Evitar subir credenciales por error | — |

## 4. Arquitectura

```
Claude Code / Desktop
        │  stdio (JSON-RPC 2.0, un mensaje por línea)
        ▼
   mcp.rs  ── define herramientas, valida argumentos, despacha
        │
   google.rs (Hub) ── resuelve "account" → [cuentas], fan-out en paralelo,
        │              refresca access tokens (mutex por cuenta), maneja errores HTTP
        ├── gmail.rs     buscar, leer mensaje/hilo, MIME y borradores
        ├── calendar.rs  calendarios, eventos, detalle
        └── drive.rs     buscar, exportar Docs/Slides, Sheets API, texto plano
   auth.rs   flujo OAuth (loopback + PKCE), refresh
   config.rs rutas, client_secret.json, accounts/<alias>.json
   doctor.rs revisa cliente OAuth, cuentas, permisos y APIs
   main.rs   CLI: add · list · remove · check · doctor · path · serve
```

- **Configuración:** `~/Library/Application Support/gmux/` en macOS, `~/.config/gmux/` en Linux y `%APPDATA%\gmux\` en Windows. Se puede cambiar con la variable `GMUX_HOME`.
- **Recorrido de una llamada:** `tools/call` → `call_tool` → `Hub::fan_out` (si acepta `all`) → para cada cuenta, `Hub::token` (refresca el token si le quedan menos de 60 s) → API de Google → JSON compacto → respuesta MCP con `isError` si algo falló.
- Cada pedido corre en su propia tarea de tokio, así una consulta lenta no bloquea las demás.

## 5. Cómo se construyó (entorno y herramientas)

- **Desarrollo:** se escribió y probó en un contenedor Linux en la nube de Claude, con Rust 1.95 / Cargo, y después se copió a `~/Workspace/gmux`.
- **Pruebas hechas:** `cargo test`, `cargo clippy --all-targets -- -D warnings`, `cargo fmt` y una sesión MCP simulada con `printf … | gmux serve` usando cuentas falsas.
- **En la Mac del usuario** (Apple Silicon): ya tiene rustup/cargo, git, `gh` (GitHub CLI) e IntelliJ. Todavía **no** se compiló ahí.
- **Dependencias (crates):** ver la sección "Tecnologías" del README.

## 6. Próximos pasos (en orden)

1. [x] **Subir el código.** En `~/Workspace/gmux`: `gh auth setup-git && git push -u origin main`. Otra opción es instalar la app de Claude en GitHub para que Claude pueda pushear.
2. [x] **Verificar la CI** en la pestaña *Actions* del repo. Si falla en Windows o macOS, corregirla.
3. [ ] **Crear el proyecto y el cliente OAuth** en Google Cloud (README §1). Habilitar las 4 APIs y publicar la app en producción.
4. [ ] **Compilar en la Mac:** `cargo install --path .` y después `gmux --version`.
5. [ ] **Agregar las cuentas:** `gmux add personal`, `gmux add trabajo`… y después `gmux doctor`, que dice qué falta.
6. [ ] **Registrarlo en Claude Code:** `claude mcp add --scope user gmux -- "$HOME/.cargo/bin/gmux" serve`. Confirmar con `/mcp`.
7. [ ] **Prueba real (primera vez contra Google).** Recorrer cada herramienta:
   - `list_accounts`
   - `gmail_search` con `all` y `is:unread`
   - `gmail_read_thread`
   - `gmail_create_draft` como respuesta (verificar que quede en el mismo hilo y con acentos bien)
   - `calendar_list_events` con `all` para la semana
   - `drive_search` + `drive_read_file` sobre un Doc y un Sheet con varias hojas
8. [ ] Anotar en este plan los bugs que aparezcan y corregirlos.
9. [ ] Publicar **v0.1.0** como release/tag.

## 7. Roadmap de mejoras

**Prioridad alta**
- **R1. Tokens en el llavero del sistema** (crate `keyring`) en lugar de JSON en disco.
- **R2. Paginación** (`page_token`) en búsquedas de Gmail y Drive y en eventos.
- **R3. Recargar cuentas en caliente**, para no tener que reiniciar Claude después de `gmux add`.
- **R4. Tests de integración** con un servidor HTTP falso (crate `wiremock`). Hecho para tokens, borradores y Calendar; falta Drive y Sheets.
- **R5. Releases con binarios precompilados** (GitHub Actions + `cargo-dist`) y una fórmula de Homebrew, para que otros no necesiten Rust.

**Prioridad media**
- **R6. Calendar con escritura:** `calendar_create_event` y `calendar_respond_to_event`. Requiere el scope `calendar.events`, re-autorizar las cuentas y confirmación explícita.
- **R7. Gmail:** descargar adjuntos (`attachment_id` ya se devuelve), listar y aplicar etiquetas, actualizar y borrar borradores.
- **R8. Drive:** leer PDFs (extraer texto) y crear Docs/Sheets (requiere el scope `drive.file`).
- **R9. Empaquetar como extensión de Claude Desktop** (`.mcpb`) para instalarlo con un clic.
- **R10.** Mejor conversión de HTML a texto (crate `html2text`).

**Ideas**
- Un cliente OAuth distinto por cuenta (útil si un Workspace exige su propio proyecto).
- Modo remoto (HTTP + OAuth) para usarlo desde claude.ai web/móvil (revisar D1).
- README completo en inglés.

## 8. Riesgos y límites conocidos

- **No se probó contra Google real.** Pueden aparecer errores de formato en respuestas que no estaban previstas.
- **Vencimiento de tokens:** si la app OAuth queda en "Prueba", vencen cada 7 días (`invalid_grant`).
- **Cuentas de Google Workspace:** el administrador puede bloquear apps no verificadas.
- **`gmail.compose` es un scope amplio** (permite enviar). La garantía de "no envío" depende del código de gmux, no de Google.
- **Sin paginación:** máximo 50 correos, 250 eventos y 100 archivos por consulta.
- **Hay que reiniciar Claude** después de agregar una cuenta.
- **Convivencia con el conector oficial de Gmail:** Claude puede elegir cualquiera de los dos. Conviene pedir "usá gmux" o desactivar el oficial.
- **Tokens en texto plano** (con permisos 600) hasta implementar R1.

## 9. Cómo retomar con Claude

Abrí Claude Code dentro de `~/Workspace/gmux` y decile algo como:

> "Leé `plan-gmux.md` y el README. Seguimos con el próximo paso pendiente de la sección 6."

Para que Claude pueda pushear y abrir PRs directamente, instalá la app de Claude en GitHub con acceso al repo `gmux`.
