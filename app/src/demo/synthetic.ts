/** The synthetic generators of the browser preview (`demoApi` in `api.ts`) and the simulated bank (`sim/cmd/rest.ts`):
 *  history, health report, balancer, cell analysis, a history record and the parameter block. Synthetic data only. */
import type { BalancerSlice, BalancerTimeline, BmsHistoryRecord, CellAnalysis, CellResult, HealthReport, Series } from "../api";

export const HOUR_MS = 3_600_000;
/** Preview: one synthetic history record; charging by day, discharging at night, one warning in the evening. */
export function demoRecord(ms: number, i: number): BmsHistoryRecord {
  const d = new Date(ms), h = d.getHours();
  const current = h > 9 && h < 16 ? 40 : h > 18 || h < 6 ? -15 : 0;
  const soc = Math.max(10, Math.min(98, 50 + (h - 12) * 4));
  const cell = (c: number) => Math.round((3.28 + soc / 2000 + Math.sin(c * 1.7 + i) * 0.004) * 1000) / 1000;
  const warn = h === 20 && i % 2 === 0;
  return {
    time: { year: d.getFullYear(), month: d.getMonth() + 1, day: d.getDate(), hour: h, minute: d.getMinutes(), second: d.getSeconds() },
    system_status: current > 0 ? 0x02 : current < 0 ? 0x01 : 0x10, events: [0, warn ? 0x04 : 0, 0, 0, 0, 0, 0, 0],
    alarms: warn ? [{ id: "alarm.ev2.b2", key: "cell_low_voltage_warning", severity: "warning" }] : [],
    cell_voltages: Array.from({ length: 16 }, (_, c) => cell(c)), cell_temperatures: [21.5, 22.1, 21.8, 22.4],
    ambient_temperature: 20.3, power_temperature: 23.9, current, pack_voltage: 52.8 + soc / 50,
    remaining_capacity_ah: (280 * soc) / 100, full_capacity_ah: 280, soc, rated_capacity_ah: 280, cycles: 120, soh: 100, port_voltage: 52.9 + soc / 50,
  };
}
export const DEMO_PARAMS = [3.45, 3.35, 2.9, 3.1, 3.65, 3.45, 2.7, 3.1, 3.4, 1.5, 55.2, 53.6, 46.4, 48, 56, 53.6, 43.2, 48, 63, 61,
  50, 47, 2, 5, 55, 50, -10, 0, 52, 47, -10, 3, 55, 50, -15, 0, 0, 10, 50, 47, 0, 3, 60, 55, -10, 0, 90, 85, 100, 85,
  150, 145, -155, -153, 160, -160, -300, 2000, 280, 75, 0.5, 0.3, 0.03, 0.02, 10, 16, 10, 10, 30, 60, 5, 5, 1, 10, 10,
  30, 240, 48, 15, 5, 96, 80, 10, 9, 0, 13, 0];

/** Preview: a synthetic health report; pack 05's rest spread rises, pack 08 counts cycles faster, pair 00/01 is uneven. */
export function demoReport(from: number, to: number, packs: number[], pairs: { plus: number; minus: number }[]): HealthReport {
  const start = new Date(Math.max(from, to - 90 * 86_400_000)); start.setHours(0, 0, 0, 0);
  const days: number[] = [];
  for (const d = new Date(start); d.getTime() < to; d.setDate(d.getDate() + 1)) days.push(d.getTime());
  const wobble = (a: number, i: number) => Math.round(Math.sin(a * 1.7 + i * 0.9) * 2);
  return {
    from: days[0] ?? from, to, spread_from: days[0] ?? null, raw_from: days[Math.max(0, days.length - 30)] ?? null,
    packs: packs.map((a) => ({
      pack: a, cycle_resets: 0, cycles_per_30d: a === 8 ? 16.8 : 12 + (a % 3) * 0.4,
      cycles_gained: Math.round((a === 8 ? 16.8 : 12 + (a % 3) * 0.4) * (days.length - 1) / 30), cycles_span_ms: Math.max(0, days.length - 1) * 86_400_000,
      days: days.map((day, i) => {
        const rest = 7 + (a % 3) + wobble(a, i) + (a === 5 ? Math.round(i * 0.35) : 0);
        return { day, rows: 17_000, rest_minutes: 900, spread_p50: rest + 6, spread_p95: rest + 22, spread_raw: i >= days.length - 30, rest_rows: 6_000, rest_p50: rest, rest_p95: rest + 3,
          cycles: Math.round(140 + i * (a === 8 ? 0.56 : 0.4)), temp_max: 24 + (a % 4) + wobble(a, i) / 2,
          temp_slots: Array.from({ length: 96 }, (_, s) => 22 + (a % 4) + wobble(a, i) / 2 + (s >= 40 && s < 72 ? 2 : 0)) };
      }),
    })),
    pairs: pairs.map(({ plus, minus }) => ({
      plus, minus,
      days: days.slice(-30).map((day, i) => {
        const share = plus === 0 ? 57 + wobble(plus, i) / 2 : 50 + wobble(plus, i) / 2;
        return { day, samples: 900, minutes: 140, share, equalizing: 60, marked: Math.abs(share - 50) > 5 };
      }),
    })),
  };
}

