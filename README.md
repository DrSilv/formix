<p align="center"><img src="assets/formix-256.png" width="160" alt="Formix-Logo"></p>

<h1 align="center">Formix</h1>

**USB-Sticks, SD-Karten und externe SSDs formatieren und partitionieren – auch auf Windows on ARM (Snapdragon).**

Viele Partitionsprogramme sind nur für x64 gebaut und laufen auf ARM-Geräten (Surface Pro mit Snapdragon,
Copilot+ PCs) nur in Emulation. Für den Datenträgerzugriff laden sie eigene Treiber, und genau die kann
Windows on ARM nicht laden. Ergebnis: Das Programm startet, aber Formatieren schlägt fehl.

Formix ist eine kleine native `.exe` (ARM64 und x64) ohne Installation und ohne Treiber. Es nutzt die
Speicherverwaltung von Windows selbst (die gleichen Funktionen wie `diskpart` und `Format-Volume`), mit
einer übersichtlichen Oberfläche.

## Funktionen

- Zeigt nur Wechseldatenträger (USB, SD); das Windows-Systemlaufwerk ist immer gesperrt
- **Komplett neu einrichten:** alles löschen, MBR oder GPT, eine Partition, formatieren
- **FAT32, exFAT, NTFS**, inklusive **FAT32 über 32 GB** (was Windows selbst verweigert)
- Einzelne Partitionen formatieren, löschen oder im freien Bereich neu anlegen
- **Tiefenreinigung** für „kaputte“ Sticks: Schreibschutz-Flag entfernen, online schalten, `diskpart clean`
- Alle Aktionen mit Bestätigung und Protokoll

## Download

Unter [Releases](../../releases) die passende Datei laden:

| Gerät | Datei |
|---|---|
| Snapdragon / ARM (Surface Pro X, Pro 9 5G, Pro 11, Laptop 7 …) | `formix-arm64.exe` |
| Intel / AMD | `formix-x64.exe` |

Starten, Windows-Abfrage („Administratorrechte“) bestätigen, fertig.
Windows SmartScreen kann bei unsignierten Programmen warnen: „Weitere Informationen“ → „Trotzdem ausführen“.

## Selbst bauen

```powershell
# Rust: https://rustup.rs  +  Visual Studio Build Tools (C++ für ARM64/x64)
cargo build --release
```

Tests (ohne Adminrechte):

```powershell
$env:FORMIX_NO_MANIFEST = "1"; cargo test
```

## Hinweis

Formatieren löscht Daten unwiderruflich. Formix fragt vor jeder Aktion nach, trotzdem gilt:
Vorher prüfen, ob der richtige Datenträger ausgewählt ist. Nutzung auf eigene Verantwortung (siehe Lizenz).

## Lizenz

MIT
