---
title: Vollerkennung (live)
short: Live-Werte der Vollerkennung eines Packs und warum es noch nicht als voll gilt (EMU1101-EXT Light ab 1.5.7, Full ab 1.6.8). Liest nur.
related: topic.fullDetect, topic.event6bit7, topic.firmwareProfile
---
- **Was es ist:** eine Momentaufnahme (64/09) der Werte, mit denen die Firmware das Ladeende auswertet, ab EMU1101-EXT Light 1.5.7 und Full 1.6.8 (Fähigkeit 0020). Die App liest sie beim Öffnen und dann alle 10 s, solange die Packansicht sichtbar ist; sie schreibt nichts. Die Werte werden während des Betriebs gelesen: keine atomare Aufnahme, keine Uhrzeit des BMS. Älter als 30 s heißt „veraltet“.
- **Werte:** interner SOC mit einer Nachkommastelle und der gerundete SOC (den P80 vergleicht), vorzeichenbehafteter Strom (Laden positiv), Pack- und Zellspannungen mit Differenz, native Schwelle (OEM, aus P0, höchstens 3,500 V je Zelle), EXT-Schwelle (N = P65 aus frisch gelesenen Parametern), natives Voll-Flag, Nachladepause, zusätzliches EXT-Warten.
- **Zähler:** native Gültigkeit (≥ 30; gesendet wird nur das untere Byte, ein Wert unter 30 heißt also nicht sicher „nicht erfüllt“), native Spannung (> 1800) und Niedrigstrom (> 30), dazu bei Full die EXT-Zähler bis 1801 und 31. Es sind Auswertungszyklen von nominal etwa 1 s, kein Countdown.
- **Kandidat und Blocker:** Der letzte Kandidat (finale Q-Korrektur oder zusätzliches Warten) ist ein Entscheidungspunkt, keine Bestätigung, dass korrigiert oder gewartet wurde; das zeigen Voll-Flag, Nachladepause und der SOC danach. Der letzte Blocker sagt, woran es hing: Eingänge oder Grenzen, Zelldifferenz, Entladung, Warten, Spannungsdauer, Niedrigstromdauer, native Bedingungen oder SOC. Unbekannte Werte zeigt die App als Zahl, ohne Schluss.
- **Hinweise:** Die Liste nennt nur, was die Werte hergeben. Blocker und Kandidat stammen aus der letzten Auswertung und stehen als solche da („Letzte Auswertung: Spannung noch nicht lange genug gehalten (1432 / 1801)“); was die Messwerte jetzt zeigen, steht getrennt („Packspannung jetzt 56,70 V, unter dem Ziel 56,80 V“) und fällt weg, sobald die Aufnahme veraltet ist. Eine Zelldifferenz-Grenze der letzten Auswertung nennt die App nicht, nur die jetzt eingestellte („aus“ bei 0). Stammt die Auswertung noch nicht von der gerade gelesenen Einstellung, liest die App die Einstellung erneut. Meldet das Pack die Funktion nicht mehr, verschwinden alle alten Werte.
- **Light:** liefert die nativen Werte; die EXT-Felder sind dort null und gelten nicht als laufende Full-Funktion.
- **Gültigkeitszähler:** Gesendet wird nur das untere Byte des 16-Bit-Zählers (Rohwert). Ab 30 ist das Tor sicher erfüllt; darunter kann der Zähler übergelaufen sein, die App zeigt dann keinen Fortschritt.
- **Event6.Bit7:** siehe [Rohes Event6.Bit7](#topic.event6bit7).
- **Über Home Assistant (MQTT):** Feed v1 überträgt die Momentaufnahme nicht; die App fragt nicht selbst.
- **Wege** (jeder Weg unter „Zugriffswege“):
- **Live-SOC-Diagnose eines Packs lesen**
  - UART0 · RS485-1/2: EMU1101-EXT ab Light 1.5.7 / Full 1.6.8 mit Lesefähigkeit Live-SOC-Snapshot (Bit 5 der Firmwarekennung); Hinweis: zuverlässig nur ohne pollenden Master.
  - UART1 · CAN-Buchse: EMU1101-EXT ab Light 1.5.7 / Full 1.6.8 mit Lesefähigkeit Live-SOC-Snapshot (Bit 5 der Firmwarekennung).
