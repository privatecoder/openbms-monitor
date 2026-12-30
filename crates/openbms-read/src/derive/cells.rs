//! `cells/rules.ts`, `cells/packCheck.ts` and `cells/paramCheck.ts`: what a cell's datasheet allows (charge and discharge
//! current at a temperature and SOC, the charge temperature range of its derating table) and which BMS parameters leave
//! it. A cell is read from the database's JSON shape (`data/schema/cells.schema.json`), numbers only.

use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub temp_c: Option<f64>,
    pub temp_min_c: Option<f64>,
    pub temp_max_c: Option<f64>,
    pub soc_min_pct: Option<f64>,
    pub soc_max_pct: Option<f64>,
    pub value: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Derating {
    /// basis "C" (else "P")
    pub c_basis: bool,
    pub linear: bool,
    pub points: Vec<Point>,
}

/// The numbers of a cell the checks use.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cell {
    pub nominal_ah: Option<f64>,
    pub nominal_energy_wh: Option<f64>,
    pub nominal_v: Option<f64>,
    pub charge_cutoff_v: Option<f64>,
    pub discharge_cutoff_v: Option<f64>,
    pub max_charge_a: Option<f64>,
    pub max_discharge_a: Option<f64>,
    pub charge_min_c: Option<f64>,
    pub charge_max_c: Option<f64>,
    pub discharge_min_c: Option<f64>,
    pub discharge_max_c: Option<f64>,
    /// (value, basis "C")
    pub standard_charge: Option<(f64, bool)>,
    pub derating: Option<Derating>,
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64().filter(|x| x.is_finite())
}

/// A cell from its database entry; a derating point without a number is left out.
pub fn cell_of(c: &Value) -> Cell {
    let basis = |v: &Value| match v.as_str() {
        Some("C") => Some(true),
        Some("P") => Some(false),
        _ => None,
    };
    let derating = basis(&c["charge_derating"]["basis"]).zip(c["charge_derating"]["points"].as_array()).map(|(c_basis, pts)| Derating {
        c_basis,
        linear: c["charge_derating"]["interpolation"].as_str() == Some("linear"),
        points: pts
            .iter()
            .filter_map(|p| {
                Some(Point { temp_c: num(&p["temp_c"]), temp_min_c: num(&p["temp_min_c"]), temp_max_c: num(&p["temp_max_c"]), soc_min_pct: num(&p["soc_min_pct"]), soc_max_pct: num(&p["soc_max_pct"]), value: num(&p["value"])? })
            })
            .collect(),
    });
    Cell {
        nominal_ah: num(&c["capacity"]["nominal_ah"]),
        nominal_energy_wh: num(&c["capacity"]["nominal_energy_wh"]),
        nominal_v: num(&c["voltage"]["nominal_v"]),
        charge_cutoff_v: num(&c["voltage"]["charge_cutoff_v"]),
        discharge_cutoff_v: num(&c["voltage"]["discharge_cutoff_v"]),
        max_charge_a: num(&c["current"]["max_continuous_charge_a"]),
        max_discharge_a: num(&c["current"]["max_continuous_discharge_a"]),
        charge_min_c: num(&c["temperature"]["charge_min_c"]),
        charge_max_c: num(&c["temperature"]["charge_max_c"]),
        discharge_min_c: num(&c["temperature"]["discharge_min_c"]),
        discharge_max_c: num(&c["temperature"]["discharge_max_c"]),
        standard_charge: num(&c["current"]["standard_charge"]["value"]).zip(basis(&c["current"]["standard_charge"]["basis"])),
        derating,
    }
}

/// `toAmps`: C over the nominal capacity, P over energy / nominal voltage.
pub fn to_amps(cell: &Cell, value: f64, c_basis: bool) -> Option<f64> {
    let ah = cell.nominal_ah;
    if c_basis {
        return ah.map(|ah| value * ah);
    }
    let v = cell.nominal_v?;
    let wh = cell.nominal_energy_wh.or(ah.map(|ah| ah * v))?;
    Some(value * wh / v)
}

#[derive(Clone, Copy)]
struct Axis {
    point: Option<f64>,
    min: Option<f64>,
    max: Option<f64>,
}

