//! Moist air: from temperature, relative humidity and pressure to water content, dew point,
//! enthalpy, wet bulb and density. The formulas are those of ASHRAE Fundamentals (saturation
//! pressure after Hyland and Wexler, over ice below 0 °C), for air as an ideal gas; that is
//! within some 0.5 % of the tables between -60 and 100 °C.

/// Kilograms of water vapour per kilogram of dry air at equal pressures.
const RATIO: f64 = 0.621_945;
/// kPa·m³/(kg·K) of dry air.
const GAS: f64 = 0.287_042;
/// kJ/(kg·K) of dry air and of vapour, and kJ/kg to evaporate water at 0 °C.
const DRY: f64 = 1.006;
const VAPOUR: f64 = 1.86;
const EVAPORATION: f64 = 2501.;

/// Temperatures an air sensor can show, and what the formulas are good for.
pub const RANGE: (f64, f64) = (-60., 90.);

/// The pressure of saturated vapour in kPa at `t` °C.
pub fn saturation(t: f64) -> f64 {
    let k = t + 273.15;
    let ln = if t < 0. {
        -5.674_535_9e3 / k + 6.392_524_7 - 9.677_843e-3 * k + 6.221_570_1e-7 * k * k + 2.074_782_5e-9 * k.powi(3) - 9.484_024e-13 * k.powi(4) + 4.163_501_9 * k.ln()
    } else {
        -5.800_220_6e3 / k + 1.391_499_3 - 4.864_023_9e-2 * k + 4.176_476_8e-5 * k * k - 1.445_209_3e-8 * k.powi(3) + 6.545_967_3 * k.ln()
    };
    ln.exp() / 1000.
}

/// Water in kg per kg dry air at `t` °C and `rh` % under `p` kPa.
pub fn water(t: f64, rh: f64, p: f64) -> f64 {
    let vapour = saturation(t) * rh / 100.;
    if vapour < p { RATIO * vapour / (p - vapour) } else { f64::NAN }
}

/// Relative humidity in % of air at `t` °C with `x` kg/kg; over 100 there is fog.
pub fn humidity(t: f64, x: f64, p: f64) -> f64 {
    100. * vapour(x, p) / saturation(t)
}

fn vapour(x: f64, p: f64) -> f64 {
    p * x / (RATIO + x)
}

/// kJ per kg dry air, from dry air and liquid water at 0 °C.
pub fn enthalpy(t: f64, x: f64) -> f64 {
    DRY * t + x * (EVAPORATION + VAPOUR * t)
}

/// The temperature of air with `h` kJ/kg and `x` kg/kg.
pub fn temperature(h: f64, x: f64) -> f64 {
    (h - EVAPORATION * x) / (DRY + VAPOUR * x)
}

/// The temperature at which `x` kg/kg begins to condense.
pub fn dew_point(x: f64, p: f64) -> f64 {
    let vapour = vapour(x, p);
    if vapour.is_nan() || vapour <= saturation(RANGE.0 - 40.) {
        return f64::NAN;
    }
    between(RANGE.0 - 40., 100., |t| saturation(t) < vapour)
}

/// What a wet thermometer shows in air at `t` °C with `x` kg/kg.
pub fn wet_bulb(t: f64, x: f64, p: f64) -> f64 {
    if !(t.is_finite() && x.is_finite()) {
        return f64::NAN;
    }
    let from = |wet: f64| {
        let full = water(wet, 100., p);
        if wet < 0. {
            ((2830. - 0.24 * wet) * full - DRY * (t - wet)) / (2830. + VAPOUR * t - 2.1 * wet)
        } else {
            ((EVAPORATION - 2.326 * wet) * full - DRY * (t - wet)) / (EVAPORATION + VAPOUR * t - 4.186 * wet)
        }
    };
    between(RANGE.0 - 40., t, |wet| from(wet) < x)
}

/// Kilograms of dry air in a cubic metre of air.
pub fn dry_density(t: f64, x: f64, p: f64) -> f64 {
    p / (GAS * (t + 273.15) * (1. + x / RATIO))
}

/// Where `below` turns from true to false between `low` and `high`.
fn between(mut low: f64, mut high: f64, below: impl Fn(f64) -> bool) -> f64 {
    for _ in 0..50 {
        let middle = (low + high) / 2.;
        if below(middle) {
            low = middle;
        } else {
            high = middle;
        }
    }
    (low + high) / 2.
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEA: f64 = 101.325;

    fn near(value: f64, wanted: f64, by: f64) {
        assert!((value - wanted).abs() <= by, "{value} is not {wanted}");
    }

    #[test]
    fn saturation_is_that_of_the_steam_tables() {
        for (t, kpa) in [(-20., 0.1033), (-10., 0.2599), (0., 0.6112), (10., 1.2282), (20., 2.3393), (30., 4.2470), (50., 12.352)] {
            near(saturation(t) / kpa, 1., 0.001);
        }
        near(saturation(-1e-9), saturation(1e-9), 1e-3);
    }

    #[test]
    fn room_air_has_the_properties_of_the_psychrometric_chart() {
        // 25 °C and 50 % at sea level.
        let x = water(25., 50., SEA);
        near(1000. * x, 9.88, 0.03);
        near(dew_point(x, SEA), 13.87, 0.05);
        near(enthalpy(25., x), 50.3, 0.15);
        near(wet_bulb(25., x, SEA), 17.9, 0.1);
        near(1. / dry_density(25., x, SEA), 0.858, 0.001);
        near(humidity(25., x, SEA), 50., 1e-9);
        near(temperature(enthalpy(25., x), x), 25., 1e-9);
    }

    #[test]
    fn saturated_air_is_at_its_dew_point_and_wet_bulb() {
        for t in [-25., -5., 8., 35.] {
            let x = water(t, 100., SEA);
            near(dew_point(x, SEA), t, 1e-6);
            near(wet_bulb(t, x, SEA), t, 1e-6);
        }
        assert!(dew_point(0., SEA).is_nan() && water(120., 100., SEA).is_nan());
        // Higher up the same air holds more water per kilogram.
        assert!(water(20., 50., 80.) > 1.25 * water(20., 50., SEA));
    }
}
