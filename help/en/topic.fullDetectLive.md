---
title: Full detection (live)
short: A pack's live full-detection values and why it does not count as full yet (EMU1101-EXT Light from 1.5.7, Full from 1.6.8). Reads only.
related: topic.fullDetect, topic.event6bit7, topic.firmwareProfile
---
- **What it is:** a snapshot (64/09) of the values the firmware evaluates the end of charge with, from EMU1101-EXT Light 1.5.7 and Full 1.6.8 (capability 0020). The app reads it on opening and then every 10 s while the pack view is visible; it writes nothing. The values are read while the firmware runs: no atomic sample, no BMS time. Older than 30 s reads “outdated”.
- **Values:** internal SOC with one decimal and the rounded SOC (the one P80 compares), signed current (charging positive), pack and cell voltages with spread, native threshold (OEM, from P0, at most 3.500 V per cell), EXT threshold (N = P65 from freshly read parameters), native full flag, recharge waiting, extra EXT waiting.
- **Counters:** native validity (≥ 30; only the low byte is sent, so a value below 30 does not surely mean “not met”), native voltage (> 1800) and low current (> 30), plus with Full the EXT counters up to 1801 and 31. They are evaluation cycles of nominally about 1 s, no countdown.
- **Candidate and blocker:** the last candidate (final Q correction or extra waiting) is a decision point, no confirmation that a correction or waiting happened; full flag, recharge waiting and the SOC afterwards show that. The last blocker says what held it: inputs or limits, cell spread, discharge, waiting, voltage dwell, low-current dwell, native gates or SOC. Unknown values are shown as their number, without a conclusion.
- **Notes:** the list names only what the values give. Blocker and candidate come from the last evaluation and are said as such (“Last evaluation: voltage not held long enough yet (1432 / 1801)”); what the measured values show now stands apart (“Pack voltage now 56.70 V, below the target 56.80 V”) and is left out once the sample is outdated. The app names no spread limit of the last evaluation, only the one set now (“off” for 0). If the evaluation does not come from the setting just read, the app reads the setting again. If the pack no longer reports the function, all old values disappear.
- **Light:** delivers the native values; the EXT fields are zero there and never count as a running Full function.
- **Validity counter:** only the low byte of the 16-bit counter is sent (raw). From 30 the gate is surely met; below it the counter may have wrapped, so the app shows no progress then.
- **Event6.bit7:** see [Raw Event6.bit7](#topic.event6bit7).
- **Over Home Assistant (MQTT):** feed v1 does not carry the snapshot; the app does not ask itself.
- **Ways** (every way under “Access paths”):
- **Read a pack's live SOC diagnosis**
  - UART0 · RS485-1/2: EMU1101-EXT from Light 1.5.7 / Full 1.6.8 with read capability live SOC snapshot (bit 5 of the firmware identity); note: reliable only without a polling master.
  - UART1 · CAN socket: EMU1101-EXT from Light 1.5.7 / Full 1.6.8 with read capability live SOC snapshot (bit 5 of the firmware identity).