/// `govern`: the bands containing x (bounds inclusive, a missing one open), plus the nearest points at or below and at
/// or above x (both must exist).
fn govern(items: &[Point], x: f64, axis: impl Fn(&Point) -> Axis) -> Vec<Point> {
    let mut out: Vec<Point> = items
        .iter()
        .filter(|i| {
            let a = axis(i);
            a.point.is_none() && a.min.unwrap_or(f64::NEG_INFINITY) <= x && x <= a.max.unwrap_or(f64::INFINITY)
        })
        .copied()
        .collect();
    let pts: Vec<&Point> = items.iter().filter(|i| axis(i).point.is_some()).collect();
    if !pts.is_empty() {
        let vals = sorted_unique(pts.iter().filter_map(|i| axis(i).point).collect());
        let lo = vals.iter().copied().rfind(|v| *v <= x);
        let hi = vals.iter().copied().find(|v| *v >= x);
        if let (Some(lo), Some(hi)) = (lo, hi) {
            out.extend(pts.iter().filter(|i| axis(i).point == Some(lo) || axis(i).point == Some(hi)).map(|p| **p));
        }
    }
    out
}

fn sorted_unique(mut v: Vec<f64>) -> Vec<f64> {
    v.sort_by(f64::total_cmp);
    v.dedup_by(|a, b| a == b);
    v
}

fn temp_axis(p: &Point) -> Axis {
    Axis { point: p.temp_c, min: p.temp_min_c, max: p.temp_max_c }
}

/// A row without SOC bounds applies to every SOC (band 0–100 %).
fn soc_axis(p: &Point) -> Axis {
    match (p.soc_min_pct, p.soc_max_pct) {
        (Some(a), Some(b)) if a == b => Axis { point: Some(a), min: None, max: None },
        (a, b) => Axis { point: None, min: Some(a.unwrap_or(0.0)), max: Some(b.unwrap_or(100.0)) },
    }
}

fn by_soc(rows: &[Point], soc: Option<f64>) -> Vec<Point> {
    match soc {
        None => rows.to_vec(),
        Some(s) => govern(rows, s, soc_axis),
    }
}

fn min_of(vals: impl Iterator<Item = f64>) -> f64 {
    vals.fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.min(v)))).unwrap_or(0.0)
}

/// `allowedChargeRate`: between two points and on shared band bounds the lower value; outside the table 0; unknown SOC
/// the lowest over all SOC rows. None without a derating table.
pub fn allowed_charge_rate(cell: &Cell, temp_c: f64, soc: Option<f64>) -> Option<f64> {
    let d = cell.derating.as_ref()?;
    if d.linear {
        return Some(linear(&d.points, temp_c, soc));
    }
    Some(min_of(by_soc(&govern(&d.points, temp_c, temp_axis), soc).iter().map(|p| p.value)))
}

/// Temperature bands constant, temperature points interpolated per SOC row group; SOC still by the lower rule.
fn linear(points: &[Point], temp_c: f64, soc: Option<f64>) -> f64 {
    let rows = by_soc(points, soc);
    let mut vals: Vec<f64> = rows
        .iter()
        .filter(|p| p.temp_c.is_none() && p.temp_min_c.unwrap_or(f64::NEG_INFINITY) <= temp_c && temp_c <= p.temp_max_c.unwrap_or(f64::INFINITY))
        .map(|p| p.value)
        .collect();
    type Group = ((Option<f64>, Option<f64>), Vec<Point>);
    let mut groups: Vec<Group> = vec![];
    for p in rows.iter().filter(|p| p.temp_c.is_some()) {
        let k = (p.soc_min_pct, p.soc_max_pct);
        match groups.iter_mut().find(|(g, _)| *g == k) {
            Some((_, list)) => list.push(*p),
            None => groups.push((k, vec![*p])),
        }
    }
    for (_, g) in &groups {
        let at = |t: f64| min_of(g.iter().filter(|p| p.temp_c == Some(t)).map(|p| p.value));
        let temps = sorted_unique(g.iter().filter_map(|p| p.temp_c).collect());
        let lo = temps.iter().copied().rfind(|t| *t <= temp_c);
        let hi = temps.iter().copied().find(|t| *t >= temp_c);
        let (Some(lo), Some(hi)) = (lo, hi) else { continue };
        vals.push(if lo == hi { at(lo) } else { at(lo) + (at(hi) - at(lo)) * (temp_c - lo) / (hi - lo) });
    }
    min_of(vals.into_iter())
}

/// `probes`: the bounds within [lo, hi] and the midpoints between them.
fn probes(bounds: &[f64], lo: f64, hi: f64) -> Vec<f64> {
    let b = sorted_unique(bounds.iter().copied().filter(|x| *x >= lo && *x <= hi).collect());
    let mut out = b.clone();
    for i in 1..b.len() {
        out.push((b[i - 1] + b[i]) / 2.0);
    }
    out
}

