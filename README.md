# 🏷️ RENDOXAR HQ // AUTO RENAME TOOL V2 MASTER

![Python Version](https://img.shields.io/badge/Python-3.8%2B-ff5500?style=for-the-badge&logo=python&logoColor=white)
![Collision Proof](https://img.shields.io/badge/Collision_Protection-2--PASS-00ff00?style=for-the-badge)
![Undo Engine](https://img.shields.io/badge/Undo_Engine-ACTIVE-00ff00?style=for-the-badge)
![Status](https://img.shields.io/badge/Status-OPERATIONAL-brightgreen?style=for-the-badge)

Ein hochsicheres, kollisionsfreies Python-CLI-Tool zur automatisierten Batch-Umbenennung von Bild- und Mediendateien mit intelligenter Nullen-Formatierung (Leading Zeros) und automatischer Rückgängig-Funktion. Speziell entwickelt für die strukturierte Asset-Pflege des **Rendoxar HQ**.

---

## ⚡ KEY FEATURES (V2 MASTER EDITION)

* **🛡️ 2-Pass Temp-Renaming (Collision Protection):** Verhindert Betriebssystem-Abstürze (`FileExistsError`), indem Dateien in einer geschützten Zwischenphase gepuffert und erst danach final geschrieben werden.
* **↩️ Integrierte Undo-Engine (`rename_history.json`):** Protokolliert jeden Umbenennungsvorgang. Bei Fehlbedienung kann der vorherige Zustand mit einem einzigen Tastendruck wiederhergestellt werden.
* **⌨️ Instant-Keys (Windows Native):** Reagiert über `msvcrt` in der gleichen Millisekunde auf Tastendruck (`j`, `n`) – **kein Enter-Drücken erforderlich**.
* **🎯 Smart Defaults:** Standardisiert Eingaben bei leerem Bestätigen (Dateityp = `webp`, Trennzeichen = `-`, Startnummer = `1`).
* **🔢 Intelligente Nullen-Formatierung:** Berechnet dynamisch die erforderlichen Führenden Nullen basierend auf der Gesamtdateianzahl (z.B. `td2-01.webp` bis `td2-100.webp`).
* **🔒 Whitelist Directory Guard:** Eine fest verdrahtete Pfadprüfung verhindert die versehentliche Ausführung im falschen Systemordner.

---

## 🛠️ INSTALLATION & ANFORDERUNGEN

### 1. Voraussetzungen
* Python 3.8 oder höher muss auf dem System installiert sein (Keine externen Abhängigkeiten erforderlich, nutzt reine Python-Standardbibliotheken).

### 2. Ausführung
Keine Zusatzpakete nötig. Direkt über das Terminal oder per Doppelklick starten:

```bash
python name.py
```

---

## 🚀 BEDIENUNG (HOW TO USE)

1. **Ziel-Pfad anpassen:** Öffne `name.py` und trage deinen gewünschten Arbeitsordner ein:
   ```python
   erlaubter_pfad = r"e:\007 python scripte\2- dateien umbenennen"
   ```
2. **Dateien ablegen:** Kopiere die umzubenennenden Dateien in diesen Pfad.
3. **Skript ausführen:**
   ```bash
   python name.py
   ```
4. **Interaktive Konfiguration:**
   * `[?] Dateityp:` -> z.B. `webp` (oder `Enter` drücken für Standard).
   * `[?] Hauptname:` -> z.B. `td2`.
   * `[?] Trennzeichen:` -> z.B. `-` (oder `Enter` drücken für Standard).
   * `[?] Startnummer:` -> z.B. `1` (oder `Enter` drücken für Standard).
   * `[?] Bestätigung:` -> `j` drücken für Start.

---

## ↩️ UNDO-PROTOKOLL (RÜCKGÄNGIG MACHEN)

Falls eine Umbenennung versehentlich falsch konfiguriert wurde:
1. Starte `name.py` einfach erneut im selben Ordner.
2. Das Skript erkennt automatisch die Datei `rename_history.json`.
3. Es poppt die Abfrage auf: `Möchtest du die LETZTE UMBENENNUNG RÜCKGÄNGIG MACHEN? (j/n)`
4. Drücke `j` – **alle Dateinamen werden sofort in ihren Ursprungszustand zurückversetzt.**

---

## 📜 LIZENZ & CREDITS

Entwickelt von **RendoXar** für das **Rendoxar HQ** Ökosystem. All rights reserved.
