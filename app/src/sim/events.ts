/** The backend's events, sent into the page through the mocked IPC (`mockIPC(…, { shouldMockEvents: true })`). */
import { emit } from "@tauri-apps/api/event";
import type { FeedState, FirmwareDone, FirmwareProgress, HardStopSeen, IdentityView, PackProbeView, PackUpdate, ProfileView, SystemUpdate } from "../api";

export interface EventMap {
  pack: PackUpdate; system: SystemUpdate; answer: null; "link-lost": string; "monitor-stopped": null;
  "bank-unconfirmed": IdentityView; "bank-linked": string; "firmware-profile": ProfileView; "pack-probe": PackProbeView;
  "hard-stop": HardStopSeen; "firmware-progress": FirmwareProgress; "firmware-done": FirmwareDone; "firmware-busy": null;
  "bms-history-progress": { address: number; n: number }; feed: FeedState;
}

/** every event sent, newest last (for `__sim.state()`) */
export const sent: { event: keyof EventMap; at: number }[] = [];

export function send<K extends keyof EventMap>(event: K, payload: EventMap[K]): void {
  sent.push({ event, at: Date.now() });
  if (sent.length > 500) sent.splice(0, sent.length - 500);
  // a copy: a later change in the world never alters what a listener got
  void emit(event, payload === null || typeof payload !== "object" ? payload : structuredClone(payload));
}
