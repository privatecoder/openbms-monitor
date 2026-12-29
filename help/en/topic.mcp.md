---
title: AI access (MCP)
short: Lets an AI program read the app's stored data and live values. Off by default.
related: topic.storage, topic.recording, topic.healthReport, topic.installations
---
- **What it is:** An AI program such as Claude Code or Claude Desktop starts the installed app with `--mcp` and asks over the Model Context Protocol (MCP) for data: installations, recording, health report, cell analysis, alarms, stored parameter states, the packs' archive, firmware logs, cell datasheets and the help. Live values come from the memory of the running app.
- **Read only:** The access changes no file of the app, writes nothing to a pack and causes no request on a bus. The live values are what the app polls anyway.
- **What the AI sees:** The answers go to the provider of the AI program. Installations, groups, devices and own cell models have neutral labels there (`Installation 2`, `Group 1`, `Device 1`, `User model 1`); names, gateway addresses, file names and notes do not leave. This section shows which label belongs to which installation. Serial numbers show only their last 4 characters unless you switch full serial numbers on.
- **Switches:** **Allow access** (off: the AI program gets nothing). **Shared:** all installations or chosen ones; live values of a “View only” connection only with all installations. A deleted or merged installation loses its grant. **SQL queries (expert):** free read-only queries on the numbers of the recording; only with all installations shared. Reconnect the AI program after switching.
- **Setup:** Copy the entry from this section (it holds the path to the app) into the AI program: in Claude Code into `.mcp.json` or with `claude mcp add`, in Claude Desktop into `claude_desktop_config.json`. On macOS move the app to the Applications folder first. **Check** starts the app the way the AI program does and shows what is reachable.
- **After an update** of the app restart the AI program; until then it reports “restart the MCP client”. On Windows a running AI program can block the update: close AI programs and start the update again.
- **Typical questions:** “Why does pack B drift apart at the top of charge?”, “How did the rest spread develop over the last 90 days?”, “How many Ah did each pack charge yesterday?”, “Which alarms came up last week?”
