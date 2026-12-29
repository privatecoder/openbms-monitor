---
title: Ladestand (SOC)
short: Vom BMS gezählter Ladestand in %. Er wird zusätzlich über feste Spannungsregeln korrigiert.
related: value.cycles
---
- Das BMS zählt jede Sekunde den Strom (Coulomb-Zählung).
- Beim Laden bleibt der SOC bei **98,2 %** stehen, bis eine Zelle die Zell-Hochspannungswarnung (P0) erreicht.
- **100 %** (mit dem internen Voll-Flag) setzt das BMS beim Überspannungsschutz während des Ladens oder über die zeitgesteuerte Korrektur: Pack-Spannung ≥ Zellenzahl × P0 (3,45–3,50 V) für etwa 30 min und Strom unter 3 A, beides getrennt gezählt. Bei 16.06.13 und EMU1101-EXT (bei Full 1.6.8 außer mit Active) entfällt diese Korrektur samt Voll-Flag, wenn der interne SOC schon mindestens 99,0 % beträgt; zu Active siehe [Vollerkennung](#topic.fullDetect).
- Weitere Sprünge auf 23/70/90/98 % bzw. 10/0 % bei passenden Spannungen.
