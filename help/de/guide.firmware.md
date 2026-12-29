---
title: Anleitung: Bank auf neue Firmware bringen
short: Schritt für Schritt vom Anschluss bis zum geprüften Update: welcher Fall zur Bank passt, in welcher Reihenfolge geflasht wird und was zu tun ist, wenn etwas stoppt.
related: topic.firmware, topic.maintenance, topic.patchGates, topic.wiring
---
Die Anleitung nennt Reihenfolge, Entscheidung und erwartetes Ergebnis; Bedingungen und Hintergründe stehen in den verlinkten Themen. Geflasht wird über den RS485-1/2-Bus.

1. Unten in der Seitenleiste die Wartungsfunktionen einschalten (Werkzeug-Symbol) und die Ansicht Firmware öffnen. Erwartet: die Tabs „RS485-1/2-Bus“ und „Platine flashen“; für die Bank gilt der Tab „RS485-1/2-Bus“. → [Firmware-Update](#topic.firmware)
2. In der Seitenleiste die Anlage der Bank wählen (nicht „Nur ansehen“). Sie braucht unter Anlagen → Anschlüsse einen Anschluss für den RS485-1/2-Bus; „Master anhalten“ (Fall C unten) geht über die CAN-Buchse, dafür braucht sie auch diesen Anschluss. Erwartet: Der Tab zeigt oben beide Anschlüsse und darunter die Statuszeile. → [Anlagen](#topic.installations)
3. Prüfen, ob bei der Anlage angegeben ist, wo der Wechselrichter angeschlossen ist; ohne die Angabe arbeitet die App über RS485-1/2 nur bei ruhigem Bus und über die RS485-Adern der CAN-Buchse gar nicht. Fragt der Wechselrichter den Bus ab, den das Update braucht, seine Kommunikation trennen und in der Seitenleiste „Wechselrichter-Kommunikation ist getrennt bzw. pausiert“ ankreuzen. → [Wechselrichter-Anschluss](#topic.wiring)
4. Den Bus ruhig machen. Nur den Fall ausführen, der zur Bank passt: → [Wartung am RS485-1/2-Bus](#topic.maintenance)
   - **A – einzelnes Pack**
     1. Nichts zu tun: Ein Pack ohne Slaves fragt nicht ab. Erwartet: Die Statuszeile zeigt „Bus ruhig“.
   - **B – Bank mit Original-Firmware auf dem Master**
     1. Am Master DIP 5–8 auf OFF stellen und die alte Stellung notieren. Erwartet: Die Statuszeile wird von selbst grün („Bus ruhig“).
   - **C – Bank mit Patch-Firmware auf dem Master (EMU1101-EXT ab Light 1.5.4 / Full 1.6.4)**
     1. „Master anhalten“ drücken. Erwartet: Der Master meldet 0 Slaves, die Statuszeile zeigt „Bus ruhig“.
     2. Lehnt der Master ab oder bietet die App „Master anhalten“ nicht an, nennt sie den Grund; dann den Bus wie in Fall B über DIP 5–8 ruhig machen und auch danach wie in Fall B weitermachen. → [Patch-Firmware: Freigabebits](#topic.patchGates)
5. Über der Packliste das Image wählen („.ehex-Datei wählen“). Bei unbekannter Prüfsumme Quelle prüfen und „Eigene Firmware zulassen“; die App nennt dann Datei und Prüfsumme an jeder Bestätigung. → [Firmware-Update](#topic.firmware)
6. Nur in Fall C, gleich nach der Wahl des Images entscheiden: Hat das neue Image für den Master keine Patch-Funktionen (Original oder eigene Firmware ohne Wartungsfunktion), gilt beim Abschluss C′: Den Master jetzt weder wählen noch flashen, erst die Slaves; er kommt nach „Master freigeben“ dran. Die App zeigt das an der Zeile des Masters und hält dort „Prüfen & flashen“ gesperrt. → [Wartung am RS485-1/2-Bus](#topic.maintenance)
7. Die Packliste abwarten: Jedes Pack, das antwortet, steht mit Version und „Prüfen & flashen“ da; fehlt eins, „Neu suchen“. Meldet die App eine andere Bank am Anschluss, erst das klären. → [Wartung am RS485-1/2-Bus](#topic.maintenance)
8. Flashen. Nur eine der beiden Arten: → [Wartung am RS485-1/2-Bus](#topic.maintenance)
   - **Ein Pack**
     1. In seiner Zeile „Prüfen & flashen“: Die App prüft Bus, Anlage und Ziel und spielt danach direkt auf, ohne weiteren Dialog. Während des Updates weder Strom noch Kabel trennen.
   - **Mehrere Packs als Serie**
     1. Die Packs ankreuzen (oder „Alle“; bei C′ den Master wieder abwählen), dann „Ausgewählte flashen“. Ziele prüfen, den angezeigten Text eingeben und „Serie starten“. Erwartet: erst die Slaves nach Adresse, der Master zuletzt.
9. Das Ergebnis lesen: Grün „Update erfolgreich“ nur, wenn alles geprüft ist; sonst nennt die App die offene Prüfung. Eine Serie zeigt am Ende „Bestätigt · gestoppt · nicht erreicht“ und je Pack eine Zeile. Stoppt etwas, weiter beim letzten Schritt. → [Firmware-Update](#topic.firmware)
10. Nachkontrolle, solange der Bus noch ruhig ist: Unter dem Ergebnis steht jede Adresse mit ihrem Ergebnis. „Alle lesen“ prüft je Adresse bei einem bekannten Image Kennung und Version erneut und vergleicht Seriennummer, Parameter und Ladezustand mit dem Stand vor ihrem Flash. „Bestätigt“ erst, wenn alles geprüft und ein geschuldeter Nachweis beim Flash gespeichert ist; bei einem unbekannten eigenen Image heißt es nur Neustart, Platine und Werte. Erwartet: keine Adresse „geändert“ oder „offen“; ein offener Bootloader-Eintrag wird zuerst geklärt. → [Firmware-Update](#topic.firmware)
11. Den Bus dem Master zurückgeben, nur im Fall von oben (bei C entweder C oder C′): → [Wartung am RS485-1/2-Bus](#topic.maintenance)
    - **A**
      1. Nichts zu tun.
    - **B**
      1. Am Master DIP 5–8 zurückstellen. Erwartet: Die Statuszeile zeigt wieder „Master fragt N Slaves ab“.
    - **C – der Master behält Patch-Funktionen (oder wurde nicht geflasht)**
      1. Unter „Fertig“ „Master freigeben“; hat die App keine Slave-Zahl behalten, fragt sie danach. Erwartet: „Marker beendet“; ob der Master wieder abfragt, zeigt die Statuszeile.
    - **C′ – statt C: das neue Master-Image hat keine Patch-Funktionen**
      1. Am Master DIP 5–8 auf OFF stellen (alte Stellung notieren).
      2. Unter „Fertig“ „DIP 5–8 am Master stehen auf OFF“ ankreuzen und „Master freigeben“, solange noch die Patch-Firmware läuft. Erwartet: „Marker beendet. Der Master arbeitet ohne Slaves“, Bus ruhig; erst dann wird „Prüfen & flashen“ am Master frei.
      3. Den Master flashen wie oben.
      4. Am Master DIP 5–8 zurückstellen. Erwartet: „Master fragt N Slaves ab“.
12. In der Nachkontrolle „Wieder verbinden“: Sie nennt Anlage, Anschluss und Packauswahl; ein anderer Anschluss als beim letzten Verbinden wird erst bestätigt. Erwartet: „Alle Packs antworten“; sonst nennt sie die fehlenden. Uhr, Zugriffswege, Hard-Stop und CCL-Stufe prüft sie nicht selbst: unter Parameter prüfen. Läuft die Aufzeichnung, zeigt sie die erste neue Zeile. → [Firmware-Update](#topic.firmware)
13. Nur wenn etwas stoppt, den passenden Fall:
    - **Serie gestoppt**
      1. Die Zeile des gestoppten Packs lesen: Sie nennt den Grund; nicht erreichte Packs stehen als „nicht geflasht“. Nichts blind wiederholen. → [Wartung am RS485-1/2-Bus](#topic.maintenance)
      2. Die Ursache klären, dann die übrigen Packs einzeln oder in einer neuen Serie flashen und danach den Bus zurückgeben wie oben.
    - **Serie offen, läuft aber nicht mehr**
      1. Etwa nachdem die Ansicht geschlossen wurde: „Offene Serie beenden“. Nur als letztes Mittel die App neu starten, und nur, während kein Update läuft. → [Wartung am RS485-1/2-Bus](#topic.maintenance)
    - **Pack hängt eventuell im Bootloader**
      1. Oben steht „Pack X an …: Update abgebrochen …“. Das Log behalten (Ordner `firmware-logs`), nichts blind wiederholen; solange der Hinweis steht, flasht die App kein anderes Pack. → [Firmware-Update](#topic.firmware)
      2. Antwortet die Anwendung des Packs wieder („Neu suchen“), dieses Pack zuerst allein flashen.
      3. Antwortet es nicht: nur diese eine Platine an den Anschluss hängen, im Tab „Platine flashen“ unter „Bootloader-Wiederherstellung“ „Bootloader prüfen“, dann „Wiederherstellen“. Der Bootloader kennt keine Adresse, deshalb wirklich nur diese Platine.
      4. Ist das Pack abgeklemmt oder repariert, den Hinweis mit „Ja, Pack X ist abgeklemmt oder repariert“ schließen. → [Wartung am RS485-1/2-Bus](#topic.maintenance)
