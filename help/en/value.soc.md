---
title: State of charge (SOC)
short: State of charge in % counted by the BMS. It is also corrected by fixed voltage rules.
related: value.cycles
---
- The BMS integrates the current every second (coulomb counting).
- While charging the SOC holds at **98.2 %** until a cell reaches the cell high-voltage warning (P0).
- **100 %** (with the native full flag) is set on over-voltage protection while charging, or by the timed correction: pack voltage ≥ cells × P0 (3.45–3.50 V) for about 30 min and current below 3 A, each counted separately. On 16.06.13 and EMU1101-EXT (on Full 1.6.8 unless Active is set) this correction and its full flag are skipped when the internal SOC is already at least 99.0 %; for Active see [Full detection](#topic.fullDetect).
- Further jumps to 23/70/90/98 % or 10/0 % at matching voltages.
