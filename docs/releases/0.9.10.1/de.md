## Ragon 0.9.10.1

**Ragon 0.9.10.1 bringt zwei neue Nodes: einen Windows-11-PC mit AMD Ryzen AI Max und einen Apple-Silicon-Mac (M5 Max, M5 Pro).** Beide stellen dasselbe Modell bereit wie die anderen Nodes, und die Clients in Ihrem Netzwerk finden sie von selbst. Die Engines sind die von 0.9.10, unverändert.

### Was Sie bekommen

- **Windows-Node:** `install.ps1 -Role node` installiert den Node als Windows-Dienst, der mit dem PC startet, auch wenn niemand angemeldet ist. Clients finden ihn in einem privaten Netzwerk, führen das Pairing mit ihm durch, lassen Jobs darauf laufen und übergeben ihm Night-Shift-Aufgaben; ein DGX-Spark-Node kann sein Modell darauf kopieren (`sync-model`, nach einer Unterbrechung per Hash fortgesetzt). Der Dienst stoppt die Engine, wenn dem PC der Speicher knapp wird, und startet sie neu, sobald wieder Speicher frei ist.
- **Apple-Silicon-Mac-Node:** `install.sh --role node` unter macOS 27.2 oder neuer installiert den Node als Systemdienst, der mit dem Mac startet, auch wenn niemand angemeldet ist, und stellt das Modell in Ihrem lokalen Netzwerk auf Port 8000 bereit.
- **Pairing und Night Shift von jedem Client aus:** Linux-, macOS- und Windows-Clients führen das Pairing mit einem Node allein mit `ragon` durch, ohne `ragon-admin`, und übergeben ihm Night-Shift-Aufgaben.

### Vor und nach dem Update

1. **Aktualisieren:** Aktualisieren Sie einen Client oder einen Windows-Node mit `ragon update`, oder führen Sie den Installer des Releases erneut aus (`install.sh`, `install.ps1`).
2. **Mac-Node:** Aktualisieren Sie ihn, indem Sie `install.sh --role node` erneut ausführen; `ragon update` auf dem Mac aktualisiert nur Ihren eigenen Client.

### Bekannte Probleme

- **Windows-Node ohne Websuche, Sprache, Bildsuche und Forge:** Der Node stellt das Modell, Jobs und Night Shift bereit; diese vier kommen mit 0.9.11. Die eigene Websuche eines Clients funktioniert weiterhin.
- **Mac-Node: nur Bereitstellung des Modells.** Er führt keine Jobs aus, nimmt kein Pairing, keine Modellkopie und keine Night-Shift-Aufgaben an und hat noch keine Websuche, Sprache, Bildsuche, Forge oder Netzwerkprüfung. Verwenden Sie ihn nur in einem vertrauenswürdigen Netzwerk: Wie die Mac-Engine von 0.9.10 prüft er auf Port 8000 weder eine Anmeldung noch einen API-Schlüssel.
- **Windows-Speicher im Leerlauf (W2)** aus 0.9.10 ist unverändert: Eine Engine im Leerlauf mit 32K Kontext belegt 1,1 bis 1,5 GiB mehr als der Zielwert.
