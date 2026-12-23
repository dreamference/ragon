## Ragon 0.9.11

**Ragon 0.9.11 macht Ragon von mehr Orten aus erreichbar und mit mehr Menschen teilbar:** Unternehmens-Anmeldung, zwei weitere Messenger und Ask in Admin, das erklärt, was ein Node tut.

### Was Sie bekommen

- **Ask in Admin.** Stellen Sie eine Frage zu Ihrem Node in jeder Sprache. Ask erklärt und verlinkt die Seite, an der Sie die Änderung vornehmen. Es wurde auf Englisch getestet.
- **Unternehmens-Anmeldung.** Menschen können sich mit dem eigenen OpenID-Connect-Provider Ihres Unternehmens in der Desktop-App und im Terminal anmelden. Die Webseite benötigt weiterhin einen Ragon-Benutzernamen und ein Passwort. Sie ist ausgeschaltet, bis ein Administrator sie einrichtet.
- **Eine Webseite für alle Ihre Nodes.** Die Webseite wird vom primären Node bereitgestellt, und ein sekundärer Node schickt Ihren Browser dorthin. Jeder Browser meldet sich mit einem Ragon-Benutzernamen und Passwort an.
- **Mehr Wege, Ragon vom Telefon aus zu erreichen:** KakaoTalk und WeChat, und Signal-Gruppen, die Sie einzeln erlauben. Diese Dienste sind nicht alle privat; die Einrichtung sagt Ihnen, was jeder Anbieter lesen kann.

### Vor und nach dem Update

1. **Aktualisieren:** Aktualisieren Sie einen Client oder einen Node mit `ragon update`, oder führen Sie den Installer des Releases erneut aus (`install.sh`, `install.ps1`).
2. **Mac-Node:** Um von 0.9.10.1 zu wechseln, führen Sie `install.sh --role node` erneut aus.
3. **Webseite:** Halten Sie Ihren Ragon-Benutzernamen und Ihr Passwort bereit. Wenn noch kein Konto existiert, erstellen Sie es auf dem Node mit `ragon login`.
4. **Sicherere Standardwerte:** Die Sandbox- und Hook-Einstellungen sind gehärtet.

### Bekannte Probleme

