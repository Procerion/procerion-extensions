//! An air handling unit at one moment: the air at its five points, and what the heat recovery,
//! the coil after it, the fans and the filters do.
use crate::air;

pub const OUTDOOR: usize = 0;
pub const RECOVERED: usize = 1;
pub const SUPPLY: usize = 2;
pub const EXTRACT: usize = 3;
pub const EXHAUST: usize = 4;

/// kg of air per m³ where flows are given for standard air.
const STANDARD: f64 = 1.2;
/// The heat recovery's share says nothing when it is as warm outside as inside.
pub const LEAST_DIFFERENCE: f64 = 5.;

/// The channels at one moment; NaN where there is none. Temperatures in °C, humidity in %,
/// flows in m³/s, fans in kW and filters in Pa.
#[derive(Clone, Copy, Debug)]
pub struct Measured {
    pub t: [f64; 5],
    pub rh: [f64; 5],
    pub flow: [f64; 2],
    pub fan: [f64; 2],
    pub filter: [f64; 2],
}

#[derive(Clone, Copy, Debug)]
pub struct Air {
    pub t: f64,
    /// kg water per kg dry air.
    pub x: f64,
    /// Not measured here: it follows from the point before when no water is added or taken out,
    /// but what condenses.
    pub assumed: bool,
}

impl Air {
    pub fn rh(&self, p: f64) -> f64 {
        air::humidity(self.t, self.x, p)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Unit {
    pub air: [Air; 5],
    /// The heat recovery's share of the difference between extract and outdoor air, in %: after
    /// the supply air, after the exhaust air, and of the water.
    pub supply_share: f64,
    pub exhaust_share: f64,
    pub water_share: f64,
    /// kg dry air per second, supply and extract.
    pub mass: [f64; 2],
    /// kW: given to the supply air and taken from the extract air by the heat recovery, and
    /// given to the supply air after it (below 0: cooling).
    pub recovered: f64,
    pub taken: f64,
    pub coil: f64,
    /// kW per m³/s, both fans over the larger flow.
    pub sfp: f64,
    /// How much more is supplied than extracted, in % of the extract air.
    pub balance: f64,
    /// Water in the extract air freezes in the heat recovery.
    pub frost: bool,
}

impl Unit {
    /// `p` in kPa; `standard`: the flows are for air of 1.2 kg/m³.
    pub fn of(m: &Measured, p: f64, standard: bool) -> Self {
        let measured = |n: usize| Air { t: m.t[n], x: air::water(m.t[n], m.rh[n], p), assumed: false };
        let after = |n: usize, before: Air| {
            let own = measured(n);
            if own.x.is_finite() || !own.t.is_finite() {
                return own;
            }
            // NaN before stays NaN.
            let full = air::water(own.t, 100., p);
            Air { t: own.t, x: if before.x > full { full } else { before.x }, assumed: true }
        };
        let outdoor = measured(OUTDOOR);
        let recovered = after(RECOVERED, outdoor);
        let supply = after(SUPPLY, if recovered.x.is_finite() { recovered } else { outdoor });
        let extract = measured(EXTRACT);
        let exhaust = after(EXHAUST, extract);

        let share = |part: f64, whole: f64, least: f64| if whole.abs() >= least { 100. * part / whole } else { f64::NAN };
        let apart = extract.t - outdoor.t;
        let mass = |flow: f64, at: Air| {
            let x = if at.x.is_finite() { at.x } else { 0. };
            flow * if standard { STANDARD / (1. + x) } else { air::dry_density(at.t, x, p) }
        };
        let mass = [mass(m.flow[0], if supply.t.is_finite() { supply } else { recovered }), mass(m.flow[1], extract)];
        // Without the water the dry air's heat is what is known.
        let heat = |from: Air, to: Air| {
            if from.x.is_finite() && to.x.is_finite() {
                air::enthalpy(to.t, to.x) - air::enthalpy(from.t, from.x)
            } else {
                air::enthalpy(to.t, 0.) - air::enthalpy(from.t, 0.)
            }
        };
        let largest = m.flow[0].max(m.flow[1]);
        Self {
            supply_share: share(recovered.t - outdoor.t, apart, LEAST_DIFFERENCE),
            exhaust_share: share(extract.t - exhaust.t, apart, LEAST_DIFFERENCE),
            water_share: if recovered.assumed { f64::NAN } else { share(recovered.x - outdoor.x, extract.x - outdoor.x, 0.0005) },
            mass,
            recovered: mass[0] * heat(outdoor, recovered),
            taken: mass[1] * heat(exhaust, extract),
            coil: mass[0] * heat(recovered, supply),
            sfp: if m.flow.iter().all(|f| f.is_finite()) && largest > 0.01 { (m.fan[0] + m.fan[1]) / largest } else { f64::NAN },
            balance: if m.flow[1] > 0.01 { 100. * (m.flow[0] - m.flow[1]) / m.flow[1] } else { f64::NAN },
            frost: exhaust.t < 0. && air::dew_point(extract.x, p) > exhaust.t,
            air: [outdoor, recovered, supply, extract, exhaust],
        }
    }
}
