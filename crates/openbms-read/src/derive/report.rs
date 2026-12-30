//! `history/report.ts` `packRows`: the health report's verdict per pack against the others (each against the median of
//! the others): the rest spread's trend, the flags (cycles, spread, rising spread, warm, counter cleared) and the
//! comparisons that could not be made (`unrated`), over the whole selected cohort.

use crate::query::health::{PackDay, PackReport};
use serde_json::{json, Value};

const DAY: f64 = 86_400_000.0;
pub const CYCLE_RATE_ABOVE: f64 = 0.25;
pub const CYCLE_MEDIAN_GAIN_MIN: f64 = 8.0;
pub const CYCLE_ABOVE_MIN: f64 = 2.0;
pub const SPREAD_FACTOR: f64 = 1.5;
pub const SPREAD_ABOVE_MV: f64 = 10.0;
pub const SPREAD_RISE_MV: f64 = 10.0;
pub const WARM_ABOVE_C: f64 = 5.0;
pub const REST_ROWS_MIN: u32 = 30;
pub const TREND_ROWS_RAW: u32 = 180;
pub const TREND_ROWS_MINUTE: u32 = 30;
pub const TREND_MINUTES_MIN: u32 = 60;
pub const TEMP_SLOTS_MIN: usize = 4;
pub const TREND_DAYS_MIN: usize = 3;

/// `Trend`: "up" | "down" | "flat" and the change over the span.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Trend {
    pub dir: &'static str,
    pub change: f64,
}

/// `trend(points, flat)`: the least-squares change over the days; None with fewer than 3 values.
pub fn trend(points: &[(i64, Option<f64>)], flat: f64) -> Option<Trend> {
    let p: Vec<(i64, f64)> = points.iter().filter_map(|(d, v)| v.map(|v| (*d, v))).collect();
    if p.len() < 3 {
        return None;
    }
    let xs: Vec<f64> = p.iter().map(|x| (x.0 - p[0].0) as f64 / DAY).collect();
    let n = p.len() as f64;
    let mx = xs.iter().sum::<f64>() / n;
    let my = p.iter().map(|x| x.1).sum::<f64>() / n;
    let (mut sxy, mut sxx) = (0.0, 0.0);
    for (i, x) in p.iter().enumerate() {
        sxy += (xs[i] - mx) * (x.1 - my);
        sxx += (xs[i] - mx).powi(2);
    }
    let change = if sxx != 0.0 { sxy / sxx * (xs[xs.len() - 1] - xs[0]) } else { 0.0 };
    Some(Trend { dir: if change.abs() < flat { "flat" } else if change > 0.0 { "up" } else { "down" }, change })
}

/// `median` (the mean of the two middle values for an even count).
pub fn median(xs: &[f64]) -> Option<f64> {
    if xs.is_empty() {
        return None;
    }
    let mut s = xs.to_vec();
    s.sort_by(f64::total_cmp);
    let m = s.len() >> 1;
    Some(if s.len() % 2 == 1 { s[m] } else { (s[m - 1] + s[m]) / 2.0 })
}

/// `trendDays`: the days of the kind of the last day with rest values, after the last day of the other kind, each with
/// enough rest rows in enough minutes; none below TREND_DAYS_MIN.
pub fn trend_days(days: &[PackDay]) -> Vec<&PackDay> {
    let spread: Vec<&PackDay> = days.iter().filter(|d| d.spread_p95.is_some()).collect();
    let Some(kind) = spread.iter().rev().find(|d| d.rest_p95.is_some()).map(|d| d.spread_raw) else { return vec![] };
    let mut i = spread.len();
    while i > 0 && spread[i - 1].spread_raw == kind {
        i -= 1;
    }
    let out: Vec<&PackDay> = spread[i..]
        .iter()
        .copied()
        .filter(|d| d.rest_p95.is_some() && d.rest_rows >= if d.spread_raw { TREND_ROWS_RAW } else { TREND_ROWS_MINUTE } && d.rest_minutes >= TREND_MINUTES_MIN)
        .collect();
    if out.len() >= TREND_DAYS_MIN { out } else { vec![] }
}

