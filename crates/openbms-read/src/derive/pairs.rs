//! `pairs.ts` / `livePairs.ts`: the live pair check of the dashboard. Pairs of present packs (`validPairs`), the means of
//! time-paired answers over the last minute (`pairedMeans`) and the check with its hysteresis (`checkPairs`). The gap
//! trend is left out (it needs a separate history; `health_report` gives the daily shares).

/// answers kept per pack (ms): the window of the pair check (`PAIR_WINDOW_MS`)
pub const WINDOW_MS: i64 = 60_000;
/// two answers at most this far apart count as the same moment (`MATCH_MS`)
pub const MATCH_MS: i64 = 3_000;
/// time-paired samples a pair's figures need (`PAIRED_MIN`)
pub const PAIRED_MIN: usize = 3;
/// samples kept per pack at most (a bound for the cache; a poll gives far fewer in a minute)
pub const MAX_SAMPLES: usize = 120;
pub const PORT_GAP_V: f64 = 0.1;
pub const PAIR_MIN_A: f64 = 20.0;
pub const SHARE_MIN_A: f64 = 1.0;

/// One answer of a pack: time of the telemetry read (ms), current (A), output voltage (V).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub t: i64,
    pub i: f64,
    pub u: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Means {
    pub a: f64,
    pub b: f64,
    pub ua: f64,
    pub ub: f64,
    pub n: usize,
}

/// `PairCheck` without the trend.
#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub plus: u8,
    pub minus: u8,
    pub total: f64,
    pub share: f64,
    pub judged: bool,
    pub low_total: bool,
    pub weak: Option<u8>,
    pub opposite: bool,
    /// the smaller pack and both SOCs (plus, minus)
    pub equalizing: Option<(u8, [f64; 2])>,
    pub gap: Option<f64>,
    pub gap_high: bool,
}

/// `validPairs`: both packs present, no pack in two pairs, never a pack with itself.
pub fn valid_pairs(pairs: &[(u8, u8)], present: &[u8]) -> Vec<(u8, u8)> {
    let mut used: Vec<u8> = vec![];
    pairs
        .iter()
        .copied()
        .filter(|(p, m)| {
            if p == m || !present.contains(p) || !present.contains(m) || used.contains(p) || used.contains(m) {
                return false;
            }
            used.extend([*p, *m]);
            true
        })
        .collect()
}

/// `pairedMeans(plus, minus, now, windowMs)`.
pub fn paired_means(plus: &[Sample], minus: &[Sample], now: i64, window_ms: i64) -> Option<Means> {
    let mine: Vec<&Sample> = plus.iter().filter(|x| now - x.t <= window_ms).collect();
    let others: Vec<&Sample> = minus.iter().filter(|x| now - x.t <= window_ms).collect();
    let mut cand: Vec<(i64, usize, usize)> = vec![];
    for (i, x) in mine.iter().enumerate() {
        for (j, y) in others.iter().enumerate() {
            let d = (y.t - x.t).abs();
            if d <= MATCH_MS {
                cand.push((d, i, j));
            }
        }
    }
    // a stable sort by distance, like `Array.prototype.sort` (ties keep their order)
    cand.sort_by_key(|c| c.0);
    let (mut used_a, mut used_b) = (vec![false; mine.len()], vec![false; others.len()]);
    let (mut n, mut a, mut b, mut ua, mut ub) = (0usize, 0.0, 0.0, 0.0, 0.0);
    for (_, i, j) in cand {
        if used_a[i] || used_b[j] {
            continue;
        }
        used_a[i] = true;
        used_b[j] = true;
        n += 1;
        a += mine[i].i;
        b += others[j].i;
        ua += mine[i].u;
        ub += others[j].u;
    }
    (n >= PAIRED_MIN).then(|| {
        let k = n as f64;
        Means { a: a / k, b: b / k, ua: ua / k, ub: ub / k, n }
    })
}

/// Currents against each other: both above SHARE_MIN_A with opposite signs (neither is zero then).
fn opposite(a: f64, b: f64) -> bool {
    a.abs() > SHARE_MIN_A && b.abs() > SHARE_MIN_A && a.signum() != b.signum()
}

/// `equalizes` (`pairs.ts`, also `query::health`).
fn equalizes(total: f64, mine: f64, other: f64) -> bool {
    crate::query::health::equalizes(total, mine, other)
}

fn mid(s: &[f64]) -> f64 {
    let n = s.len();
    if n % 2 == 1 { s[n >> 1] } else { (s[n / 2 - 1] + s[n / 2]) / 2.0 }
}

/// `checkPairs(pairs, current, prev, soc, port)`.
pub fn check_pairs(pairs: &[(u8, u8)], current: impl Fn(u8) -> Option<f64>, prev: &[Check], soc: impl Fn(u8) -> Option<f64>, port: impl Fn(u8) -> Option<f64>) -> Vec<Check> {
    let last = |p: u8, m: u8| prev.iter().rev().find(|c| c.plus == p && c.minus == m);
    let rows: Vec<(u8, u8, f64, f64, f64)> = pairs.iter().filter_map(|(p, m)| Some((*p, *m, current(*p)?, current(*m)?))).map(|(p, m, a, b)| (p, m, a, b, a + b)).collect();
    let shared: Vec<&(u8, u8, f64, f64, f64)> = rows.iter().filter(|r| !opposite(r.2, r.3)).collect();
    let mut totals: Vec<f64> = shared.iter().map(|r| r.4.abs()).collect();
    totals.sort_by(f64::total_cmp);
    let mut each: Vec<f64> = shared.iter().flat_map(|r| [r.2.abs(), r.3.abs()]).collect();
    each.sort_by(f64::total_cmp);
    let loaded = !each.is_empty() && mid(&each) >= PAIR_MIN_A;
    let m = if totals.is_empty() { f64::NAN } else { mid(&totals) };
    rows.iter()
        .map(|&(plus, minus, a, b, total)| {
            let lo = a.abs().min(b.abs());
            let hi = a.abs().max(b.abs());
            let share = if hi != 0.0 { lo / hi } else { 1.0 };
            let was = last(plus, minus);
            let gap = port(plus).zip(port(minus)).map(|(x, y)| x - y);
            let gap_high = gap.is_some_and(|g| g.abs() >= if was.is_some_and(|w| w.gap_high) { PORT_GAP_V * 0.8 } else { PORT_GAP_V });
            let base = Check { plus, minus, total, share, judged: false, low_total: false, weak: None, opposite: false, equalizing: None, gap, gap_high };
            if opposite(a, b) {
                return Check { opposite: true, ..base };
            }
            if !loaded {
                return base;
            }
            let small = (share < if was.is_some_and(|w| w.weak.is_some()) { 0.75 } else { 0.7 }).then(|| if a.abs() < b.abs() { plus } else { minus });
            let equalizing = match (small, soc(plus), soc(minus)) {
                (Some(s), Some(sa), Some(sb)) if equalizes(total, if s == plus { sa } else { sb }, if s == plus { sb } else { sa }) => Some((s, [sa, sb])),
                _ => None,
            };
            let below = totals.len() > 1 && total.abs() < m * if was.is_some_and(|w| w.low_total) { 0.9 } else { 0.85 };
            let low_total = below && !(small.is_some() && hi >= (m / 2.0) * 0.85);
            Check { judged: true, low_total, weak: small, equalizing, ..base }
        })
        .collect()
}
