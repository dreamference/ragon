## Ragon 0.9.12

**Ragon 0.9.12 aktualisiert die Browser-Isolation auf Nodes und die Telefonberichte geplanter Aufgaben.**

### Was Sie bekommen

- **Wenn Sie sich von der Webseite abmelden, bleiben Sie abgemeldet.** In 0.9.11 konnte eine Erneuerung der Anmeldung, die noch unterwegs war, die Sitzung zurückbringen. Auch die anderen Einschränkungen bei der Erneuerung der Anmeldung aus 0.9.11 sind behoben: Eine alte Kopie des Refresh-Tokens eines Browsers funktioniert etwa 30 Sekunden nach seiner Ersetzung nicht mehr, und eine Erneuerung, die für ein anderes Konto antwortet, beendet die Sitzung. Ein kurzer Ausfall des Kontodienstes, während die Seite Ihre Anmeldung erneuert, meldet Sie nicht ab.

### Vor und nach dem Update

- **Ein Linux-Rechner, den Sie mit `ragon-admin node add` hinzugefügt haben, antwortet jetzt nur noch seinem primären Node und sich selbst.** Vorher antwortete er noch jedem in Ihrem Netzwerk. Seine eigene Webseite, die Desktop-App und `ragon` funktionieren auf dem Rechner selbst weiter. Wenn Sie ihn mit 0.9.11 oder früher hinzugefügt haben, führen Sie `ragon-admin node add` auf dem primären Node erneut aus, sobald beide Rechner diese Version haben.
- **Ihr persönlicher Browser bleibt auf einem Node unberührt.** Auch wenn Sie direkt an einem Node mit Bildschirm arbeiten, verwenden Browser-Sitzungen auf einem Rechner mit einer `node-id`-Datei jetzt immer den sauberen Browser von Ragon, statt sich mit Ihrem eigenen Browser zu verbinden.
- **Ergebnisse geplanter Aufgaben gehen nur dann an ein gekoppeltes Telefon, wenn Sie das für die Aufgabe einschalten.** Telefonberichte von Automatisierungen sind nach dem Update standardmäßig ausgeschaltet. Fügen Sie für jede Aufgabe, die Ergebnisse an Ihr Telefon senden soll, `bridge = true` oben in `~/.ragon/ragon-automations/<id>/ragon.toml` ein (`ragon automations list` zeigt die ID).

### Bekannte Probleme

- **Der Advisor auf zwei DGX Spark liest lange Fragen langsam.** Er hält seine Gewichte jetzt mit 8 Bit. Damit schreibt er schneller, liest eine Frage aber etwa 1,8-mal langsamer als mit 16 Bit: 206 s gegenüber 116 s für 40.000 Token (zwei DGX Spark, Mediane aus zehn Fragen; [alle Zahlen](https://github.com/dreamference/ragon/blob/v0.9.12/docs/dev/advisor.md)). Das nächste Release behebt das. Wenn Sie meist lange Fragen stellen, setzen Sie `advisor_8bit_weights = false` unter `[features]` in der Dreamference-Konfiguration auf beiden Rechnern und führen Sie `ragon-admin advisor setup` auf beiden erneut aus.
- **Keine neue Desktop-App für Windows on Arm.** Diese Version enthält keine Desktop-App für Windows-Rechner mit Arm-Prozessor; eine App, die Sie bereits haben, bleibt unverändert und wird nicht entfernt. Das Terminalprogramm `ragon` ist für diese Rechner enthalten.