fn last_of<T: Copy>(days: &[PackDay], f: impl Fn(&PackDay) -> Option<T>) -> Option<T> {
    days.iter().rev().find_map(f)
}

/// `restDayOf`: the latest day on which at least two packs have REST_ROWS_MIN rest rows of one kind, with that kind.
fn rest_day_of(packs: &[PackReport]) -> Option<(i64, bool)> {
    let mut by_day: std::collections::BTreeMap<i64, (u32, u32)> = Default::default();
    for p in packs {
        for d in p.days.iter().filter(|d| d.rest_p95.is_some() && d.rest_rows >= REST_ROWS_MIN) {
            let c = by_day.entry(d.day).or_default();
            if d.spread_raw {
                c.0 += 1;
            } else {
                c.1 += 1;
            }
        }
    }
    by_day.iter().rev().find(|(_, c)| c.0 >= 2 || c.1 >= 2).map(|(d, c)| (*d, c.0 >= c.1))
}

/// `tempSlotsOf`: the quarter hours (day, slot) in which every pack with temperatures has a value; none below
/// TEMP_SLOTS_MIN of them.
fn temp_slots_of(packs: &[PackReport]) -> std::collections::BTreeSet<(i64, usize)> {
    let with: Vec<&PackReport> = packs.iter().filter(|p| p.days.iter().any(|d| d.temp_max.is_some())).collect();
    let mut seen: std::collections::BTreeMap<(i64, usize), usize> = Default::default();
    for p in &with {
        for d in &p.days {
            for (i, v) in d.temp_slots.iter().enumerate() {
                if v.is_some() {
                    *seen.entry((d.day, i)).or_default() += 1;
                }
            }
        }
    }
    let out: std::collections::BTreeSet<(i64, usize)> = seen.into_iter().filter(|(_, n)| *n == with.len()).map(|(k, _)| k).collect();
    if out.len() >= TEMP_SLOTS_MIN { out } else { Default::default() }
}

/// A pack's row (`PackRow`).
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub pack: u8,
    pub rest_p50: Option<i64>,
    pub rest_p95: Option<i64>,
    pub load_p95: Option<i64>,
    pub rest_trend: Option<Trend>,
    pub cycles: Option<i64>,
    pub rate: Option<f64>,
    pub temp_max: Option<f64>,
    pub flags: Vec<Value>,
    pub unrated: Vec<&'static str>,
    pub rate_short: bool,
}

