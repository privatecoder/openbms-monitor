---
title: Rohes Event6.Bit7
short: Die Rückmeldung des Strombegrenzers (GPIO14) kann gesetzt sein, ohne dass er angefordert ist, und hält dann die EXT-Zähler bei null.
related: topic.fullDetectLive, topic.fullDetect
---
- **Was es ist:** Bit 7 des rohen Event6 meldet die Rückmeldung des Strombegrenzers. Auf manchen Platinen setzt es der Eingang GPIO14 auch ohne eine aktive Anforderung des Begrenzers. Die gewöhnliche OEM-Abfrage 0x44 blendet dieses Bit aus; die Momentaufnahme 64/09 zeigt es roh.
- **Warum es zählt:** Die zusätzlichen Bedingungen von Full 1.6.8 werten Event6 mit der Maske F1 aus, also auch Bit 7. Ist es während einer Auswertung gesetzt, setzt es die EXT-Zähler zurück (Blocker „Eingänge oder Grenzen“); bleibt es gesetzt, erreichen die zusätzlichen Bedingungen nie ihre Dauer. Die OEM-Logik kann das Pack in Monitor trotzdem als voll erkennen. Eine einzelne Momentaufnahme zeigt nicht, ob es dauerhaft gesetzt ist.
- **Was tun:** in Monitor prüfen, bevor man Active wählt; bleibt das Bit gesetzt, beim OEM-Verhalten bleiben und die Rückmeldung der Platine untersuchen. Die App umgeht diese Prüfung nicht und schaltet nichts ab. Bei Light zeigt die Diagnose das Bit ebenfalls, ohne Blocker-Aussage.