fn crossings(cell: &Cell) -> Vec<f64> {
    let Some(d) = cell.derating.as_ref().filter(|d| d.linear) else { return vec![] };
    let temps = sorted_unique(d.points.iter().filter_map(|p| p.temp_c).collect());
    let mut out = vec![];
    for i in 1..temps.len() {
        out.push(temps[i - 1] + (temps[i] - temps[i - 1]) * 0.001);
        out.push(temps[i] - (temps[i] - temps[i - 1]) * 0.001);
    }
    out
}

/// `chargeIntervals` as far as `effectiveChargeRange` needs them: the temperature intervals (min, max) in which the
/// table allows charging at some SOC. None without a derating table.
pub fn charge_intervals(cell: &Cell) -> Option<Vec<(f64, f64)>> {
    let d = cell.derating.as_ref()?;
    let tb: Vec<f64> = d.points.iter().flat_map(|p| [p.temp_c, p.temp_min_c, p.temp_max_c]).flatten().collect();
    if tb.is_empty() {
        return Some(vec![]);
    }
    let (t_lo, t_hi) = (tb.iter().copied().fold(f64::INFINITY, f64::min), tb.iter().copied().fold(f64::NEG_INFINITY, f64::max));
    let mut all = vec![t_lo - 1.0];
    all.extend(probes(&tb, t_lo, t_hi));
    all.extend(crossings(cell));
    all.push(t_hi + 1.0);
    let temps = sorted_unique(all);
    let mut soc_bounds = vec![0.0, 100.0];
    soc_bounds.extend(d.points.iter().flat_map(|p| [p.soc_min_pct, p.soc_max_pct]).flatten());
    let socs = probes(&soc_bounds, 0.0, 100.0);
    let pos: Vec<bool> = temps.iter().map(|t| socs.iter().any(|s| allowed_charge_rate(cell, *t, Some(*s)).unwrap_or(0.0) > 0.0)).collect();
    let is_bound = |x: f64| tb.contains(&x);
    let mut out = vec![];
    let mut i = 0;
    while i < temps.len() {
        if !pos[i] || (i > 0 && pos[i - 1]) {
            i += 1;
            continue;
        }
        let mut j = i;
        while j + 1 < temps.len() && pos[j + 1] {
            j += 1;
        }
        let (first, last) = (temps[i], temps[j]);
        let starts_inside = !is_bound(first) && first != t_lo - 1.0;
        let ends_inside = !is_bound(last) && last != t_hi + 1.0;
        let min = if starts_inside { temps[i - 1] } else if first == t_lo - 1.0 { t_lo } else { first };
        let max = if ends_inside { temps[j + 1] } else if last == t_hi + 1.0 { t_hi } else { last };
        out.push((min, max));
        i += 1;
    }
    Some(out)
}

/// `effectiveChargeRange`: the outer bounds of the charge intervals; None if charging is never allowed.
pub fn effective_charge_range(cell: &Cell) -> Option<(f64, f64)> {
    let iv = charge_intervals(cell)?;
    Some((iv.first()?.0, iv.last()?.1))
}

/// `allowedChargeA(cell, parallel, temps, soc)`: with a derating table the lower value of the coldest and the warmest
/// cell (capped by the continuous current); without one the continuous current inside the charge range, 0 outside.
pub fn allowed_charge_a(cell: &Cell, parallel: f64, temps: &[f64], soc: Option<f64>) -> Option<f64> {
    if temps.is_empty() {
        return None;
    }
    let lo = temps.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = temps.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if let Some(d) = cell.derating.as_ref() {
        let rates: Vec<f64> = [allowed_charge_rate(cell, lo, soc), allowed_charge_rate(cell, hi, soc)].into_iter().flatten().collect();
        let amps: Vec<Option<f64>> = rates.iter().map(|r| to_amps(cell, *r, d.c_basis)).collect();
        if amps.is_empty() || amps.iter().any(Option::is_none) {
            return None;
        }
        let from_table = amps.into_iter().flatten().fold(f64::INFINITY, f64::min);
        return Some(cell.max_charge_a.map_or(from_table, |cap| from_table.min(cap)) * parallel);
    }
    let (cap, min, max) = (cell.max_charge_a?, cell.charge_min_c?, cell.charge_max_c?);
    Some(if lo >= min && hi <= max { cap * parallel } else { 0.0 })
}

