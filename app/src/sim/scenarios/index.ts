/** The scenario catalog of the simulated bank. */
import type { Scenario } from "../types";
import { BANKS } from "./banks";
import { SINGLE } from "./single";

export const SCENARIOS: Scenario[] = [...SINGLE, ...BANKS];
export const scenario = (id: string): Scenario | null => SCENARIOS.find((s) => s.id === id) ?? null;