/** Preview: an external balancer that works in the afternoon (top of charge), the BMS balancing three cells near full. */
export function demoBalancer(from: number, to: number, slices: number): BalancerTimeline {
  const width = (to - from) / Math.max(1, slices);
  const hour = (t: number) => ((t / 3_600_000) % 24 + 24) % 24;
  const list: BalancerSlice[] = Array.from({ length: slices }, (_, i) => {
    const a = Math.round(from + i * width), b = Math.round(from + (i + 1) * width), ms = b - a, h = hour((a + b) / 2);
    const on = h > 13 && h < 17, bms = h > 15 && h < 16.5;
    return { from: a, to: b, active: on ? ms : 0, inactive: on ? 0 : ms, unknown: 0, unassigned: 0, bal: bms ? ms : 0, idle: bms ? 0 : ms, no_status: 0, cells: bms ? 3 : 0, minutes: false };
  });
  const total = list.reduce((s, x) => ({ ...s, active: s.active + x.active, inactive: s.inactive + x.inactive, bal: s.bal + x.bal, idle: s.idle + x.idle, cells: Math.max(s.cells, x.cells) }),
    { from, to, active: 0, inactive: 0, unknown: 0, unassigned: 0, bal: 0, idle: 0, no_status: 0, cells: 0, minutes: false });
  return { from, to, slices: list, total, devices: ["Demo 4 A"], first_assigned: from - 86_400_000, measured: false };
}

/** Preview: a 16-cell pack; in pack 03 cell 5 has less capacity, cell 9 more resistance, cell 12 reads 40 mV high;
 *  elsewhere cell 2 has an SOC offset. */
export function demoCells(pack: number, from: number, to: number, slices: number): CellAnalysis {
  const n = 16, hour = (t: number) => ((t / 3_600_000) % 24 + 24) % 24;
  const base = (k: number): Omit<CellResult, "cell"> => ({ rest: (k % 3) - 1, rest_rows: 4_000, load: (k % 3) - 1, top: 2 - (k % 4), bottom: (k % 4) - 2,
    top_corr: 2 - (k % 4), bottom_corr: (k % 4) - 2, r_mohm: 0.42 + (k % 3) * 0.01, r_pct: 100 + ((k % 3) - 1) * 2, steps: 212, order: 4 + (k % 9), jumps: 0, class: "ok", reason: { key: "within" } });
  const odd: Record<number, Partial<CellResult>> = pack === 3 ? {
    5: { top: 38, bottom: -27, top_corr: 36, bottom_corr: -26, order: 1.2, class: "capacity", reason: { key: "capacity", top: 36, bottom: -26 } },
    9: { r_mohm: 0.71, r_pct: 168, top: 21, bottom: -18, top_corr: 1, bottom_corr: -2, class: "resistance", reason: { key: "resistance", pct: 168, steps: 212 } },
    12: { rest: 40, load: 41, top: 39, bottom: 40, top_corr: 39, bottom_corr: 40, class: "measurement", reason: { key: "offset", rest: 40, load: 41 } },
  } : { 2: { rest: 7, top: 31, bottom: 19, top_corr: 30, bottom_corr: 19, class: "soc_offset", reason: { key: "same_sign", top: 30, bottom: 19 } } };
  const cells = Array.from({ length: n }, (_, i) => ({ cell: i + 1, ...base(i + 1), ...odd[i + 1] }));
  const width = (to - from) / Math.max(1, slices);
  const heat = cells.map((c) => Array.from({ length: slices }, (_, j) => {
    const h = hour(from + (j + 0.5) * width), top = h > 13 && h < 16, bottom = h > 4 && h < 6;
    return top ? (c.top ?? 0) : bottom ? (c.bottom ?? 0) : (c.rest ?? 0);
  }));
  return { from, to, cell_count: n, rows: 240_000, incomplete: 12, minute_rows: 0, balancer_active: 9_000, balancer_unknown: 0, balancer: true,
    rest_rows: 64_000, top_rows: 6_100, bottom_rows: 2_300, load_rows: 90_000, bms_left_out: 1_400, rest_no_status: 0, steps: 212, r_median: 0.42, charges: 6, cells, heat };
}

