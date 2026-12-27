# AGENTS.md — AI Assistant Guide for Maidsync

This file defines the mandatory rules and context for all AI coding assistants (and human contributors) working on **Maidsync**.

## 1. Project Overview & Stack

**Maidsync** is a collaborative co-op P2P on-demand folder-sharing tool (Syncthing-style Device IDs and per-folder friend permissions, where files are transferred only when a friend selects and downloads them; optional upload permission per folder).

- **Core daemon & networking:** Rust single binary (`iroh 1` QUIC P2P + Ed25519 Device ID + NAT traversal/relay via `presets::N0`).
- **Local Web UI:** `axum 0.8` server on default port `8394` (with existing-instance check and automatic free-port fallback), serving embedded single-file `src/ui.html` (no Node/Vite build, no external CDNs).
- **Native dialogs & packaging:** `rfd` OS file/folder picker; Windows installer via Inno Setup (`installer/maidsync.iss`), built automatically by `.github/workflows/release.yml` on tag `v*`.

## 2. Co-op Git, PR, Release & Issue Rules (Mandatory)

- **Always open a Pull Request — never push directly to `main`.** Fetch `origin` and branch from the latest `origin/main` using `feat/<name>`, `fix/<name>`, or `chore/<name>`.
- **Stop at the Pull Request.** Do **not** merge PRs, do **not** create or push Git tags (`v*`), do **not** trigger or publish GitHub Releases, and do **not** wait/block on long CI or release runs unless a human explicitly asks you to do that exact step.
- **Never force-push shared branches** (`main` or another contributor's active branch).
- **Document problems in GitHub Issues.** Record bugs, crashes, and known issues as GitHub Issues and link them in the fixing PR (`Closes #<id>`).
- **Keep PRs small, focused, and reviewable.** Every PR description must include a short summary, exact verification steps, and an honest note on anything skipped or unverified.

## 3. No Mock Data, Safety & Code Discipline (Mandatory)

- **No mock data:** Never commit mock data, demo/placeholder content, fake users/telemetry/stats, or placeholder stubs (`TODO: mock`). Use real state and clean empty states.
- **No secrets or binaries:** Never commit secrets, tokens, API keys, passwords, `secret.key`, local `.env` files, or build/installer outputs (`target/`, `dist/`, `*.exe`).
- **Protect user data & collaborator work:** Never overwrite existing user files/data (downloads/uploads must never silently overwrite) or unrelated collaborator changes without explicit approval.
- **Security & diagnostics by default:** Validate all remote paths with `resolve_safe_path` against traversal/symlink escapes, check friend allowlist and per-folder permissions (`shared_with`, `allow_upload`) on every P2P request, and log fatal errors to `<data-dir>/maidsync.log` rather than failing silently.
- **Smallest complete change:** Avoid unnecessary abstractions, boilerplate, or unrequested features. Ask before adding major dependencies, switching frameworks, or changing architecture.

## 4. Verification & Conventions

Run the relevant checks before opening a PR:

```bash
cargo test
cargo build --release   # or `cargo check --release` if maidsync.exe is currently running
cargo clippy --all-targets -- -D warnings   # if installed
```

- Write code, identifiers, comments, commit messages, PR titles, and Issue titles in **English**.
- Reply to contributors in whatever language they use (e.g., German or English).
