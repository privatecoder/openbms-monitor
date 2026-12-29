/** Before a walkthrough: the shots and their index of the last run go (the contact sheet shows this run only).
 *  `E2E_KEEP=1` keeps them, for re-running a few flows into an existing sheet. */
import { rmSync } from "node:fs";
import { join } from "node:path";
import { OUT } from "./fixtures";

export default function setup() {
  if (process.env.E2E_KEEP === "1") return;
  rmSync(join(OUT, "shots"), { recursive: true, force: true });
  rmSync(join(OUT, "shots.jsonl"), { force: true });
}
