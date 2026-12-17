<div align="center">

<img src="assets/readme-banner.svg" alt="RenameXar — by RendoXar" width="100%">

**Präzise und nachvollziehbare Stapelumbenennungen.**

**Verfügbar** · Windows x64 · Rust · GPL-3.0-only

[Downloads](https://github.com/RendoXar/RenameXar/releases/latest) · [Quellcode](https://github.com/RendoXar/RenameXar) · [Fehler melden](https://github.com/RendoXar/RenameXar/issues) · [Xar-Familie](https://github.com/RendoXar#02--xar-utility-family)

[English](README.md) · [Deutsch](README.de.md)

</div>

<img src="https://raw.githubusercontent.com/RendoXar/RendoXar/cc385fab7f50333fc9a7cc13e6bb49c7e1f57584/assets/section-divider.svg" alt="" width="100%">

<a name="überblick"></a>

## 01 / Überblick

RenameXar ist ein eigenständiges, vollständig portables Windows-x64-Werkzeug zur Organisation von Dateinamen. Regeln kombinieren, alte und geplante Namen in der Live-Vorschau vergleichen, den ausgewählten Auftrag prüfen und die Umbenennung ausdrücklich bestätigen. Dateien bleiben in ihrem ursprünglichen Ordner; ihre Inhalte werden nicht verarbeitet.

**Veröffentlicht: [RenameXar 0.1.0 — Initial Release](https://github.com/RendoXar/RenameXar/releases/tag/v0.1.0).** Die erste funktionsfähige Version nutzt die kompakte SEAMLESS-Arbeitsfläche (ursprünglich XAR DESIGN MASTER 1.0), Rust und Slint 1.17.1 mit Software-Rendering. Die veröffentlichte Oberfläche ist eine produktspezifische Referenz im freigegebenen [XAR DESIGN MASTER 1.1 — SLINT REVISION](https://github.com/RendoXar/RendoXar/blob/main/docs/XAR-SEAMLESS-UI.md); daraus folgt keine neue native Abnahme. Keine weitere Xar-Anwendung, kein Launcher und kein Hintergrunddienst erforderlich.

<a name="geplante-funktionen"></a>
<a name="funktionen"></a>

## 02 / Funktionen

| Bereich | Möglichkeiten |
| --- | --- |
| 📂 **Import** | Dateien und Ordner, Duplikatvermeidung, Auswahl und rein visueller Filter |
| 🔗 **Regelketten** | 13 kombinierbare Regeltypen; Regeln anordnen und aktivieren, Neuberechnung aus dem Originalnamen |
| 🔢 **Nummerierung und Vorlagen** | Stapelnummerierung, wiederverwendbare Namensvorlagen und geschützte Dateiendungen bis zur ausdrücklichen Bearbeitung |
| ↕️ **Reihenfolge** | Natürliche und metadatenbasierte Sortierung; manuelle Zielnamen |
| 🔎 **Live-Vorschau** | Original- und Zielnamen nebeneinander, mit Prüfung vor der Ausführung |
| ⚙️ **Profile** | Wiederverwendbare Regelprofile und kompakter Regeleditor |
| 🛡️ **Sicherheit und Verlauf** | Ausdrückliche Bestätigung, kein Überschreiben, dauerhafter Auftragsverlauf und geprüfte Wiederherstellung |
| ⚡ **Ressourcenschonende Oberfläche** | Software-Rendering, virtualisierte Zeilen und vorübergehend isolierte native Datei-/Ordner-/Profildialoge |
| 🌐 **Sprache** | Deutsche und englische Oberfläche |

<a name="arbeitsablauf"></a>

## 03 / Arbeitsablauf

1. **Import:** Dateien oder Ordner hinzufügen und die umzubenennenden Einträge auswählen. Ein Filter ändert die Ansicht, nicht die zugrunde liegende Auswahl; den gesamten ausgewählten Auftrag prüfen.
2. **Regeln:** Regelkette anordnen und Live-Vorschau kontrollieren. Vollständige Namensvorlagen ersetzen den vorherigen Basisnamen; Präfixe und Suffixe nach einer Vorlage anordnen, wenn sie erhalten bleiben sollen.
3. **Auftrag prüfen:** Zielnamen, Quellen, Ziele und Konflikte prüfen. Konflikte ausdrücklich lösen, bevor der konkrete Auftrag bestätigt wird.
4. **Umbenennen:** Erst nach ausdrücklicher Bestätigung starten; bei Bedarf an sicheren Operationsgrenzen abbrechen.
5. **Verlauf und Wiederherstellung:** Abgeschlossene Aufträge prüfen und eine verfügbare geprüfte Wiederherstellung ausdrücklich bestätigen.

<img src="https://raw.githubusercontent.com/RendoXar/RendoXar/cc385fab7f50333fc9a7cc13e6bb49c7e1f57584/assets/section-divider.svg" alt="" width="100%">

<a name="download-und-bedienung"></a>

## 04 / Download und Bedienung

Windows-x64-ZIP aus dem [aktuellen Release](https://github.com/RendoXar/RenameXar/releases/latest) herunterladen. SHA-256-Prüfsumme mit `SHA256SUMS.txt` vergleichen, in einen beschreibbaren Ordner entpacken und `RenameXar.exe` starten.

Kein Installer und keine separate Rust-Laufzeitumgebung erforderlich. Pakete aus vertrauenswürdigen Quellen prüfen; eine passende Prüfsumme bestätigt die Integrität, nicht eine Herausgebersignatur.

Prüfsumme mit PowerShell ermitteln:

```powershell
Get-FileHash -LiteralPath '.\YOUR-DOWNLOADED-FILE.zip' -Algorithm SHA256
```

`YOUR-DOWNLOADED-FILE.zip` durch den tatsächlichen Namen der heruntergeladenen ZIP ersetzen.

<a name="sicherheit"></a>

## 05 / Sichere Umbenennung und Wiederherstellung

RenameXar prüft die ausgewählten Ziele gegen vorhandene Ordnereinträge, auch gegen nicht importierte Dateien. Quellidentität, Zielnamen, Berechtigungen und native Pfadgrenzen werden vor der Umbenennung geprüft. Vorhandene Dateien werden nicht absichtlich überschrieben; es gibt keinen pfadbasierten Überschreib-Fallback. Änderungen nur der Groß-/Kleinschreibung, Namenswechsel und Zyklen verwenden bei Bedarf temporäre Namen.

Vor Dateiänderungen wird ein dauerhaftes Wiederherstellungsjournal geschrieben. Bei Fehler oder Abbruch stoppt der Auftrag an einer sicheren Grenze; offene Wiederherstellungen blockieren neue Umbenennungen. Wiederherstellung und Rückgängig-Funktion werden vom Anwender bestätigt und erneut geprüft, auch nach einem Neustart. Mehrdeutige Einträge bleiben erhalten, statt geraten oder stillschweigend verworfen zu werden.

**Grenzen:** Ein Stapel ist keine atomare Dateisystemtransaktion. Externe Änderungen, fehlende Berechtigungen oder beschädigte Einträge können eine Wiederherstellung verhindern. Dateien nicht gleichzeitig anderweitig bearbeiten oder verschieben. Wichtige Dateien sichern. Der Verlauf ist keine Sicherung der Dateiinhalte; Journalprüfsummen erkennen Beschädigungen, nicht böswillige Manipulationen.

<a name="aktualisierungen"></a>

## 06 / Aktualisierungen

Der optionale integrierte Updater prüft veröffentlichte GitHub-Releases. Er kontrolliert die konkrete Update-Datei und ihre SHA-256-Prüfsumme, bereitet das Update lokal vor und erfordert ausdrückliche Zustimmung zur Installation. Eine Wiederherstellungskopie bleibt bis zur Startbestätigung erhalten. Laut Produktvertrag sind Updates während eines Auftrags oder einer offenen Wiederherstellung gesperrt.

Die praktische Live-Update- und Rollback-Abnahme steht noch aus; der Projektinhaber hat sie auf die nächste Version verschoben. Automatisierte Updater-Tests bestätigen nicht den öffentlichen Updatepfad.

<a name="lokale-daten-und-datenschutz"></a>

## 07 / Lokale Daten und Datenschutz

Keine Konten, Telemetrie oder Cloud-Dateiverarbeitung. Anwendungseigene dauerhafte Daten liegen neben der EXE:

| Pfad | Zweck |
| --- | --- |
| `data/settings.json` | Einstellungen und wiederverwendbare Profile |
| `data/history/` | Abgeschlossene Aufträge; standardmäßig 20, wählbar 20/50/100 |
| `data/recovery/` | Offene Wiederherstellungseinträge, niemals automatisch entfernt |

Kein AppData-Ausweichpfad, keine anwendungseigenen Registry-Einträge, dauerhaften Caches oder Hintergrunddienste. Vor Umbenennungen muss der Journalspeicher beschreibbar sein. EXE und Daten zusammen aufbewahren; ein Wechsel auf einen anderen Rechner kann die Prüfung der Dateiidentitäten beeinflussen. Windows selbst kann systemeigene Spuren hinterlassen. Optionale Updateprüfungen kontaktieren GitHub.

<img src="https://raw.githubusercontent.com/RendoXar/RendoXar/cc385fab7f50333fc9a7cc13e6bb49c7e1f57584/assets/section-divider.svg" alt="" width="100%">

<a name="technik"></a>
<a name="aus-dem-quellcode-bauen"></a>

## 08 / Aus dem Quellcode bauen

Voraussetzungen: Rust **1.100.1** (festgelegte Toolchain), Windows-MSVC-Toolchain und Visual Studio C++ Build Tools einschließlich Windows SDK. Die eingecheckte `Cargo.lock` fixiert die Auflösung der Abhängigkeiten.

```powershell
cargo test --locked
cargo build --locked --release
```

Programmdatei: `target/release/renamexar.exe`. Der [Windows-Prüfworkflow](https://github.com/RendoXar/RenameXar/actions/workflows/windows-build.yml) läuft nur bei gezielten Build-Anforderungen; die Veröffentlichung erfolgt separat.

<a name="projektstatus"></a>

## 09 / Qualität und Abnahme

| Nachweis | Bestätigtes Ergebnis |
| --- | --- |
| [Praktisch geprüfter Basisbuild](https://github.com/RendoXar/RenameXar/actions/runs/49928866255) | 53/53 automatisierte Tests, Strict Clippy und portables Paket |
| [Geprüfter Release-Codebuild](https://github.com/RendoXar/RenameXar/actions/runs/49936920657) | 55/55 automatisierte Tests, Strict Clippy, Rustfmt, festgeschriebener Software-Rendering-Abhängigkeitsgraph und portables Paket |
| Praktische Basisabnahme | 12/12 und 29/29 Umbenennungen und Wiederherstellungen; weiterer Umbenennungsauftrag mit 150 Dateien vom Projektinhaber bestätigt |
| Beobachtete Speicheranzeige der Basis im Leerlauf | Rund 6,1 MB im Windows-Task-Manager; weder Private Commit noch Spitzenverbrauch oder garantierte Anforderung |

Die praktische Normalnutzungsabnahme gilt für den früheren erfolgreichen Basisbuild. Der spätere UI- und Zeitstempel-Korrekturstand bestand die automatisierten Prüfungen; die dokumentierte kurze native UI-/Icon- und Umbenennungs-/Wiederherstellungsprüfung ist jedoch nicht bestätigt. Live-Updater-Abnahme, vollständige DPI-/Sprach-/Dateisystemabdeckung und Belastungsbenchmarks sind nicht nachgewiesen. Die öffentliche Veröffentlichung belegt diese Prüfungen nicht.

Siehe [Produktspezifikation (Englisch)](docs/PRODUCT-SPECIFICATION.md) für den freigegebenen Produktvertrag und den [Implementierungs- und Abnahmenachweis (Englisch)](docs/RENAMEXAR-0.1.0-ACCEPTANCE.md) für Belege und verbleibende Grenzen.

<a name="lizenz"></a>

## 10 / Lizenz

RenameXar ist freie Open-Source-Software unter der [GNU General Public License v3.0 only](LICENSE).

<img src="https://raw.githubusercontent.com/RendoXar/RendoXar/cc385fab7f50333fc9a7cc13e6bb49c7e1f57584/assets/section-divider.svg" alt="" width="100%">

<div align="center">

**Xar utility family · by RendoXar**

**Professional Software. Unprofessional Developers.**

*Compact. Consistent. Focused.*

Eigenständig. Lokal. Auf das Wesentliche konzentriert.

<img src="https://raw.githubusercontent.com/RendoXar/RendoXar/cc385fab7f50333fc9a7cc13e6bb49c7e1f57584/assets/section-divider.svg" alt="" width="66%">

Quality Assurance by **IG Stein.**

[RENDOXAR HQ](https://rendoxar.de/) · [GitHub](https://github.com/RendoXar)

</div>
