## Ragon 0.9.11.1

**Ragon 0.9.11.1 behebt einen Fehler, durch den beim Bearbeiten eine Datei gelöscht werden konnte.** Alles andere ist wie in 0.9.11.

### Behoben

- **Beim Bearbeiten wird die Datei nicht mehr gelöscht.** Wenn das Modell eine Änderung schrieb, die eine Datei auf ihren eigenen Pfad verschob, löschte Ragon die Datei und meldete trotzdem Erfolg. Jetzt ist das eine normale Änderung, und die Datei bleibt erhalten.
- **Eine Änderung wird abgebrochen, bevor Text verloren geht.** Würde ein Schritt einer Änderung etwas ersetzen oder löschen, das ein anderer Schritt geschrieben hat oder noch braucht, lehnt Ragon die Änderung ab und ändert nichts.

### Vor und nach dem Update

1. **Aktualisieren Sie jeden Computer, auf dem Sie Ragon nutzen:** Führen Sie `ragon update` aus oder starten Sie das Installationsprogramm erneut (`install.sh`, `install.ps1`).
2. **Wurde in einer Sitzung eine Datei gelöscht, beginnen Sie nach dem Update eine neue Sitzung.** Das Update stellt gelöschte Dateien nicht wieder her.

### Bekannte Probleme

- Die bekannten Probleme von 0.9.11 gelten auch für diese Version, außer der gelöschten Datei. Siehe die [Hinweise zu 0.9.11](https://github.com/dreamference/ragon/releases/tag/v0.9.11).
