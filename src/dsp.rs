use serde::{Deserialize, Serialize};
use std::f32::consts::TAU;
pub const FS: usize = 48000;
pub const N: usize = 24;
#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Params {
    pub mode: usize,
    pub gain: f32,
    pub depth: f32,
    pub recovery: f32,
    pub delay: f32,
    pub floor: f32,
    pub ceiling: f32,
    pub limit: f32,
}
impl Default for Params {
    fn default() -> Self {
        Self {
            mode: 1,
            gain: -36.,
            depth: 18.,
            recovery: 25.,
            delay: 430.,
            floor: 55.,
            ceiling: 900.,
            limit: -26.,
        }
    }
}
impl Params {
    pub fn valid(&self) -> bool {
        self.mode < 4
            && (-60.0..=24.0).contains(&self.gain)
            && (0.0..=36.0).contains(&self.depth)
            && (3.0..=120.0).contains(&self.recovery)
            && (70.0..=1800.0).contains(&self.delay)
            && (35.0..=300.0).contains(&self.floor)
            && (350.0..=2400.0).contains(&self.ceiling)
            && (-42.0..=-12.0).contains(&self.limit)
    }
}
#[derive(Clone, Copy, Default)]
struct Band {
    a: f32,
    b: f32,
    c: f32,
    u: f32,
    v: f32,
}
impl Band {
    fn new(f: f32, q: f32) -> Self {
        let w = TAU * f / FS as f32;
        let a = w.sin() / (2. * q);
        Self {
            a: a / (1. + a),
            b: 2. * w.cos() / (1. + a),
            c: (a - 1.) / (a + 1.),
            ..Default::default()
        }
    }
    fn run(&mut self, x: f32) -> f32 {
        let y = self.a * x + self.u;
        self.u = self.b * y + self.v;
        self.v = self.c * y - self.a * x;
        y
    }
}
pub fn hz(i: usize) -> f32 {
    45. * 2f32.powf(i as f32 / 4.)
}
pub fn db(x: f32) -> f32 {
    20. * x.max(1e-6).log10()
}
use rustfft::{num_complex::Complex32, FftPlanner};
const LEN: usize = 4096;
struct Analyzer {
    plan: std::sync::Arc<dyn rustfft::Fft<f32>>,
    data: Vec<f32>,
    bins: Vec<Complex32>,
    scratch: Vec<Complex32>,
    win: Vec<f32>,
    pos: usize,
    sum: f32,
}
impl Analyzer {
    fn new() -> Self {
        let plan = FftPlanner::<f32>::new().plan_fft_forward(LEN);
        Self {
            scratch: vec![Complex32::default(); plan.get_inplace_scratch_len()],
            plan,
            data: vec![0.; LEN],
            bins: vec![Complex32::default(); LEN],
            win: (0..LEN)
                .map(|i| 0.5 - 0.5 * (TAU * i as f32 / LEN as f32).cos())
                .collect(),
            pos: 0,
            sum: 0.,
        }
    }
    fn tick(&mut self, x: f32) -> Option<f32> {
        self.sum += x;
        self.pos += 1;
        if self.pos % 4 != 0 {
            return None;
        }
        let next = self.pos / 4;
        self.data[(next - 1) % LEN] = self.sum * 0.25;
        self.sum = 0.;
        if next % 2048 != 0 {
            return None;
        }
        for i in 0..LEN {
            self.bins[i] = Complex32::new(self.data[(next + i) % LEN] * self.win[i], 0.)
        }
        self.plan
            .process_with_scratch(&mut self.bins, &mut self.scratch);
        let power = |j: usize| self.bins[j].norm_sqr();
        let k = (12..820)
            .max_by(|a, b| power(*a).total_cmp(&power(*b)))
            .unwrap();
        if power(k) < 1e-5 {
            return Some(0.);
        }
        let [a, b, c] = [k - 1, k, k + 1].map(|j| power(j).max(1e-20).ln());
        let delta = (0.5 * (a - c) / (a - 2. * b + c).min(-1e-6)).clamp(-0.5, 0.5);
        Some((k as f32 + delta) * 12000. / LEN as f32)
    }
}
pub struct Dsp {
    analyzer: Analyzer,
    bands: [Band; N],
    pub level: [f32; N],
    pub fatigue: [f32; N],
    pub weight: [f32; N],
    target: [f32; N],
    power: [f32; N],
    hp: f32,
    lp: f32,
    top: f32,
    low: f32,
    high: f32,
    amp: f32,
    limit: f32,
    ring: Vec<f32>,
    write: usize,
    lag: f32,
    frames: usize,
    pub reduction: f32,
    pub freq: f32,
    waves: [f32; 4],
    pub clipping: bool,
}
impl Dsp {
    pub fn new() -> Self {
        Self {
            analyzer: Analyzer::new(),
            bands: std::array::from_fn(|i| Band::new(hz(i), 5.5)),
            level: [0.; N],
            fatigue: [0.; N],
            weight: [1.; N],
            target: [1.; N],
            power: [0.; N],
            hp: 0.,
            lp: 0.,
            top: 0.,
            low: 0.008,
            high: 0.12,
            amp: 0.,
            limit: 0.001,
            ring: vec![0.; FS * 2],
            write: 0,
            lag: 20640.,
            frames: 0,
            reduction: 0.,
            freq: 0.,
            waves: [0.; 4],
            clipping: false,
        }
    }
    fn update(&mut self, p: &Params) {
        let mut peak = 0.;
        let mut idx = 0;
        for i in 0..N {
            self.level[i] = self.level[i] * 0.8 + self.power[i] / 480. * 0.2;
            self.power[i] = 0.;
            if self.level[i] > peak {
                peak = self.level[i];
                idx = i
            }
        }

        for i in 0..N {
            let active = (self.level[i] / (peak + 1e-8)).powi(2) * (peak / (peak + 1e-7));
            self.fatigue[i] =
                (self.fatigue[i] * (-0.01 / p.recovery).exp() + active * 0.01 / 9.).min(1.5);
        }
        let mut highest = 0.;
        for i in 0..N {
            let f = self.fatigue[i]
                .max(self.fatigue[i.saturating_sub(1)] * 0.55)
                .max(self.fatigue[(i + 1).min(N - 1)] * 0.55);
            let w = 10f32.powf(-f * p.depth / 20.);
            self.target[i] = w;
            if i == idx {
                highest = f * p.depth
            }
        }
        self.reduction = if p.mode == 1 || p.mode == 3 {
            highest
        } else {
            0.
        };
        self.low = 1. - (-TAU * p.floor / FS as f32).exp();
        self.high = 1. - (-TAU * p.ceiling / FS as f32).exp();
    }
    pub fn sample(&mut self, raw: f32, p: &Params, armed: bool) -> f32 {
        if !raw.is_finite() || raw.abs() >= 0.97 {
            self.clipping = true;
            return 0.;
        }
        self.hp += self.low * (raw - self.hp);
        self.lp += self.high * (raw - self.hp - self.lp);
        self.top += self.high * (self.lp - self.top);
        let x = self.top;
        if let Some(f) = self.analyzer.tick(x) {
            self.freq = f;
        }
        let mut bank = 0.;
        for i in 0..N {
            let y = self.bands[i].run(x);
            self.power[i] += y * y;
            self.weight[i] += 0.0006 * (self.target[i] - self.weight[i]);
            bank += y * self.weight[i]
        }
        self.frames += 1;
        if self.frames == 480 {
            self.frames = 0;
            self.update(p)
        }
        self.lag += 0.00008 * (p.delay * 48. - self.lag);
        let n = self.ring.len();
        let a = (n + self.write - self.lag as usize) % n;
        let echo = self.ring[a] + self.lag.fract() * (self.ring[(a + n - 1) % n] - self.ring[a]);
        let source = if p.mode == 3 { bank * 0.65 } else { x };
        self.ring[self.write] = if armed {
            (source + echo * 0.63).tanh()
        } else {
            0.
        };
        self.write = (self.write + 1) % n;
        let variants = [
            x,
            bank * 0.65,
            0.38 * x + echo * 0.75,
            0.32 * source + 0.82 * echo,
        ];
        let mut y = 0.;
        for i in 0..4 {
            self.waves[i] += 0.00075 * ((if i == p.mode { 1. } else { 0. }) - self.waves[i]);
            y += variants[i] * self.waves[i]
        }
        if !armed {
            self.amp = 0.;
            return 0.;
        }
        self.amp += 0.00025 * (10f32.powf(p.gain / 20.) - self.amp);
        self.limit = 10f32.powf(p.limit / 20.);
        let out = self.limit * (y * self.amp / self.limit).tanh();
        if !out.is_finite() {
            self.clipping = true;
            0.
        } else {
            out
        }
    }
}
// Bench resonators only. The virtual mic never reads the OS capture device.
pub struct Model {
    filters: [Band; 6],
    seed: u32,
    prev: f32,
    delay: Vec<f32>,
    i: usize,
}
impl Model {
    pub fn new() -> Self {
        Self {
            filters: [69., 104., 158., 211., 319., 399.].map(|f| Band::new(f, 33.)),
            seed: 27,
            prev: 0.,
            delay: vec![0.; 2160],
            i: 0,
        }
    }
    pub fn input(&mut self) -> f32 {
        self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let x = self.delay[self.i] + 0.0001 * (self.seed as f32 / u32::MAX as f32 - 0.5);
        let mut y = 0.;
        for (b, g) in self
            .filters
            .iter_mut()
            .zip([1.18, 1.34, 1.1, 1.2, 1.04, 1.12])
        {
            y += b.run(x) * g
        }
        0.12 * (y * 15.).tanh()
    }
    pub fn feed(&mut self, v: f32) {
        self.prev = v;
        self.delay[self.i] = self.prev;
        self.i = (self.i + 1) % self.delay.len()
    }
}
#[cfg(test)]
mod test {
    use super::*;
    #[test]
    fn mute_limit_trip() {
        let mut d = Dsp::new();
        let mut p = Params::default();
        p.gain = 24.;
        for mode in 0..4 {
            p.mode = mode;
            for i in 0..FS {
                let x = 0.5 * (TAU * 110. * i as f32 / FS as f32).sin();
                let v = d.sample(x, &p, i > 300);
                assert!(v.abs() <= 0.05013);
                if i <= 300 {
                    assert_eq!(v, 0.)
                }
            }
        }
        assert_eq!(d.sample(f32::NAN, &p, true), 0.);
        assert!(d.clipping)
    }
    #[test]
    fn fatigue_recovers() {
        let mut d = Dsp::new();
        let p = Params {
            recovery: 3.,
            ..Params::default()
        };
        for i in 0..FS * 5 {
            d.sample(0.1 * (TAU * 107. * i as f32 / FS as f32).sin(), &p, true);
        }
        assert!((d.freq - 107.).abs() < 0.25);
        let a = d.fatigue[5];
        assert!(a > 0.2 && d.fatigue[18] < 0.001);
        for _ in 0..FS * 6 {
            d.sample(0., &p, true);
        }
        assert!(d.fatigue[5] < a * 0.5)
    }
}

impl Dsp {
    pub fn reset_memory(&mut self) {
        self.ring.fill(0.);
        self.amp = 0.;
    }
}
#[cfg(test)]
mod lab {
    use super::*;
    #[test]
    fn demo_and_controls() {
        for mode in 0..4 {
            let mut d = Dsp::new();
            let mut box_ = Model::new();
            let p = Params {
                mode,
                gain: 3.,
                limit: -19.,
                ..Params::default()
            };
            let mut peaks = Vec::new();
            let mut rms = Vec::new();
            for _ in 0..16 {
                let mut energy = 0.;
                for _ in 0..FS {
                    let v = d.sample(box_.input(), &p, true);
                    box_.feed(v);
                    energy += v * v;
                }
                peaks.push(d.freq as i32);
                rms.push(db((energy / FS as f32).sqrt()) as i32);
            }
            println!("Mode {mode}: {peaks:?} {rms:?}");
            assert!(!d.clipping && rms.iter().max().unwrap() > &-70);
        }
    }
}
