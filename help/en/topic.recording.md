---
title: Recording
short: Stores the polled values in the app's history database while it is connected. Off by default.
related: topic.history, topic.connection, topic.notifications, topic.storage
---
- **Record while connected:** once switched on, the setting survives restarts. The app then records with every connection without you starting anything.
- **What:** all packs, a selection or the master only, plus the master's system values on the CAN socket. The pack choice belongs to the chosen installation; another installation without its own choice records every pack. Messages are always stored with start and end.
- **How often:** every poll (for troubleshooting, about 11 MB per day with 12 packs), once a minute or every 5 minutes.
- **Keep:** every poll is kept at first (default 30 days). After that the app merges it into one value per minute: the mean for current, SOC and voltage, the extreme for highest and lowest cell and the temperatures, the lower limit for charge and discharge limit, the last cycle count; plus the minute's smallest and largest cell spread and current (for the health report). Minute values are kept forever or deleted after the chosen time.
- **For which installation:** the one chosen when connecting; with “View only” nothing is recorded.
- **Where:** an SQLite file `history.sqlite` in the app's data folder. View, export and import earlier recordings (.jsonl) under **History**.
