# Maidsync

P2P-Ordnerfreigabe mit On-Demand-Download (ähnlich wie Syncthing, aber Dateien werden erst geladen, wenn ein Freund sie aktiv auswählt — dann startet dein Upload). Läuft direkt übers Internet per `iroh` (QUIC + Ende-zu-Ende-Verschlüsselung + automatischem NAT-Traversal/Relay-Fallback).

## Download & Installation (Windows)

Die fertige Installationsdatei und die portable `.exe` findest du unter den Releases:

- **Installer:** `Maidsync-Setup-<version>.exe` (ohne Admin-Rechte, optional mit Desktop-Symbol & Autostart)
- **Portabel:** `maidsync-windows-x64.exe` (direkt starten, keine Installation nötig)

→ **[Aktuelles Release herunterladen](https://github.com/jomie36/Maidsync/releases/latest)**

## Schnellstart

1. **Maidsync starten** — der Browser öffnet automatisch `http://127.0.0.1:8394` (falls belegt, weicht Maidsync automatisch auf einen freien Port aus).
2. **Geräte-ID austauschen** — ID oben rechts kopieren und beim Freund unter **Freunde → + Freund hinzufügen** eintragen (und umgekehrt).
3. **Ordner freigeben & laden** — Ordner wählen, Freunde anhaken (optional **Upload durch Freunde erlauben** aktivieren). Freunde klicken bei dir auf **Dateien durchsuchen**, wählen Dateien/Ordner und den gewünschten Zielordner aus — der Transfer startet sofort.

## Startoptionen (CLI)

```text
maidsync [--listen 127.0.0.1:8394] [--data-dir <pfad>] [--no-browser]
```

## Selbst bauen

```powershell
cargo test
cargo build --release
```

Die ausführbare Datei liegt danach unter `target\release\maidsync.exe`. Den Windows-Installer baut Inno Setup über `installer\maidsync.iss` (bzw. automatisch per GitHub Actions beim Push eines Tags `v*`).