/** Preview: a day of a 12-pack bank (charging by day, discharging at night), pack 01 with a weak share. */
export function demoSeries(from: number, to: number, packs: number[], cellsPack: number | null, maxPoints: number): Series {
  const step = Math.max((to - from) / maxPoints, 15_000), n = Math.max(1, Math.ceil((to - from) / step));
  const x = Array.from({ length: n }, (_, i) => from + i * step);
  const hour = (t: number) => ((t / 3_600_000) % 24 + 24) % 24;
  const total = (t: number) => { const h = hour(t); return h > 9 && h < 16 ? 160 * Math.sin(((h - 9) / 7) * Math.PI) : h > 18 || h < 6 ? -45 : 5; };
  const soc = (t: number) => { const h = hour(t); return h > 9 && h < 16 ? 30 + ((h - 9) / 7) * 65 : h >= 16 && h <= 18 ? 95 : 95 - (((h - 18 + 24) % 24) / 12) * 60; };
  const r = (a: number, i: number) => Math.sin(a * 12.9898 + i * 78.233) * 0.5;
  const out: Series["packs"] = {};
  for (const a of packs) {
    const share = a === 1 ? 0.55 : 1 + r(a, 0) * 0.08;
    const cur = x.map((t) => (total(t) / packs.length) * share);
    const cmax = x.map((t, i) => 3.3 + soc(t) / 1000 + (soc(t) > 90 ? (soc(t) - 90) / 40 : 0) + r(a, i) * 0.004);
    out[a] = {
      current: cur, soc: x.map((t) => soc(t) + r(a, 1) * 4), voltage: cmax.map((v) => v * 16 - 0.05),
      cell_max: cmax, cell_min: cmax.map((v, i) => v - 0.006 - Math.abs(r(a, i)) * 0.006), delta: cmax.map((_, i) => 6 + Math.abs(r(a, i)) * 6),
      temp_max: x.map((t) => 22 + Math.abs(total(t)) / 40 + r(a, 2)), temp_min: x.map((t) => 20 + Math.abs(total(t)) / 60 + r(a, 3)),
    };
  }
  const sys = { current: x.map(total), soc: x.map(soc), voltage: x.map((t) => 52.8 + soc(t) / 50), ccl: x.map((t) => (soc(t) > 95 ? 60 : 300)),
    dcl: x.map(() => 300), cvl: x.map(() => 56.8), cell_max: x.map((t) => 3.31 + soc(t) / 1000), cell_min: x.map((t) => 3.29 + soc(t) / 1000) };
  const cells = cellsPack === null ? [] : Array.from({ length: 16 }, (_, c) => x.map((t) => 3.3 + soc(t) / 1000 + r(c, 4) * 0.01));
  return { from, to, step, x, packs: out, system: sys, cells, events: [{ pack: 1, key: "alarm.ev3.b1", severity: "warning", start: from + (to - from) * 0.6, end: from + (to - from) * 0.63 }] };
}