/// `allowedDischargeA`: the continuous discharge current inside the discharge range, 0 outside.
pub fn allowed_discharge_a(cell: &Cell, parallel: f64, temps: &[f64]) -> Option<f64> {
    let (cap, min, max) = (cell.max_discharge_a?, cell.discharge_min_c?, cell.discharge_max_c?);
    if temps.is_empty() {
        return None;
    }
    let lo = temps.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = temps.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    Some(if lo >= min && hi <= max { cap * parallel } else { 0.0 })
}

/// `standardChargeA`: the recommended charge current of the pack.
pub fn standard_charge_a(cell: &Cell, parallel: f64) -> Option<f64> {
    let (v, c) = cell.standard_charge?;
    to_amps(cell, v, c).map(|a| a * parallel)
}

/// `ParamLimit` kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Max,
    MaxAbs,
    Min,
    Rated,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Max => "max",
            Kind::MaxAbs => "maxAbs",
            Kind::Min => "min",
            Kind::Rated => "rated",
        }
    }
}

pub const RATED: usize = 58;
pub const SERIES: usize = 65;
const RATED_TOLERANCE: f64 = 0.02;

/// JS `Math.round(x * 10^d) / 10^d` (halves up).
fn round(x: f64, d: i32) -> f64 {
    let f = 10f64.powi(d);
    (x * f + 0.5).floor() / f
}

/// `paramLimits(cell, parallel, series)`: the datasheet limit per parameter index (alarm and protection thresholds).
pub fn param_limits(cell: &Cell, parallel: f64, series: f64) -> Vec<(usize, Kind, f64)> {
    let mut out: Vec<(usize, Kind, f64)> = vec![];
    let mut put = |indices: &[usize], kind: Kind, limit: Option<f64>| {
        if let Some(l) = limit {
            for i in indices {
                match out.iter_mut().find(|x| x.0 == *i) {
                    Some(x) => *x = (*i, kind, l),
                    None => out.push((*i, kind, l)),
                }
            }
        }
    };
    put(&[0, 4], Kind::Max, cell.charge_cutoff_v);
    put(&[2, 6], Kind::Min, cell.discharge_cutoff_v);
    if series > 0.0 {
        put(&[10, 14], Kind::Max, cell.charge_cutoff_v.map(|v| round(v * series, 2)));
        put(&[12, 16], Kind::Min, cell.discharge_cutoff_v.map(|v| round(v * series, 2)));
    }
    let range = effective_charge_range(cell).or(cell.charge_min_c.zip(cell.charge_max_c));
    put(&[20, 24], Kind::Max, range.map(|r| r.1));
    put(&[22, 26], Kind::Min, range.map(|r| r.0));
    put(&[28, 32], Kind::Max, cell.discharge_max_c);
    put(&[30, 34], Kind::Min, cell.discharge_min_c);
    put(&[50, 54], Kind::Max, cell.max_charge_a.map(|a| a * parallel));
    put(&[52, 55], Kind::MaxAbs, cell.max_discharge_a.map(|a| a * parallel));
    put(&[RATED], Kind::Rated, cell.nominal_ah.map(|a| a * parallel));
    out
}

/// `checkParam`: "ok", "over" or "note" (the rated capacity).
pub fn check_param(kind: Kind, limit: f64, value: f64) -> &'static str {
    match kind {
        Kind::Rated => {
            if (value - limit).abs() <= limit * RATED_TOLERANCE {
                "ok"
            } else {
                "note"
            }
        }
        Kind::Min => {
            if value < limit - 1e-6 {
                "over"
            } else {
                "ok"
            }
        }
        Kind::Max | Kind::MaxAbs => {
            let x = if kind == Kind::MaxAbs { value.abs() } else { value };
            if x > limit + 1e-6 {
                "over"
            } else {
                "ok"
            }
        }
    }
}

/// `paramFindings`: every parameter that leaves the datasheet (index, level), with the series count of the values.
pub fn param_findings(cell: &Cell, parallel: f64, values: &[f64]) -> Vec<(usize, &'static str)> {
    let series = values.get(SERIES).map_or(0.0, |s| round(*s, 0));
    let mut out = vec![];
    for (i, kind, limit) in param_limits(cell, parallel, series) {
        // a value the block does not have (`undefined` in the UI) is not checked
        let Some(v) = values.get(i).filter(|v| v.is_finite()) else { continue };
        let r = check_param(kind, limit, *v);
        if r != "ok" {
            out.push((i, r));
        }
    }
    out
}
