---
title: Aufzeichnung
short: Speichert die abgefragten Werte in der Verlaufs-Datenbank der App, solange sie verbunden ist. Standardmäßig aus.
related: topic.history, topic.connection, topic.notifications, topic.storage
---
- **Aufzeichnen, solange verbunden:** Einmal eingeschaltet, bleibt die Einstellung über Neustarts erhalten. Die App schreibt dann bei jeder Verbindung mit, ohne dass du etwas starten musst.
- **Was:** je Anlage alle Packs, eine Auswahl oder keine Packs (dann nur die eingeschalteten und verfügbaren Master-Werte, sonst nichts), dazu mit eigenem Schalter die Systemwerte des Masters, wo die Quelle sie liefert (CAN-Buchse oder ein Home-Assistant-Feed, der an der CAN-Buchse liest). Eine Anlage ohne eigene Auswahl zeichnet alle Packs auf. Meldungen mit Beginn und Ende kommen nur von den gewählten Packs, geprüft bei jedem empfangenen Status; „Nur Master“ speichert keine Pack-Meldungen.
- **Wie oft:** jede Abfrage (für Fehlersuche, etwa 11 MB pro Tag bei 12 Packs), einmal pro Minute oder alle 5 Minuten.
- **Aufbewahren:** Jeder gespeicherte Messwert bleibt zunächst erhalten (Standard 30 Tage). Danach fasst die App sie zu einem Wert je Minute zusammen: Mittelwert für Strom, SOC und Spannung, der Extremwert für höchste und niedrigste Zelle und die Temperaturen, die niedrigere Grenze bei Lade- und Entladegrenze, der letzte Zyklenstand; dazu kleinste und größte Zellspreizung und kleinster und größter Strom der Minute (für den Gesundheitsbericht). Minutenwerte bleiben für immer oder werden nach der gewählten Zeit gelöscht.
- **Für welche Anlage:** für die beim Verbinden gewählte; mit „Nur ansehen“ wird nichts aufgezeichnet.
- **Wo:** eine SQLite-Datei `history.sqlite` im Datenordner der App. Ansehen, exportieren und ältere Aufzeichnungen (.jsonl) importieren unter **Verlauf**.
