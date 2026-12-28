//! The fundamental and its harmonics in sampled values, by least squares: every channel of a
//! window is fitted with a mean and one sine and cosine per order at once. Unlike a Fourier
//! sum over whole periods, the window may end anywhere in a period and the samples need not be
//! evenly spaced, which matters at the 10 to 20 samples per period a PLC task gives.
use std::f64::consts::TAU;

/// A complex number: an amplitude's phasor.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct C {
    pub re: f64,
    pub im: f64,
}

impl C {
    pub fn polar(size: f64, degrees: f64) -> Self {
        let a = degrees.to_radians();
        Self { re: size * a.cos(), im: size * a.sin() }
    }
    pub fn size(self) -> f64 {
        self.re.hypot(self.im)
    }
    pub fn degrees(self) -> f64 {
        self.im.atan2(self.re).to_degrees()
    }
    pub fn times(self, other: C) -> C {
        C { re: self.re * other.re - self.im * other.im, im: self.re * other.im + self.im * other.re }
    }
    pub fn plus(self, other: C) -> C {
        C { re: self.re + other.re, im: self.im + other.im }
    }
    pub fn scaled(self, k: f64) -> C {
        C { re: self.re * k, im: self.im * k }
    }
    pub fn over(self, other: C) -> Option<C> {
        let d = other.re * other.re + other.im * other.im;
        (d > 0.).then(|| self.times(C { im: -other.im, ..other }).scaled(1. / d))
    }
    pub fn turned(self, degrees: f64) -> C {
        self.times(C::polar(1., degrees))
    }
}

/// Three values that add up to 0, such as the voltages between the phases or the currents of a
/// network without neutral: the third from the two others when only it is missing.
pub fn complete(v: [Option<C>; 3]) -> [Option<C>; 3] {
    [0, 1, 2].map(|p| v[p].or_else(|| Some(v[(p + 1) % 3]?.plus(v[(p + 2) % 3]?).scaled(-1.))))
}

/// The voltages of the phases to their centre, from those between them (1-2, 2-3 and 3-1). With
/// currents that add up to 0 the power is the same whatever point the voltages are taken to.
pub fn to_centre(between: [Option<C>; 3]) -> [Option<C>; 3] {
    let v = complete(between);
    [0, 1, 2].map(|p| Some(v[p]?.plus(v[(p + 2) % 3]?.scaled(-1.)).scaled(1. / 3.)))
}

/// An angle in degrees from -180 (not itself) to 180.
pub fn wrapped(degrees: f64) -> f64 {
    let d = degrees.rem_euclid(360.);
    if d > 180. {
        d - 360.
    } else {
        d
    }
}

/// The frequency from the rising crossings of the mean, with a hysteresis of a tenth of the
/// span; none with fewer than two whole periods.
pub fn frequency(times: &[f64], values: &[f64]) -> Option<f64> {
    let known: Vec<(f64, f64)> = times.iter().zip(values).filter(|(_, v)| v.is_finite()).map(|(t, v)| (*t, *v)).collect();
    let mean = known.iter().map(|(_, v)| v).sum::<f64>() / known.len().max(1) as f64;
    let (lo, hi) = known.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), (_, v)| (l.min(*v), h.max(*v)));
    let band = (hi - lo) * 0.1;
    if known.len() < 8 || band.is_nan() || band <= 0. {
        return None;
    }
    let (mut first, mut last, mut count, mut armed, mut below) = (0., 0., 0usize, false, None);
    for (n, (_, v)) in known.iter().enumerate() {
        if *v < mean {
            below = Some(n);
        }
        if *v < mean - band {
            armed = true;
        } else if armed && *v > mean + band {
            armed = false;
            if let Some(b) = below {
                let ((t0, v0), (t1, v1)) = (known[b], known[b + 1]);
                let t = t0 + (t1 - t0) * ((mean - v0) / (v1 - v0)).clamp(0., 1.);
                if count == 0 {
                    first = t;
                }
                last = t;
                count += 1;
            }
        }
    }
    (count >= 3 && last > first).then(|| (count - 1) as f64 / (last - first))
}

/// How many orders `samples` samples at `per_period` samples a period can carry, up to `most`:
/// half an order under half the sample rate, and half as many samples again as unknowns.
pub fn orders(samples: usize, per_period: f64, most: usize) -> usize {
    let rate = (per_period / 2. - 0.5).floor().max(0.) as usize;
    let unknowns = ((samples as f64 / 1.5 - 1.) / 2.).floor().max(0.) as usize;
    rate.min(unknowns).min(most)
}