/// `packRows(r)`.
pub fn pack_rows(packs: &[PackReport]) -> Vec<Row> {
    let rest_day = rest_day_of(packs);
    let slots = temp_slots_of(packs);
    struct X {
        row: Row,
        resets: u32,
        gained: Option<i64>,
        span: Option<i64>,
        rest_cmp: Option<f64>,
        temp_cmp: Option<f64>,
    }
    let xs: Vec<X> = packs
        .iter()
        .map(|p| {
            let temps: Vec<f64> = p.days.iter().filter_map(|d| d.temp_max).collect();
            let common: Vec<f64> = p.days.iter().flat_map(|d| d.temp_slots.iter().enumerate().filter_map(|(i, v)| v.filter(|_| slots.contains(&(d.day, i))))).collect();
            let cmp = rest_day.and_then(|(day, raw)| p.days.iter().find(|d| d.day == day && d.rest_p95.is_some() && d.rest_rows >= REST_ROWS_MIN && d.spread_raw == raw));
            X {
                row: Row {
                    pack: p.pack,
                    rest_p50: last_of(&p.days, |d| d.rest_p50),
                    rest_p95: last_of(&p.days, |d| d.rest_p95),
                    load_p95: last_of(&p.days, |d| d.spread_p95),
                    rest_trend: trend(&trend_days(&p.days).iter().map(|d| (d.day, d.rest_p95.map(|v| v as f64))).collect::<Vec<_>>(), 3.0),
                    cycles: last_of(&p.days, |d| d.cycles),
                    rate: p.cycles_per_30d,
                    temp_max: (!temps.is_empty()).then(|| temps.iter().copied().fold(f64::NEG_INFINITY, f64::max)),
                    flags: vec![],
                    unrated: vec![],
                    rate_short: p.cycles_per_30d.is_none() && p.cycles_gained.is_some(),
                },
                resets: p.cycle_resets,
                gained: p.cycles_gained,
                span: p.cycles_span_ms,
                rest_cmp: cmp.and_then(|d| d.rest_p95).map(|v| v as f64),
                temp_cmp: (!common.is_empty()).then(|| common.iter().copied().fold(f64::NEG_INFINITY, f64::max)),
            }
        })
        .collect();
    let rated: Vec<usize> = (0..xs.len()).filter(|i| xs[*i].row.rate.is_some() && xs[*i].gained.is_some() && xs[*i].span.is_some()).collect();
    let spans: Vec<i64> = rated.iter().filter_map(|i| xs[*i].span).collect();
    let comparable = rated.len() >= 2 && xs.iter().all(|x| x.resets == 0) && spans.iter().max().zip(spans.iter().min()).is_some_and(|(a, b)| (a - b) as f64 <= DAY);
    let others = |set: &[usize], me: usize, f: &dyn Fn(&X) -> f64| median(&set.iter().filter(|i| **i != me).map(|i| f(&xs[*i])).collect::<Vec<_>>());
    let rest_rows: Vec<usize> = (0..xs.len()).filter(|i| xs[*i].rest_cmp.is_some()).collect();
    let temp_rows: Vec<usize> = (0..xs.len()).filter(|i| xs[*i].temp_cmp.is_some()).collect();
    let mut out = vec![];
    for (k, x) in xs.iter().enumerate() {
        let mut row = x.row.clone();
        let rate_med = others(&rated, k, &|y| y.row.rate.unwrap_or(0.0));
        let gain_med = others(&rated, k, &|y| y.gained.unwrap_or(0) as f64);
        if let (true, true, Some(rm), Some(gm)) = (comparable, rated.contains(&k), rate_med, gain_med) {
            let (rate, gained) = (x.row.rate.unwrap_or(0.0), x.gained.unwrap_or(0) as f64);
            if rm != 0.0 && gm >= CYCLE_MEDIAN_GAIN_MIN && rate > rm * (1.0 + CYCLE_RATE_ABOVE) && gained - gm >= CYCLE_ABOVE_MIN {
                row.flags.push(json!({ "key": "cycles", "pct": js_round((rate / rm - 1.0) * 100.0) }));
            }
        }
        let rest_med = others(&rest_rows, k, &|y| y.rest_cmp.unwrap_or(0.0));
        if let (Some(v), Some(m)) = (x.rest_cmp, rest_med) {
            if v > m * SPREAD_FACTOR && v >= m + SPREAD_ABOVE_MV {
                row.flags.push(json!({ "key": "spread", "mv": v, "median": m }));
            }
        }
        if rest_day.is_none() {
            row.unrated.push("spread");
        } else if x.rest_cmp.is_none() {
            row.unrated.push("spreadPack");
        }
        if let Some(t) = row.rest_trend.filter(|t| t.change >= SPREAD_RISE_MV) {
            row.flags.push(json!({ "key": "spreadRising", "mv": js_round(t.change) }));
        }
        let temp_med = others(&temp_rows, k, &|y| y.temp_cmp.unwrap_or(0.0));
        if let (Some(v), Some(m)) = (x.temp_cmp, temp_med) {
            if v >= m + WARM_ABOVE_C {
                row.flags.push(json!({ "key": "warm", "c": v, "median": m }));
            }
        }
        if x.temp_cmp.is_none() || temp_med.is_none() {
            row.unrated.push("warm");
        }
        if x.resets > 0 {
            row.flags.push(json!({ "key": "counterCleared", "count": x.resets }));
        }
        out.push(row);
    }
    out
}

/// JS `Math.round` (halves up).
fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}
