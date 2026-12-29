# Maidsync

P2P-Ordnerfreigabe mit On-Demand-Download (ähnlich wie Syncthing, aber Dateien werden erst geladen, wenn ein Freund sie aktiv auswählt — dann startet dein Upload). Läuft direkt übers Internet per `iroh` (QUIC + Ende-zu-Ende-Verschlüsselung + automatischem NAT-Traversal/Relay-Fallback) mit einer ressourcensparenden, nativen Windows-Oberfläche (`eframe`/`egui`).

## Download & Installation (Windows)

Die fertige Installationsdatei und die portable `.exe` findest du unter den Releases:

- **Installer:** `Maidsync-Setup-<version>.exe` (ohne Admin-Rechte, optional mit Desktop-Symbol & Autostart)
- **Portabel:** `maidsync-windows-x64.exe` (direkt starten, keine Installation nötig)

→ **[Aktuelles Release herunterladen](https://github.com/jomie36/Maidsync/releases/latest)**

## Schnellstart

1. **Maidsync starten** — das native Maidsync-Fenster öffnet sich direkt (kein Browser nötig). Ein Klick auf das Taskleisten-/Tray-Symbol bringt das Fenster jederzeit wieder nach vorn; beim Schließen läuft Maidsync ressourcensparend im Hintergrund weiter.
2. **Einladungs-Code austauschen** — Code unten links kopieren und beim Freund unter **Freunde → + Freund hinzufügen** eintragen (und umgekehrt).
3. **Ordner freigeben & laden** — Ordner wählen, Freunde oder Gruppen anhaken (optional **Upload durch Freunde erlauben** aktivieren). Freunde klicken bei dir auf **Explorer öffnen**, wählen Dateien/Ordner (inkl. Vorschau & Drag-and-Drop-Upload) und den gewünschten Zielordner aus — der Transfer startet sofort.

## Startoptionen (CLI)

```text
maidsync [--data-dir <pfad>] [--minimized] [--no-tray]
```

## Selbst bauen

```powershell
cargo test
cargo build --release
```

Die ausführbare Datei liegt danach unter `target\release\maidsync.exe`. Den Windows-Installer baut Inno Setup über `installer\maidsync.iss` (bzw. automatisch per GitHub Actions beim Push eines Tags `v*`).
