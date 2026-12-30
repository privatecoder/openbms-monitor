//! The chart data from the recording (`history.sqlite`), on a reader connection: every requested pack and the master
//! on a common time grid. Moved here from the app's `history.rs` unchanged in behaviour; the app re-exports it.

use super::e2s;
use rusqlite::{params, Connection};
use serde::Serialize;
use std::collections::BTreeMap;

/// Sum and count for a weighted mean, and the extremes.
#[derive(Default, Clone)]
pub struct Acc {
    pub sum: f64,
    pub n: f64,
    pub max: Option<i64>,
    pub min: Option<i64>,
}
impl Acc {
    pub fn add(&mut self, v: Option<i64>, w: i64) {
        if let Some(v) = v {
            self.sum += v as f64 * w as f64;
            self.n += w as f64;
            self.max = Some(self.max.map_or(v, |m| m.max(v)));
            self.min = Some(self.min.map_or(v, |m| m.min(v)));
        }
    }
    pub fn mean(&self) -> Option<i64> {
        (self.n > 0.0).then_some((self.sum / self.n).round() as i64)
    }
}

pub fn unblob_u16(b: &[u8]) -> Vec<i64> {
    b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c) as i64).collect()
}
pub fn unblob_i16(b: &[u8]) -> Vec<i64> {
    b.as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes(*c) as i64).collect()
}

/// `pack IN (…)` for a list of addresses; an empty list matches no row (never pack 00).
pub fn pack_list(packs: &[u8]) -> String {
    if packs.is_empty() { "NULL".to_string() } else { packs.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(",") }
}

/// The packs a site has data of (for an export of everything).
pub fn site_packs(db: &Connection, site: &str) -> Result<Vec<u8>, String> {
    let mut stmt = db.prepare("SELECT pack FROM site_packs WHERE site = ?1 ORDER BY pack").map_err(e2s)?;
    let rows = stmt.query_map([site], |r| r.get(0)).map_err(e2s)?.collect::<rusqlite::Result<Vec<u8>>>().map_err(e2s);
    rows
}

#[derive(Serialize, Default)]
pub struct PackCols {
    pub current: Vec<Option<f64>>,
    pub soc: Vec<Option<f64>>,
    pub voltage: Vec<Option<f64>>,
    pub cell_max: Vec<Option<f64>>,
    pub cell_min: Vec<Option<f64>>,
    pub delta: Vec<Option<f64>>,
    pub temp_max: Vec<Option<f64>>,
    pub temp_min: Vec<Option<f64>>,
    /// only with `series_with(.., extra)` (the MCP server): remaining capacity (mean, Ah), ambient and power stage
    /// temperature (max, °C), cycles (max)
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub remaining: Vec<Option<f64>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ambient: Vec<Option<f64>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mosfet: Vec<Option<f64>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cycles: Vec<Option<f64>>,
}

#[derive(Serialize, Default)]
pub struct SystemCols {
    pub current: Vec<Option<f64>>,
    pub soc: Vec<Option<f64>>,
    pub voltage: Vec<Option<f64>>,
    pub ccl: Vec<Option<f64>>,
    pub dcl: Vec<Option<f64>>,
    pub cvl: Vec<Option<f64>>,
    pub cell_max: Vec<Option<f64>>,
    pub cell_min: Vec<Option<f64>>,
}

#[derive(Serialize)]
pub struct Event {
    pub pack: u8,
    pub key: String,
    pub severity: String,
    pub start: i64,
    pub end: Option<i64>,
}

#[derive(Serialize)]
pub struct Series {
    pub from: i64,
    pub to: i64,
    /// bucket width (ms) and bucket start times
    pub step: f64,
    pub x: Vec<i64>,
    pub packs: BTreeMap<u8, PackCols>,
    pub system: Option<SystemCols>,
    /// all packs' cells of `cells_pack`: cells[i][bucket]
    pub cells: Vec<Vec<Option<f64>>>,
    pub events: Vec<Event>,
}

/// A time grid over [from, to] with at most `max` buckets, none finer than 1.5 × the typical interval.
struct Grid {
    from: i64,
    step: f64,
    n: usize,
}
impl Grid {
    fn bucket(&self, t: i64) -> Option<usize> {
        if t < self.from {
            return None;
        }
        let b = ((t - self.from) as f64 / self.step) as usize;
        Some(b.min(self.n - 1))
    }
}

