import type { AiPolicy } from "./api";

/** The MCP client entry for Claude Code (`.mcp.json`) and Claude Desktop (`claude_desktop_config.json`). */
export function clientSnippet(executable: string): string {
  return JSON.stringify({ mcpServers: { openbms: { command: executable, args: ["--mcp"] } } }, null, 2);
}

export const restricted = (p: AiPolicy): boolean => p.scope !== "all";
export const shared = (p: AiPolicy): string[] => (p.scope === "all" ? [] : p.scope.installations);

/** All installations or the chosen ones; choosing restricts and turns SQL off (it needs the full scope). */
export function withScope(p: AiPolicy, all: boolean, chosen: string[]): AiPolicy {
  return all ? { ...p, scope: "all" } : { ...p, scope: { installations: chosen }, sql: false };
}

/** Only the newest load can update the panel. Focus during a save schedules one fresh read after it. */
export class PolicyLoads {
  private revision = 0;
  private saving = false;
  private pending = false;

  beginLoad(): (() => boolean) | null {
    if (this.saving) { this.pending = true; return null; }
    const mine = ++this.revision;
    return () => this.revision === mine;
  }

  beginSave() {
    this.revision++;
    this.saving = true;
  }

  endSave(): boolean {
    this.saving = false;
    const reload = this.pending;
    this.pending = false;
    return reload;
  }
}

/** A loaded or saved policy differs from the one shown (an earlier check result is then stale). */
export function policyChanged(shown: AiPolicy | null, next: AiPolicy): boolean {
  return shown !== null && JSON.stringify(shown) !== JSON.stringify(next);
}

/** One installation in or out of the chosen ones. */
export function toggle(p: AiPolicy, id: string, on: boolean): AiPolicy {
  const now = shared(p).filter((x) => x !== id);
  return withScope(p, false, on ? [...now, id] : now);
}
