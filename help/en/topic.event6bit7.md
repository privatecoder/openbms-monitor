---
title: Raw Event6.bit7
short: The current limiter's feedback (GPIO14) can be set without a request and then keeps the EXT counters at zero.
related: topic.fullDetectLive, topic.fullDetect
---
- **What it is:** bit 7 of the raw Event6 reports the current limiter's feedback. On some boards the GPIO14 input sets it also without an active limiter request. The ordinary OEM read 0x44 masks this bit; the snapshot 64/09 shows it raw.
- **Why it matters:** the extra conditions of Full 1.6.8 evaluate Event6 with the mask F1, so bit 7 too. If it stays set, the EXT counters stay at zero (blocker “inputs or limits”), and Monitor or Active never detect an end of charge.
- **What to do:** check in Monitor before choosing Active; if the bit stays set, keep the OEM behaviour and investigate the board's feedback. The app does not bypass this check and switches nothing off. With Light the diagnosis shows the bit too, without a blocker statement.