/// Bucketed values: weighted mean or extremes, then short holes bridged.
struct Col {
    acc: Vec<Acc>,
}
impl Col {
    fn new(n: usize) -> Self {
        Col { acc: vec![Acc::default(); n] }
    }
    fn finish(&self, how: Reduce, scale: f64, bridge: usize) -> Vec<Option<f64>> {
        let mut out: Vec<Option<f64>> = self
            .acc
            .iter()
            .map(|a| match how {
                Reduce::Mean => (a.n > 0.0).then_some(a.sum / a.n / scale),
                Reduce::Max => a.max.map(|v| v as f64 / scale),
                Reduce::Min => a.min.map(|v| v as f64 / scale),
            })
            .collect();
        // a run of up to `bridge` empty buckets between two values takes the previous value
        let mut last: Option<f64> = None;
        let mut run = 0;
        for i in 0..out.len() {
            match out[i] {
                Some(v) => {
                    if run > 0 && run <= bridge {
                        if let Some(l) = last {
                            for o in &mut out[i - run..i] {
                                *o = Some(l);
                            }
                        }
                    }
                    last = Some(v);
                    run = 0;
                }
                None if last.is_some() => run += 1,
                None => {}
            }
        }
        out
    }
}

#[derive(Clone, Copy)]
enum Reduce {
    Mean,
    Max,
    Min,
}

/// Value rows of the site `?1` (its key, so the primary key serves the query).
pub const IN_SITE: &str = "site = (SELECT id FROM sites WHERE site = ?1)";

/// The data for the charts: every requested pack and the master on a common grid of at most `max_points`.
/// `bridge`: short holes take the previous value (the charts); off, every empty bucket stays `None` (the MCP server,
/// which must not present a carried value as a measurement).
#[allow(clippy::too_many_arguments)]
pub fn series(db: &Connection, site: &str, from: i64, to: i64, packs: &[u8], cells_pack: Option<u8>, max_points: usize, bridge: bool) -> Result<Series, String> {
    series_with(db, site, from, to, packs, cells_pack, max_points, bridge, false)
}