/// Per channel the peak phasors of orders 1 to `orders` (order 1 first), with angles at time
/// `zero`: a cosine there has angle 0. None when the samples cannot tell the orders apart.
pub fn fit(times: &[f64], zero: f64, channels: &[&[f64]], frequency: f64, orders: usize) -> Option<Vec<Vec<C>>> {
    let m = 2 * orders + 1;
    if orders == 0 || times.len() < m {
        return None;
    }
    let mut normal = vec![0.; m * m];
    let mut right = vec![vec![0.; m]; channels.len()];
    let mut row = vec![0.; m];
    let mut used = 0;
    for (n, t) in times.iter().enumerate() {
        if channels.iter().any(|c| !c[n].is_finite()) {
            continue;
        }
        used += 1;
        let (s, c) = (TAU * frequency * (t - zero)).sin_cos();
        row[0] = 1.;
        let (mut ck, mut sk) = (1., 0.);
        for k in 0..orders {
            (ck, sk) = (ck * c - sk * s, sk * c + ck * s);
            row[2 * k + 1] = ck;
            row[2 * k + 2] = sk;
        }
        for i in 0..m {
            for j in 0..=i {
                normal[i * m + j] += row[i] * row[j];
            }
            for (sum, channel) in right.iter_mut().zip(channels) {
                sum[i] += row[i] * channel[n];
            }
        }
    }
    // Cholesky; a pivot that vanishes means the orders look alike in these samples.
    for i in 0..m {
        for j in 0..=i {
            let mut sum = normal[i * m + j];
            for k in 0..j {
                sum -= normal[i * m + k] * normal[j * m + k];
            }
            if i == j {
                if sum <= 1e-6 * used as f64 {
                    return None;
                }
                normal[i * m + i] = sum.sqrt();
            } else {
                normal[i * m + j] = sum / normal[j * m + j];
            }
        }
    }
    for sum in &mut right {
        for i in 0..m {
            for k in 0..i {
                sum[i] -= normal[i * m + k] * sum[k];
            }
            sum[i] /= normal[i * m + i];
        }
        for i in (0..m).rev() {
            for k in i + 1..m {
                sum[i] -= normal[k * m + i] * sum[k];
            }
            sum[i] /= normal[i * m + i];
        }
    }
    // a cos + b sin is the real part of (a - jb) e^jwt.
    Some(right.iter().map(|x| (0..orders).map(|k| C { re: x[2 * k + 1], im: -x[2 * k + 2] }).collect()).collect())
}

/// `guess` made better: how far the fundamental turns between the window's two halves.
pub fn refined(times: &[f64], values: &[f64], guess: f64, orders: usize) -> f64 {
    let half = times.len() / 2;
    let (Some(first), Some(last)) = (times.first(), times.last()) else { return guess };
    let zero = (first + last) / 2.;
    let mut f = guess;
    for _ in 0..3 {
        let part = |range: std::ops::Range<usize>| Some(fit(&times[range.clone()], zero, &[&values[range]], f, orders)?[0][0].degrees());
        let (Some(a), Some(b)) = (part(0..half), part(half..times.len())) else { return f };
        let apart = (times[half..].iter().sum::<f64>() / (times.len() - half) as f64) - (times[..half].iter().sum::<f64>() / half as f64);
        f += wrapped(b - a) / 360. / apart;
    }
    // A bad fit must not carry it away.
    if (f - guess).abs() < 0.05 * guess {
        f
    } else {
        guess
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wave_that_does_not_end_on_a_period_gives_its_phasors() {
        // 49.7 Hz every 1 ms over 107 ms, with a fifth harmonic and an offset.
        let times: Vec<f64> = (0..108).map(|n| 3. + n as f64 * 1e-3).collect();
        let wave = |t: f64| 12. + 325. * (TAU * 49.7 * (t - 3.) - 0.7).cos() + 16. * (TAU * 5. * 49.7 * (t - 3.) + 0.4).cos();
        let mut values: Vec<f64> = times.iter().map(|t| wave(*t)).collect();
        values[20] = f64::NAN;
        let guess = frequency(&times, &values).unwrap();
        assert!((guess - 49.7).abs() < 0.3, "{guess}");
        let n = orders(times.len(), 1000. / guess, 25);
        assert_eq!(n, 9);
        let f = refined(&times, &values, guess, 5);
        assert!((f - 49.7).abs() < 1e-3, "{f}");
        let found = &fit(&times, 3., &[&values], f, n).unwrap()[0];
        assert!((found[0].size() - 325.).abs() < 0.05, "{found:?}");
        assert!((found[0].degrees() + 0.7_f64.to_degrees()).abs() < 0.05, "{}", found[0].degrees());
        assert!((found[4].size() - 16.).abs() < 0.05);
        assert!(found[2].size() < 0.05);
    }

    #[test]
    fn what_has_no_period_or_too_few_samples_gives_nothing() {
        let times: Vec<f64> = (0..50).map(|n| n as f64 * 1e-3).collect();
        assert_eq!(frequency(&times, &vec![3.; 50]), None);
        assert_eq!(frequency(&times, &times), None);
        assert_eq!(orders(100, 2.5, 25), 0);
        assert!(fit(&times, 0., &[&times], 500., 1).is_none(), "at half the sample rate the sine is 0 everywhere");
        assert_eq!(wrapped(-180.), 180.);
        assert_eq!(wrapped(540.), 180.);
        assert_eq!(wrapped(-190.), 170.);
    }
}