- **Verwenden Sie einen Node nur in einem Heimnetzwerk, in dem Sie jedem Gerät vertrauen.** Auf einem Linux- oder Mac-Node beginnt die übliche Adresse der Webseite mit `http://`, sodass das Anmelden und das Ändern des Passworts dort nicht verschlüsselt sind. Öffnen Sie die Seite stattdessen mit `https://` auf einem Gerät, das dem Zertifikat des Nodes vertraut. Ein Fix ist für 0.9.12 geplant.
- **Bei mehreren Nodes öffnen Sie die Seite des primären Nodes selbst.** Wenn ein sekundärer Node Ihren Browser an den primären weiterleitet, könnte ein anderes Gerät in Ihrem Netzwerk anstelle des primären antworten und eine gefälschte Anmeldeseite zeigen. Legen Sie die eigene `https://`-Adresse des primären Nodes als Lesezeichen an und verwenden Sie diese. Ein Fix ist für 0.9.12 geplant.
- **Ein Modell-Server auf einer anderen Maschine kann seinen Schlüssel unverschlüsselt erhalten.** Wenn Ragon ihn über `http://` erreicht, senden Bildsuche und Night Shift den Schlüssel in lesbarer Form. Halten Sie den Modell-Server auf demselben Computer, oder verwenden Sie dies nur in einem Heimnetzwerk, dem Sie vertrauen. Ein Fix ist für 0.9.12 geplant.
- **Der Vorschau-Tab der Desktop-App kann bei `/airgapped on` Netzwerkverkehr auslösen.** Eine in diesem Tab geöffnete Webseite kann über WebRTC weiterhin DNS- und Multicast-Verkehr auslösen. 0.9.10.1 verhält sich genauso. Lassen Sie den Vorschau-Tab geschlossen, solange `/airgapped` eingeschaltet ist. Ein Fix ist für 0.9.12 geplant.
- **Legen Sie bei aktivem Air Gap Ihren Node fest.** Verwenden Sie `ragon node use <name or address>`. Ist kein Node festgelegt, sucht der Client trotzdem einen in Ihrem lokalen Netzwerk und sendet Ihren Prompt an einen Node, den er findet. Außerhalb Ihres lokalen Netzwerks sucht er nicht. Dieselbe Suche gibt es in 0.9.10.1.
- **Das Abmelden hält möglicherweise nicht, solange eine Erneuerung der Anmeldung noch unterwegs ist.** Die Erneuerung kann die Sitzung zurückbringen. Laden Sie deshalb auf einem gemeinsam genutzten Computer nach dem Abmelden die Seite neu und prüfen Sie, ob Sie abgemeldet sind. Der Node prüft außerdem nicht, ob die beiden Teile einer Anmeldung zum selben Konto gehören. Beides war schon in 0.9.10.1 so. Neu in 0.9.11: Eine Kopie eines älteren Erneuerungs-Tokens eines Browsers kann so lange weiter funktionieren, wie die Sitzung dieses Browsers besteht. Ein Fix ist für 0.9.12 geplant.
- **Die Webseite öffnet sich noch nicht mit der Unternehmens-Anmeldung.** Nach der Unternehmens-Anmeldung fragt sie nach einem Ragon-Benutzernamen und einem Passwort. Wer nur ein Unternehmenskonto hat, kann die Desktop-App oder das Terminal verwenden. Ein Fix ist für 0.9.12 geplant.
- **Admin in der Desktop-App öffnet sich nicht für ein Konto, das sich über die Unternehmens-Anmeldung anmeldet.** Öffnen Sie Admin stattdessen auf der Webseite, mit dem für dieses Konto festgelegten Ragon-Benutzernamen und Passwort. Ein Fix ist für 0.9.12 geplant.
- **Die Desktop-App zeigt auf einem Node ohne Konten keine Admin-Schaltfläche.** Ein Fix ist für 0.9.12 geplant.
- **Signal benötigt einen Node mit Konten.** Auf einem Node ohne Konten kann Signal nicht eingerichtet werden; aktivieren Sie Konten zuerst. Ein Fix ist für 0.9.12 geplant.
- **Ein Mac-Node benötigt einen Apple-M5-Chip oder neuer.** Er startet nicht auf M1, M2 oder M4, und M3 wurde nicht gemessen. Macs mit M4 oder älter funktionieren als Clients. Macs mit M4 und M3 kehren in 0.9.12 als Nodes zurück. Unterstützung für M2 ist für 0.9.12 geplant.
- **Auf einem Mac-Node kann ein langer Prompt ein falsches erstes Wort bekommen.** Wir haben es bei einem Prompt mit etwa 32.000 Tokens gesehen, während die Neural Engine beim Lesen des Prompts half; wie oft es vorkommt, ist noch nicht gemessen. 0.9.10.1 hat dieselbe Engine. Ein Fix ist für 0.9.12 geplant.
- **Auf einem Mac-Node kann eine kurze Antwort ein überflüssiges `</think>` enthalten und sich dann wiederholen.** Wir haben es in einem Test mit einer kurzen Frage gesehen; die Antwort selbst war jedes Mal richtig. 0.9.10.1 verhält sich genauso.
- **Windows- und Mac-Nodes leisten immer noch weniger als ein DGX-Spark-Node.** Sie haben keine Websuche, keine Sprache, keine Bildsuche und kein Forge, und sie akzeptieren keine Bilder. Ein Mac-Node nimmt auch kein Pairing, keine Modellkopie und keine Night-Shift-Aufgaben an.
- **Ein Mac-Node nimmt keine Cloud-Aufgaben an.** Eine Aufgabe, die `ragon cloud` auf einen Mac-Node legt, endet als fehlgeschlagen. Führen Sie Cloud-Aufgaben auf einem Linux-Node aus.
- **Geplante Automatisierungen laufen in diesem Release nur auf Linux.** Auf Mac und Windows speichert die Desktop-App eine Automatisierung, aber sie wird nicht ausgeführt. Ein Fix ist für 0.9.12 geplant.
- **Wenn die Verbindung zum Node während einer Antwort verstummt, kann der Client ohne Ende weiter warten.** In unseren Tests unter macOS und Windows wartete er noch, als wir ihn nach 10 Minuten gestoppt haben. Stoppen Sie ihn und setzen Sie die Sitzung fort. Wenn die Verbindung gleich zu Beginn abgebrochen ist, gibt es möglicherweise keine Sitzung, die fortgesetzt werden kann; fragen Sie dann erneut. 0.9.10.1 verhält sich genauso.
- **Unter Windows dauern Befehle und Dateiänderungen länger.** Ragon startet jetzt vor und nach jedem Befehl, nach jeder Dateiänderung und am Ende einer Antwort PowerShell. Auf einem Test-PC mit langsamem PowerShell-Start dauerte jeder Start etwa 1,8 Sekunden. Ein Fix ist für 0.9.12 geplant.
- **Unter Windows bleibt nach einem Update beim Deinstallieren der Installationsordner zurück.** Wurde Ragon mit `ragon update` aktualisiert, lässt `ragon uninstall` eine leere Datei `.install.lock` in diesem Ordner zurück; löschen Sie den Ordner von Hand. 0.9.10.1 verhält sich genauso.
- **`ragon desk undo` funktioniert unter Windows noch nicht.** Dort wird kein Snapshot gespeichert, bevor Ragon eine Datei ändert. Kopieren Sie wichtige Dateien deshalb vorher selbst.
- **Ask gibt in 0.9.11 nur Ratschläge.** Es erklärt und verlinkt die Seite, an der Sie eine Änderung vornehmen, und es kann falsch liegen. In der Sicherheits- und Qualitätsprüfung im Browser bestand es 44 von 45 vorgeschriebenen Fragen; die andere fiel wegen der Testeinrichtung durch, und keine unsichere Aktion wurde gesehen.
