# ==========================================================================
# RENDOXAR HQ - AUTO-UMBENENNER (V2 MASTER EDITION)
# ==========================================================================
import os
import json

# Versuche Windows msvcrt fuer Instant-Tastendruck zu laden
try:
    import msvcrt
    HAS_MSVCRT = True
except ImportError:
    HAS_MSVCRT = False

def get_instant_key(valid_keys, default='j'):
    """Liest eine einzelne Taste ohne Enter-Druck unter Windows aus."""
    if not HAS_MSVCRT:
        res = input().strip().lower()
        return res if res in valid_keys else default
    
    while True:
        char = msvcrt.getch().decode('utf-8', errors='ignore').lower()
        if char in valid_keys:
            print(char)
            return char
        elif char in ('\r', '\n'): # Enter druecken waehlt Standard
            print(default)
            return default

print("========================================")
print("   Rendoxar HQ - Auto-Umbenenner V2     ")
print("  [+] UNDO-SCHUTZ & TEMP-RENAME [+]     ")
print("========================================")

# 1. Der ultimative Verzeichnis-Schutz (Whitelist)
erlaubter_pfad = r"e:\007 python scripte\2- dateien umbenennen"
aktueller_pfad = os.getcwd().lower()

if aktueller_pfad != erlaubter_pfad:
    print("\n[!] ALARM: Falscher Arbeitsordner!")
    print(f"[!] Du bist hier: {os.getcwd()}")
    print(f"[!] Das Tool darf AUSSCHLIESSLICH hier ausgefuehrt werden:\n[!] {erlaubter_pfad}")
    print("\n[!] Script wird aus Sicherheitsgruenden sofort blockiert.")
    input("Druecke Enter zum Beenden...")
    exit()

# 2. UNDO CHECK (Prueft ob eine rueckgaengig machbare Historie existiert)
UNDO_FILE = "rename_history.json"
if os.path.exists(UNDO_FILE):
    print("\n[i] HINWEIS: Eine Historie der letzten Umbenennung wurde gefunden!")
    print("[?] Möchtest du die LETZTE UMBENENNUNG RÜCKGÄNGIG MACHEN? (j/n): ", end="", flush=True)
    undo_choice = get_instant_key(['j', 'n'], default='n')
    
    if undo_choice == 'j':
        try:
            with open(UNDO_FILE, 'r', encoding='utf-8') as f:
                history = json.load(f)
            
            print("\n[UNDO] Mache Umbenennung rueckgaengig...")
            for neu, alt in history:
                if os.path.exists(neu):
                    os.rename(neu, alt)
                    print(f"[RÜCKGÄNGIG] {neu} -> {alt}")
            
            os.remove(UNDO_FILE)
            print("\n[!] Erfolgreich rueckgaengig gemacht! Historie geloescht.")
        except Exception as e:
            print(f"\n[FEHLER] Undo fehlgeschlagen: {e}")
        
        input("\nDruecke Enter zum Beenden...")
        exit()

# 3. Abfragen mit smarten Standards
dateityp = input("\nWelchen Dateityp willst du umbenennen? (Standard: webp): ").strip().lower()
if not dateityp:
    dateityp = "webp"
if dateityp.startswith('.'):
    dateityp = dateityp[1:]

hauptname = input("Wie soll der Haupt-Dateiname sein? (z.B. td2): ").strip().lower()
if not hauptname:
    print("\n[!] Fehler: Haupt-Dateiname darf nicht leer sein!")
    input("Druecke Enter zum Beenden...")
    exit()

trennzeichen = input("Welches Trennzeichen vor der Zahl? (Standard: '-'): ").strip()
if not trennzeichen:
    trennzeichen = "-"

startnummer_str = input("Mit welcher Zahl soll begonnen werden? (Standard: 1): ").strip()
startnummer = int(startnummer_str) if startnummer_str.isdigit() else 1

print("\nStarter Motor... Suche Dateien...")

dateien = [d for d in os.listdir('.') if os.path.isfile(d) and d.lower().endswith(f".{dateityp}")]
dateien.sort()

if not dateien:
    print(f"\nKeine Dateien mit der Endung .{dateityp} gefunden!")
    input("Druecke Enter zum Beenden...")
    exit()

# 4. Nullen berechnen
max_zahl = startnummer + len(dateien) - 1
stellen = len(str(max_zahl))
if stellen < 2:
    stellen = 2

# 5. Vorschau & Mapping erstellen
umbenennungen = []
zaehler = startnummer
for alte_datei in dateien:
    neue_datei = f"{hauptname}{trennzeichen}{zaehler:0{stellen}d}.{dateityp}".lower()
    if alte_datei != neue_datei:
        umbenennungen.append((alte_datei, neue_datei))
    zaehler += 1

if not umbenennungen:
    print("\nAlle Dateien haben bereits den perfekten Namen!")
    input("Druecke Enter zum Beenden...")
    exit()

print(f"\n[VORSCHAU] Ich werde {len(umbenennungen)} Dateien umbenennen.")
print(f"Beispiel 1: '{umbenennungen[0][0]}' -> '{umbenennungen[0][1]}'")
if len(umbenennungen) > 1:
    print(f"Letztes Bild: '{umbenennungen[-1][0]}' -> '{umbenennungen[-1][1]}'")

print("\n[?] Alles korrekt? Umbenennen starten? (j/n): ", end="", flush=True)
start_choice = get_instant_key(['j', 'n'], default='j')

if start_choice == 'j':
    temp_list = []
    undo_list = []
    
    # Phase 1: Alle Dateien in temporaere Namen umbenennen (Vermeidet Kollisionen)
    print("\n[PHASE 1] Sichere Dateien gegen Kollisionen...")
    for idx, (alt, neu) in enumerate(umbenennungen):
        temp_name = f"__temp_ren_{idx}__{dateityp}"
        try:
            os.rename(alt, temp_name)
            temp_list.append((temp_name, neu, alt))
        except Exception as e:
            print(f"[FEHLER] Temp-Rename fehlgeschlagen bei {alt}: {e}")

    # Phase 2: In finale Namen umbenennen
    print("[PHASE 2] Schreibe finale Dateinamen...")
    for temp_name, neu, alt in temp_list:
        try:
            os.rename(temp_name, neu)
            undo_list.append((neu, alt))
            print(f"[OK] {alt} -> {neu}")
        except Exception as e:
            print(f"[FEHLER] Finales Umbenennen fehlgeschlagen bei {neu}: {e}")

    # Undo-Historie speichern
    try:
        with open(UNDO_FILE, 'w', encoding='utf-8') as f:
            json.dump(undo_list, f, indent=2)
        print("\n[!] Undo-Historie gespeichert. Du kannst dieses Tool erneut starten, um die Aktion rueckgaengig zu machen!")
    except Exception as e:
        print(f"[WARNUNG] Konnte Undo-Historie nicht speichern: {e}")

    print("\nFertig! Alle Dateien wurden sauber umbenannt.")
else:
    print("\nAbbruch! Es wurde nichts verändert.")

input("\nDruecke Enter zum Beenden...")