---
title: Nachladeschwelle (P80)
short: Nach einer Volladung wartet der Pack aufs Nachladen, bis der SOC auf diesen Wert fällt; solange zählt er nicht zur Ladegrenze. Warten alle Packs, kann die Ladegrenze des Masters auf 0 sinken. Nur mit Funktionsschalter 5, Bit 1.
related: topic.params
---
Meldung: Event 6 Bit 1 (Freigabe Funktionsschalter 5, Bit 1). Fordert ein Pack Heizung an, hebt das die Ladegrenze 0 auf den Heizungs-Mindeststrom. Über diesem Wert driftet der SOC im Standby zusätzlich um 0,2 A.
EMU1101-EXT Full 1.6.8 mit Active kann dieses Warten auch ohne 100 % beginnen (siehe Vollerkennung); es hält nur, solange der gerundete SOC über P80 und die höchste Zelle über P3 liegt, Gleichheit beendet es.
Original-Firmware: Der wartende Pack selbst sperrt seinen Lade-MOSFET nicht, nur der Master senkt die Ladegrenze. Patch-Firmware mit Hard-Stop öffnet den Lade-MOSFET des wartenden Packs (bei EMU1101-EXT Full per Funktionsschalter 0, Bit 6/7 wählbar).
