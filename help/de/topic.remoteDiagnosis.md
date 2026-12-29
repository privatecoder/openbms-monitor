---
title: Ferndiagnose
short: Liest Kalibrierung, gespeicherten Stand und Energiezähler eines Packs (Befehle 64/05 und 64/06). Liest nur, ändert nichts.
related: topic.memoryDiagnosis, topic.bmsHistory, topic.control, topic.access
---
- **Wann angeboten:** nur, wenn das Pack die jeweilige Lesefähigkeit in seiner Firmwarekennung (64/03) meldet. Die Versionsnummer allein reicht der App nicht. Die App fragt nur auf Knopfdruck, nie im Hintergrund; es braucht weder eine Anlage noch eine Freigabe.
- **Kalibrierung lesen**
  - UART0 · RS485-1/2: EMU1101-EXT ab Light 1.5.4 / Full 1.6.4 mit Lesefähigkeit Kalibrierseiten (Bit 1 der Firmwarekennung); Hinweis: zuverlässig nur ohne pollenden Master.
  - UART1 · CAN-Buchse: EMU1101-EXT ab Light 1.5.4 / Full 1.6.4 mit Lesefähigkeit Kalibrierseiten (Bit 1 der Firmwarekennung).
- **Gespeicherten Stand und Energiezähler lesen**
  - UART0 · RS485-1/2: EMU1101-EXT ab Light 1.5.4 / Full 1.6.4 mit Lesefähigkeit gespeicherter Stand oder Energiezähler (Bit 2 oder 3 der Firmwarekennung); Hinweis: zuverlässig nur ohne pollenden Master.
  - UART1 · CAN-Buchse: EMU1101-EXT ab Light 1.5.4 / Full 1.6.4 mit Lesefähigkeit gespeicherter Stand oder Energiezähler (Bit 2 oder 3 der Firmwarekennung).
- **Kalibrierung:** die Werte, mit denen die Firmware gerade rechnet (aktiv), neben der gespeicherten Haupt- und Sicherungskopie: je Zelle ein Faktor, zwei Faktoren für die Packspannung, für beide Stromkanäle Faktor und Nullpunkt. Unterschiedliche Werte sind markiert. Faktoren und Nullpunkte sind Rohwerte; ein Nullpunkt ist keine Stromstärke. Den aktiven Faktor von Strom B setzt die Firmware beim Start selbst, die gespeicherten Kopien dürfen davon abweichen. Eine Kopie mit falschem Aufbau zeigt die App nicht als Werte, auch wenn die Firmware ihre Prüfsumme annimmt. Ein Unterschied zwischen Packs oder ein einzelner Stromvergleich beweist noch keinen Messfehler: Ob Faktor oder Nullpunkt abweicht, zeigt erst ein Vergleich bei verschiedenen Strömen.
- **Gespeicherter Stand:** Rest- und Vollkapazität, Zyklen und Energiezähler, wie sie im Speicher stehen, neben dem Live-Ladestand. Daraus ergibt sich der gespeicherte Ladestand der Kopie, die das BMS beim Start nehmen würde, und die Abweichung zum Live-Wert. Nach einem Neustart, einem Flash oder einem Stromausfall übernimmt das BMS diesen gespeicherten Stand. Ist die gewählte Kopie ungültig, nennt die App keine Zahl und nimmt auch nicht ersatzweise die andere.
- **Keine Vorhersage:** Das BMS speichert von sich aus immer wieder, Parameteränderungen wirken mit, und Builds mit Sicherung vor einem gezielten Neustart (EMU1101-EXT Full) speichern davor erneut; die App sagt das dann dazu. Die Anzeige ist eine Momentaufnahme.
- **Energiezähler:** geladene und entladene Energie in voller Breite. Die normale Telemetrie liefert ab 6500 kWh nur noch einen Ersatzwert; hier steht der echte Zähler.
- **Wo noch:** im Neustart-Dialog (Steuern) als eine Zeile und in der Firmware-Ansicht vor dem Flashen, dort auf Knopfdruck am Flash-Ziel selbst. Nirgends ist es eine Bedingung.
