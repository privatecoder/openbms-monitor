//! `bankTotals.ts`: the bank's totals over the fresh packs or the master's system values, what the master's values
//! cover, whether the fresh packs are the master's bank, and a group's totals (the dashboard's group heading).

use openbms_proto::{SystemValues, Telemetry};

/// Where the totals come from (`TotalsSource`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    Master,
    Sum { fresh: usize, of: usize },
    None,
}

/// `BankTotals`; NaN where the UI shows „–“.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Totals {
    pub voltage: f64,
    pub current: f64,
    pub soc: f64,
    pub full_ah: f64,
    pub remain_ah: f64,
    pub source: Source,
}

/// `masterScope`: "master" (marker on: only its own pack), "whole", "part".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope {
    pub kind: &'static str,
    pub count: usize,
    pub of: usize,
}

/// `bankTotals(live, listed, s)`.
pub fn bank_totals(live: &[&Telemetry], listed: usize, s: Option<&SystemValues>) -> Totals {
    let full_ah: f64 = live.iter().map(|t| t.full_capacity_ah).sum();
    let remain_ah: f64 = live.iter().map(|t| t.remaining_capacity_ah).sum();
    if let Some(s) = s {
        return Totals { voltage: s.voltage, current: s.current, soc: f64::from(s.soc), full_ah, remain_ah, source: Source::Master };
    }
    if live.is_empty() {
        return Totals { voltage: f64::NAN, current: f64::NAN, soc: f64::NAN, full_ah, remain_ah, source: Source::None };
    }
    Totals {
        voltage: live.iter().map(|t| t.pack_voltage).sum::<f64>() / live.len() as f64,
        current: live.iter().map(|t| t.effective_current()).sum(),
        soc: if full_ah != 0.0 { remain_ah / full_ah * 100.0 } else { f64::NAN },
        full_ah,
        remain_ah,
        source: Source::Sum { fresh: live.len(), of: listed },
    }
}

/// `masterScope(profile, monitored)`: `profile` the master's slave count and marker as read (None: nothing read).
pub fn master_scope(profile: Option<(Option<u8>, Option<&str>)>, monitored: &[u8]) -> Option<Scope> {
    let (slaves, marker) = profile?;
    if marker == Some("on") {
        return Some(Scope { kind: "master", count: 1, of: 1 });
    }
    let n = usize::from(slaves?);
    let outside = monitored.iter().filter(|a| usize::from(**a) > n).count();
    Some(Scope { kind: if outside > 0 { "part" } else { "whole" }, count: n + 1, of: n + 1 + outside })
}

/// `coversBank(live, listed, s, expected)`: every listed pack answered and, with the master's slave count, exactly the
/// addresses it polls; without it the full capacities within 3 % of the master's total (a heuristic).
pub fn covers_bank(live: &[(u8, &Telemetry)], listed: &[u8], s: &SystemValues, expected: Option<usize>) -> bool {
    if live.is_empty() || listed.iter().any(|a| !live.iter().any(|(b, _)| b == a)) {
        return false;
    }
    if let Some(expected) = expected {
        let same = |xs: &[u8]| xs.len() == expected && (0..expected).all(|a| xs.iter().any(|x| usize::from(*x) == a));
        let fresh: Vec<u8> = live.iter().map(|(a, _)| *a).collect();
        return same(listed) && same(&fresh);
    }
    let total = f64::from(s.total_capacity_ah);
    if total <= 0.0 {
        return false;
    }
    let sum: f64 = live.iter().map(|(_, t)| t.full_capacity_ah).sum();
    (sum - total).abs() <= total * 0.03
}

/// A group's totals (`aggregate` in the dashboard): SOC from the summed capacities, current and power summed, the
/// spread of all its cells (mV); NaN / None without a fresh pack.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroupTotals {
    pub soc: f64,
    pub current: f64,
    pub power: f64,
    pub spread_mv: Option<f64>,
}

pub fn group_totals(live: &[&Telemetry]) -> GroupTotals {
    let full: f64 = live.iter().map(|t| t.full_capacity_ah).sum();
    let cells: Vec<f64> = live.iter().flat_map(|t| t.cell_voltages.iter().copied()).collect();
    let (hi, lo) = (cells.iter().copied().fold(f64::NEG_INFINITY, f64::max), cells.iter().copied().fold(f64::INFINITY, f64::min));
    GroupTotals {
        soc: if full != 0.0 { live.iter().map(|t| t.remaining_capacity_ah).sum::<f64>() / full * 100.0 } else { f64::NAN },
        current: live.iter().map(|t| t.effective_current()).sum(),
        power: live.iter().map(|t| t.effective_current() * t.pack_voltage).sum(),
        spread_mv: (!cells.is_empty()).then_some((hi - lo) * 1000.0),
    }
}

/// The dashboard's bank state: the master's when its values are fresh, else from the summed current.
pub fn bank_state(s: Option<&SystemValues>, current: f64, any_fresh: bool) -> &'static str {
    match s {
        Some(s) => crate::live::operating_state(s.state),
        None if current >= 1.0 => "charging",
        None if current <= -0.8 => "discharging",
        None if any_fresh => "standby",
        None => "unknown",
    }
}
