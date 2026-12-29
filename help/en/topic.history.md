---
title: History
short: Shows the recorded values as charts over time, with export and import.
related: topic.recording, value.share, topic.healthReport, topic.bmsHistory
---
- **Installation and span:** the history shows the installation chosen in the sidebar, also without a connection. Spans up to now (1 h to 30 days) refresh every 30 s; “All” shows the whole recording.
- **Charts per pack:** current, current share, SOC, pack voltage, highest and lowest cell, cell difference, warmest and coldest cell. Each pack keeps its colour everywhere; the pack buttons hide single packs.
- **Master** (if recorded): total current with charge and discharge limit, SOC, voltage with charge voltage, the bank's cell extremes.
- **Cells of one pack:** all cell voltages of a chosen pack, e.g. to see balancing or a weak cell.
- **Zoom:** drag across a chart; all charts follow and show finer values, down to every poll. The cursor shows the same moment in every chart.
- **Resolution:** at most about 1500 points per chart. Each point is the mean of its time slice; for cell extremes, cell difference and temperatures the extreme, so peaks do not disappear. Briefly missing values are bridged, longer outages stay visible as a gap.
- **Messages:** below the charts are the messages in the span with start and end. Clicking the time zooms the charts to that moment.
- **Export:** the span shown, the packs shown and, if chosen, the master (its own button beside the packs; the hint below “Export” names the scope), as CSV (one row per pack and time with all cells; the master's values in a second file `…_master.csv`, without packs in the chosen file; if that second file exists already, both get a new name with `-2`, nothing is overwritten) or as JSON Lines (the earlier recording format, to pass on and import again; with the packs' messages and the cell extremes of compacted minutes). Times in UTC.
- **Import:** JSON Lines recordings of earlier versions or exports, for the installation shown. Times and messages already present are neither overwritten nor doubled, so importing twice does no harm. Lines with an invalid pack address (not 0–15) are skipped and counted.
- **Report:** the “Report” tab evaluates the recording over days and weeks (see Health report).
