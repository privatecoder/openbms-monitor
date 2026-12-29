import { clsx, type ClassValue } from "clsx";
import { twMerge } from "tailwind-merge";
import { num } from "../format";

export function cn(...inputs: ClassValue[]) {
  return twMerge(clsx(inputs));
}

export const fmt = (v: number | null | undefined, digits: number, unit = "") =>
  v === null || v === undefined || Number.isNaN(v)
    ? "–"
    : `${num(v, digits)}${unit ? ` ${unit}` : ""}`;
