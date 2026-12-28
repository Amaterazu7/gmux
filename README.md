# gmux: multiple Google accounts in Claude

**English** | [Español](README.es.md)

A local [MCP](https://modelcontextprotocol.io) server written in Rust that connects **multiple Google accounts at once** (Gmail, Calendar, and Drive) to Claude Code or Claude Desktop. Each account is authorized separately under an alias, and every tool takes `account: "personal" | "work" | "all"`.

| Tool | What it does | `all` |
|---|---|---|
| `list_accounts` | Lists account aliases and email addresses | n/a |
| `gmail_search` | Searches using Gmail syntax (`is:unread`, `from:`, `newer_than:7d`…) | ✅ |
| `gmail_read_message` / `gmail_read_thread` | Reads a single email or an entire thread | n/a |
| `gmail_create_draft` | Creates a **draft** (never sends); with `reply_to_message_id` replies in-thread | n/a |
| `calendar_list_calendars` / `calendar_list_events` | Calendars and events, read-only | ✅ |
| `calendar_get_event` | Full details of a single event | n/a |
| `drive_search` | Searches files by name and content | ✅ |
| `drive_read_file` | Reads Docs, Sheets (all tabs), Slides, and text files | n/a |

Tokens are stored **only on your machine** (`~/Library/Application Support/gmux/accounts/*.json`, mode `600`). Nothing goes through third-party servers: `gmux` talks directly to Google's APIs.

## Requirements

| What | Why | How to install (macOS) |
|---|---|---|
| **Rust** (stable, ≥ 1.88) with `cargo` | Build `gmux` | `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \| sh` |
| **git** | Clone the repository | Included with Xcode Command Line Tools: `xcode-select --install` |
| **Google Cloud account** (free) | Create your own OAuth client | <https://console.cloud.google.com/> |
| **Claude Code** and/or **Claude Desktop** | Use the MCP tools | <https://claude.com/download> |
| _Optional:_ `gh` (GitHub CLI) | Clone or push using your GitHub session | `brew install gh` |
| _Optional:_ Node.js | Test the server with MCP Inspector | `brew install node` |

---

## 1. Create the OAuth client in Google Cloud (one-time setup, ~10 min)

1. Go to <https://console.cloud.google.com/> and create a new project, e.g., "gmux".
2. **APIs & Services → Library**: enable these four APIs:
   - Gmail API
   - Google Calendar API
   - Google Drive API
   - Google Sheets API
3. **Google Auth Platform → Branding**: set the app name to "gmux" and add your support email.
4. **Audience**: choose **External** and add all the accounts you plan to connect as *test users*.
5. **Important:** in the same *Audience* section, click **Publish app** to move it to "In production". If you leave it in "Testing", Google expires refresh tokens every 7 days and you would have to re-authorize every week. You don't need to submit the app for verification for personal use: when authorizing, you will see the *"Google hasn't verified this app"* warning — click **Advanced → Go to gmux (unsafe)**.
6. **Clients → Create client → Application type: Desktop app**. Download the JSON file.
7. Save it to the path shown by `gmux path` (on macOS):

   ```bash
   mkdir -p ~/Library/Application\ Support/gmux
   mv ~/Downloads/client_secret_*.json ~/Library/Application\ Support/gmux/client_secret.json
   ```

> **Work accounts (Google Workspace):** your administrator may need to allow the app. If you see "Access blocked" when authorizing, ask your IT admin to approve it.

## 2. Build and install

```bash
git clone https://github.com/Amaterazu7/gmux.git
cd gmux
cargo install --path .        # installs the binary to ~/.cargo/bin/gmux
gmux --version
```

## 3. Add your accounts

```bash
gmux add personal --email your.account@gmail.com
gmux add work     --email you@company.com
gmux list
gmux doctor       # checks the OAuth client, accounts, permissions, and the four APIs
```

`gmux doctor` explains how to fix whatever is missing, and exits with an error code if there is a problem. `gmux check` only verifies the tokens.

Each `add` command opens your browser. Pick the corresponding account and **check all permission boxes**. You can add as many accounts as you want. Use `gmux remove <alias>` to remove one.

## 4. Register with Claude

**Claude Code** (available across all your projects):

```bash
claude mcp add --scope user gmux -- "$HOME/.cargo/bin/gmux" serve
```

Then, inside Claude Code, `/mcp` should show `gmux` connected with 10 tools.

**Claude Desktop**: edit `~/Library/Application Support/Claude/claude_desktop_config.json`:

```json
{
  "mcpServers": {
    "gmux": {
      "command": "/Users/YOUR_USERNAME/.cargo/bin/gmux",
      "args": ["serve"]
    }
  }
}
```

Restart Claude Desktop once. Accounts you add or remove later are picked up without restarting.

## 5. Usage examples

- "What unread emails do I have across all my accounts?"
- "Search *work* for the latest email from Nindar and draft a reply."
- "Show me this week's schedule combining personal and work."
- "Search Drive across all accounts for the budget Sheet and read it."

## Notes and limitations

- **No sending.** The `gmail.compose` scope technically allows sending, but `gmux` exposes no tool to do so: drafts are reviewed and sent manually from Gmail.
- **Calendar and Drive are read-only.** To create events, add the `calendar.events` scope in `src/auth.rs`, add the corresponding tool, and re-run `gmux add` for each account.
- **Sheets:** if the Sheets API is not enabled, `gmux` falls back to exporting only the first tab as CSV and lets you know.
- **If an account fails with `invalid_grant`**, the token was revoked or expired: run `gmux add <alias>` again.
- **To revoke access completely:** <https://myaccount.google.com/permissions>.
- **If used alongside Claude's official Gmail connector**, Claude may pick either one. To target a specific account or force `gmux`, explicitly ask to "use gmux".

## Running for development

```bash
cargo build                         # debug build (target/debug/gmux)
cargo run -- path                   # show configuration paths
cargo run -- list                   # list configured accounts
cargo run -- serve                  # start MCP server (reads JSON-RPC from stdin)
cargo test                          # unit tests + end-to-end tests against a fake Google server
cargo clippy --all-targets -- -D warnings
cargo fmt
cargo install --path .              # install release binary to ~/.cargo/bin/gmux
```

**Use a different configuration directory** (for testing without touching real accounts):

```bash
GMUX_HOME=/tmp/gmux-test cargo run -- list
```

**Test the server manually** (without Claude):

```bash
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' \
  '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_accounts","arguments":{}}}' \
  | gmux serve
```

**Test with MCP Inspector** (web UI to invoke each tool):

```bash
npx @modelcontextprotocol/inspector "$HOME/.cargo/bin/gmux" serve
```

Server logs are written to `stderr`. In Claude Code you can view them with `claude --debug`; in Claude Desktop, check `~/Library/Logs/Claude/mcp-server-gmux.log`.

## Tech stack

- **Language:** Rust (2021 edition), developed and tested with Rust 1.95.
- **Protocol:** [Model Context Protocol](https://modelcontextprotocol.io) over `stdio` transport. Hand-rolled over JSON-RPC 2.0, no SDK.
- **Google APIs:** Gmail API v1, Calendar API v3, Drive API v3, Sheets API v4, and OAuth 2.0 (loopback + PKCE, RFC 7636).
- **CI:** GitHub Actions (`fmt`, `clippy`, `test` on macOS, Linux, and Windows).

| Crate | Purpose |
|---|---|
| `tokio` | Async runtime, stdio, TCP server for OAuth callback |
| `reqwest` (rustls) | HTTP client for Google APIs |
| `serde`, `serde_json` | JSON serialization for MCP protocol and Google responses |
| `clap` | CLI (`add`, `list`, `remove`, `check`, `doctor`, `path`, `serve`) |
| `futures` | Parallel fan-out queries across multiple accounts (`join_all`) |
| `base64`, `sha2`, `rand` | PKCE challenge, OAuth `state`, MIME encoding, and Gmail base64url |
| `url` | Building and parsing URLs and query strings |
| `chrono` | RFC3339 timestamps and local timezone handling for Calendar |
| `dirs` | OS-specific configuration directory paths |
| `anyhow` | Contextual error handling |
| `wiremock` (tests only) | Fake Google server |

## Project structure

```
src/
├── main.rs      CLI entrypoint
├── doctor.rs   `gmux doctor`: checks the setup end to end
├── mcp.rs       MCP server: tools, schemas, dispatch
├── google.rs    multi-account hub: alias resolution, tokens, parallel fan-out
├── auth.rs      OAuth loopback + PKCE, token refresh
├── config.rs    paths, client_secret.json, account storage
├── gmail.rs     search, read, drafts (MIME)
├── calendar.rs  calendars and events
└── drive.rs     search and read (Docs, Sheets, Slides, plain text)
```

Design decisions, current status, and roadmap are documented in [`plan-gmux.md`](plan-gmux.md) (in Spanish).