/// `series`, and with `extra` also the pack columns the charts do not draw (`PackCols::remaining` and on).
#[allow(clippy::too_many_arguments)]
pub fn series_with(db: &Connection, site: &str, from: i64, to: i64, packs: &[u8], cells_pack: Option<u8>, max_points: usize, bridge: bool, extra: bool) -> Result<Series, String> {
    let to = to.max(from + 1);
    let sessions = "session IN (SELECT id FROM sessions WHERE site = ?1)";
    let in_site = IN_SITE;
    let in_packs = format!("pack IN ({})", pack_list(packs));

    // typical interval: span per row of the busiest source
    let busiest: i64 = db
        .query_row(
            &format!("SELECT COALESCE(MAX(c), 0) FROM (SELECT COUNT(*) AS c FROM pack WHERE {in_site} AND {in_packs} AND t >= ?2 AND t <= ?3 GROUP BY pack)"),
            params![site, from, to],
            |r| r.get(0),
        )
        .map_err(e2s)?;
    let sys_rows: i64 = db
        .query_row(&format!("SELECT COUNT(*) FROM system WHERE {in_site} AND t >= ?2 AND t <= ?3"), params![site, from, to], |r| r.get(0))
        .map_err(e2s)?;
    let per_source = busiest.max(sys_rows);
    let span = (to - from) as f64;
    let interval = if per_source > 1 { span / per_source as f64 } else { 1000.0 }.max(200.0);
    let step = (span / max_points.max(1) as f64).max(interval * 1.5);
    let n = ((span / step).ceil() as usize).max(1);
    let grid = Grid { from, step, n };
    let bridge = if bridge { ((3.0 * interval).max(step) / step).floor() as usize } else { 0 };

    let mut packs_out = BTreeMap::new();
    {
        // current, soc, voltage, cell max, cell min, cell difference, warmest, coldest; remaining, ambient, power stage,
        // cycles
        let mut cols: BTreeMap<u8, [Col; 12]> = BTreeMap::new();
        let mut st = db
            .prepare(&format!(
                "SELECT pack, t, n, current, soc, voltage, cell_max, cell_min, temp_max, temp_min, remaining, ambient, mosfet, cycles FROM pack WHERE {in_site} AND {in_packs} AND t >= ?2 AND t <= ?3"
            ))
            .map_err(e2s)?;
        let mut q = st.query(params![site, from, to]).map_err(e2s)?;
        while let Some(r) = q.next().map_err(e2s)? {
            let p: u8 = r.get(0).map_err(e2s)?;
            let Some(b) = grid.bucket(r.get(1).map_err(e2s)?) else { continue };
            let w: i64 = r.get(2).map_err(e2s)?;
            let mut v = [None; 11];
            for (i, x) in v.iter_mut().enumerate() {
                *x = r.get::<_, Option<i64>>(3 + i).map_err(e2s)?;
            }
            let [cur, soc, volt, cmax, cmin, tmax, tmin, rem, amb, mos, cyc] = v;
            let c = cols.entry(p).or_insert_with(|| std::array::from_fn(|_| Col::new(n)));
            for (i, x) in [cur, soc, volt, cmax, cmin, cmax.zip(cmin).map(|(a, b)| a - b), tmax, tmin, rem, amb, mos, cyc].into_iter().enumerate() {
                c[i].acc[b].add(x, w);
            }
        }
        for (p, c) in cols {
            packs_out.insert(
                p,
                PackCols {
                    current: c[0].finish(Reduce::Mean, 1000.0, bridge),
                    soc: c[1].finish(Reduce::Mean, 10.0, bridge),
                    voltage: c[2].finish(Reduce::Mean, 100.0, bridge),
                    cell_max: c[3].finish(Reduce::Max, 1000.0, bridge),
                    cell_min: c[4].finish(Reduce::Min, 1000.0, bridge),
                    delta: c[5].finish(Reduce::Max, 1.0, bridge),
                    temp_max: c[6].finish(Reduce::Max, 10.0, bridge),
                    temp_min: c[7].finish(Reduce::Min, 10.0, bridge),
                    remaining: if extra { c[8].finish(Reduce::Mean, 100.0, bridge) } else { vec![] },
                    ambient: if extra { c[9].finish(Reduce::Max, 10.0, bridge) } else { vec![] },
                    mosfet: if extra { c[10].finish(Reduce::Max, 10.0, bridge) } else { vec![] },
                    cycles: if extra { c[11].finish(Reduce::Max, 1.0, bridge) } else { vec![] },
                },
            );
        }
    }

    let system = if sys_rows > 0 {
        let mut c: [Col; 8] = std::array::from_fn(|_| Col::new(n));
        let mut st = db
            .prepare(&format!("SELECT t, n, current, soc, voltage, ccl, dcl, cvl, cell_max, cell_min FROM system WHERE {in_site} AND t >= ?2 AND t <= ?3"))
            .map_err(e2s)?;
        let mut q = st.query(params![site, from, to]).map_err(e2s)?;
        while let Some(r) = q.next().map_err(e2s)? {
            let Some(b) = grid.bucket(r.get(0).map_err(e2s)?) else { continue };
            let w: i64 = r.get(1).map_err(e2s)?;
            for (i, col) in c.iter_mut().enumerate() {
                col.acc[b].add(r.get(2 + i).map_err(e2s)?, w);
            }
        }
        Some(SystemCols {
            current: c[0].finish(Reduce::Mean, 1000.0, bridge),
            soc: c[1].finish(Reduce::Mean, 10.0, bridge),
            voltage: c[2].finish(Reduce::Mean, 100.0, bridge),
            ccl: c[3].finish(Reduce::Min, 1000.0, bridge),
            dcl: c[4].finish(Reduce::Min, 1000.0, bridge),
            cvl: c[5].finish(Reduce::Min, 100.0, bridge),
            cell_max: c[6].finish(Reduce::Max, 1000.0, bridge),
            cell_min: c[7].finish(Reduce::Min, 1000.0, bridge),
        })
    } else {
        None
    };

    let mut cells = vec![];
    if let Some(p) = cells_pack {
        let mut cols: Vec<Col> = vec![];
        let mut st = db.prepare(&format!("SELECT t, n, cells FROM pack WHERE {in_site} AND pack = ?4 AND t >= ?2 AND t <= ?3")).map_err(e2s)?;
        let mut q = st.query(params![site, from, to, p]).map_err(e2s)?;
        while let Some(r) = q.next().map_err(e2s)? {
            let Some(b) = grid.bucket(r.get(0).map_err(e2s)?) else { continue };
            let w: i64 = r.get(1).map_err(e2s)?;
            let vals = unblob_u16(&r.get::<_, Option<Vec<u8>>>(2).map_err(e2s)?.unwrap_or_default());
            while cols.len() < vals.len() {
                cols.push(Col::new(n));
            }
            for (c, v) in cols.iter_mut().zip(vals) {
                c.acc[b].add(Some(v), w);
            }
        }
        cells = cols.iter().map(|c| c.finish(Reduce::Mean, 1000.0, bridge)).collect();
    }

    let mut events = vec![];
    {
        let mut st = db
            .prepare(&format!("SELECT pack, key, severity, start, end FROM events WHERE start <= ?3 AND COALESCE(end, ?3) >= ?2 AND {sessions} ORDER BY start LIMIT 5000"))
            .map_err(e2s)?;
        let rows = st
            .query_map(params![site, from, to], |r| Ok(Event { pack: r.get(0)?, key: r.get(1)?, severity: r.get(2)?, start: r.get(3)?, end: r.get(4)? }))
            .map_err(e2s)?;
        for e in rows {
            events.push(e.map_err(e2s)?);
        }
    }

    Ok(Series { from, to, step, x: (0..n).map(|i| from + (i as f64 * step) as i64).collect(), packs: packs_out, system, cells, events })
}

