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
            recovery: 8.,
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
            && (-60.0..=0.0).contains(&self.gain)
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

// Subtract a unity-peak bandpass from the recombined signal, including echoes.
// f64 keeps cancellation accurate for low frequencies at 48 kHz.
#[derive(Default, Clone, Copy)]
struct Notch {
    hz: f32,
    a: f64,
    b: f64,
    c: f64,
    u: f64,
    v: f64,
    mix: f64,
    target: f64,
    remaining: f32,
}
impl Notch {
    fn tune(&mut self, hz: f32) {
        let w = std::f64::consts::TAU * hz as f64 / FS as f64;
        let a = w.sin() / (2. * 14.);
        *self = Self {
            hz,
            a: a / (1. + a),
            b: 2. * w.cos() / (1. + a),
            c: (a - 1.) / (1. + a),
            ..Self::default()
        };
    }
    fn run(&mut self, x: f64) -> f64 {
        if self.hz == 0. {
            return x;
        }
        let y = self.a * x + self.u;
        self.u = self.b * y + self.v;
        self.v = self.c * y - self.a * x;
        self.mix += (self.target - self.mix) * 0.00012;
        x - self.mix * y
    }
}
#[derive(Default)]
struct Suppression {
    slots: [Notch; 6],
    candidate: f32,
    ticks: u32,
}
impl Suppression {
    fn observe(&mut self, f: f32, p: &Params) {
        if f < 35. || f > 2400. {
            self.ticks = 0;
            return;
        }
        if self.ticks == 0 || (f - self.candidate).abs() > (f * 0.008).max(0.8) {
            self.candidate = f;
            self.ticks = 1;
            return;
        }
        self.candidate += (f - self.candidate) * 0.25;
        self.ticks += 1;
        // 12 consecutive FFT hops span 1.88 s, plus the analysis window.
        if self.ticks < 12 {
            return;
        }
        let center = self.candidate;
        let i = self
            .slots
            .iter()
            .position(|s| s.hz > 0. && (center - s.hz).abs() < (center * 0.004).max(0.25))
            .or_else(|| self.slots.iter().position(|s| s.hz == 0.));
        if let Some(i) = i {
            let s = &mut self.slots[i];
            if s.hz == 0. {
                s.tune(center)
            }
            s.remaining = p.recovery;
        }
        self.ticks = 0;
    }
    fn advance(&mut self, p: &Params, enabled: bool) {
        if !enabled {
            self.ticks = 0;
        }
        for s in &mut self.slots {
            if s.hz == 0. {
                continue;
            }
            s.remaining = if enabled {
                (s.remaining - 0.01).max(0.)
            } else {
                0.
            };
            let depth = (p.depth * 2.).min(40.) * (s.remaining / (p.recovery * 0.25)).min(1.);
            s.target = 1. - 10f64.powf(-depth as f64 / 20.);
            if s.remaining == 0. && s.mix < 0.00001 {
                *s = Notch::default()
            }
        }
    }
}

// Keep the waveform linear over each cycle. The maximum of three
// 15 ms windows holds even a 35 Hz peak through the next half-cycle.
#[derive(Default)]
pub struct OutputStage {
    peaks: [f32; 3],
    pos: usize,
    envelope: f32,
}
impl OutputStage {
    pub fn process(&mut self, x: f32, ceiling: f32) -> f32 {
        const BLOCK: usize = FS * 15 / 1000;
        let slot = self.pos / BLOCK;
        if self.pos % BLOCK == 0 {
            self.peaks[slot] = 0.;
        }
        self.pos = (self.pos + 1) % (BLOCK * 3);
        let ratio = x.abs() / ceiling;
        self.peaks[slot] = self.peaks[slot].max(ratio);
        let peak = self.peaks[0].max(self.peaks[1]).max(self.peaks[2]);
        // Instant attack, 180 ms release. No makeup gain or lookahead.
        self.envelope = (self.envelope * 0.99988427).max(peak);
        let e = self.envelope;
        let gain = if e < 0.001 { 1. } else { e.tanh() / e };
        (x * gain).clamp(-ceiling, ceiling)
    }
    pub fn reduction(&self) -> f32 {
        let e = self.envelope;
        if e < 0.001 {
            0.
        } else {
            -db(e.tanh() / e)
        }
    }
}
pub struct Dsp {
    suppression: Suppression,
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
    pub output: OutputStage,
    equalizer: [Band; N],
    ring: Vec<f32>,
    write: usize,
    lag: f32,
    frames: usize,
    pub reduction: f32,
    pub freq: f32,
    waves: [f32; 4],
    pub clipping: bool,
    pub hot: usize,
    pub retreat: f32,
    input_trim: f32,
    energies: [f64; 2],
}
impl Dsp {
    pub fn new() -> Self {
        Self {
            suppression: Suppression::default(),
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
            output: OutputStage::default(),
            equalizer: std::array::from_fn(|i| Band::new(hz(i), 5.5)),
            ring: vec![0.; FS * 2],
            write: 0,
            lag: 20640.,
            frames: 0,
            reduction: 0.,
            freq: 0.,
            waves: [0.; 4],
            clipping: false,
            hot: 0,
            retreat: 0.,
            input_trim: 1.,
            energies: [0.; 2],
        }
    }
    fn update(&mut self, p: &Params, armed: bool) {
        let mut peak = 0.;
        let mut idx = 0;
        // Outer loop at 100 Hz, slower than the output limiter. A dead band
        // avoids chasing single-cycle peaks and the user's gain is a ceiling.
        if armed && p.mode % 2 == 1 && p.depth > 0. {
            let pressure = self.output.reduction();
            if pressure > 2. {
                self.retreat = (self.retreat + 0.02).min(6.);
            } else if pressure < 0.8 {
                self.retreat = (self.retreat - 0.005).max(0.);
            }
        } else {
            self.retreat = 0.;
        }
        for i in 0..N {
            self.level[i] = self.level[i] * 0.8 + self.power[i] / 480. * 0.2;
            self.power[i] = 0.;
            if self.level[i] > peak {
                peak = self.level[i];
                idx = i
            }
        }

        for i in 0..N {
            let active = if armed && p.mode % 2 == 1 && p.depth > 0. {
                (self.level[i] / (peak + 1e-8)).powi(2) * (peak / (peak + 1e-7))
            } else {
                0.
            };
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
        if !raw.is_finite() {
            self.clipping = true;
            return 0.;
        }
        // A full-scale transient is valid PCM. Keep monitoring and ease down the return.
        let raw = raw.clamp(-1., 1.);
        if raw.abs() >= 0.97 {
            self.hot = FS / 2;
        } else {
            self.hot = self.hot.saturating_sub(1);
        }
        let (target, rate) = if self.hot > 0 {
            (0.5, 0.01)
        } else {
            (1., 0.00004)
        };
        self.input_trim += (target - self.input_trim) * rate;
        self.hp += self.low * (raw - self.hp);
        self.lp += self.high * (raw - self.hp - self.lp);
        self.top += self.high * (self.lp - self.top);
        let x = self.top;
        let enabled = armed && p.mode % 2 == 1 && p.depth > 0.;
        if let Some(f) = self.analyzer.tick(x) {
            if enabled {
                self.suppression.observe(f, p)
            }
            self.freq = f;
        }
        // Analyse in parallel but only subtract the fatigued part in series.
        // With depth zero this is exactly the direct signal.
        let mut bank = x;
        for i in 0..N {
            let y = self.bands[i].run(x);
            self.power[i] += y * y;
            self.weight[i] += 0.0006 * (self.target[i] - self.weight[i]);
            bank -= (1. - self.weight[i]) * self.equalizer[i].run(bank);
        }
        self.frames += 1;
        if self.frames == 480 {
            self.frames = 0;
            self.suppression.advance(p, enabled);
            self.update(p, armed)
        }
        self.lag += 0.00008 * (p.delay * 48. - self.lag);
        let n = self.ring.len();
        let a = (n + self.write - self.lag as usize) % n;
        let echo = self.ring[a] + self.lag.fract() * (self.ring[(a + n - 1) % n] - self.ring[a]);
        let source = if p.mode == 3 { bank } else { x };
        self.ring[self.write] = if armed {
            (source + echo * 0.63).tanh()
        } else {
            0.
        };
        self.write = (self.write + 1) % n;
        let variants = [x, bank, 0.38 * x + echo * 0.75, 0.32 * source + 0.82 * echo];
        let mut y = 0.;
        for i in 0..4 {
            self.waves[i] += 0.00075 * ((if i == p.mode { 1. } else { 0. }) - self.waves[i]);
            y += variants[i] * self.waves[i]
        }
        if !armed {
            self.amp = 0.;
            return 0.;
        }
        self.amp += 0.00025 * (10f32.powf((p.gain - self.retreat) / 20.) - self.amp);
        let limit = 10f32.powf(p.limit / 20.);
        let y = self
            .suppression
            .slots
            .iter_mut()
            .fold(y as f64, |x, s| s.run(x)) as f32;
        let out = self.output.process(y * self.amp * self.input_trim, limit);
        self.energies[0] += (raw as f64).powi(2);
        self.energies[1] += (out as f64).powi(2);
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
    fn sustained_peak_and_release() {
        let mut d = Dsp::new();
        let p = Params {
            recovery: 5.,
            ..Params::default()
        };
        let mut energy = [0.; 5];
        for i in 0..FS * 5 {
            let v = d.sample(0.05 * (TAU * 353.9 * i as f32 / FS as f32).sin(), &p, true);
            energy[i / FS] += v * v;
            if i == FS {
                assert_eq!(d.notch_centers(), [0.; 6]);
            }
        }
        println!(
            "353.9 Hz change {} dB",
            10. * (energy[4] / energy[1]).log10()
        );
        assert!((d.notch_centers()[0] - 353.9).abs() < 0.2);
        assert!(energy[4] < energy[1] * 0.01);
        for _ in 0..FS * 8 {
            d.sample(0., &p, true);
        }
        assert_eq!(d.notch_centers(), [0.; 6]);
    }
    #[test]
    fn output_is_linear_on_a_held_tone_and_obeys_ceiling_changes() {
        let mut stage = OutputStage::default();
        let mut error = 0f32;
        for i in 0..FS {
            let x = 0.2 * (TAU * 375. * i as f32 / FS as f32).sin();
            let v = stage.process(x, 0.05);
            assert!(v.abs() <= 0.05);
            if i > FS / 2 {
                error = error.max((v - x * 4f32.tanh() / 4.).abs());
            }
        }
        assert!(error < 1e-6);
        assert!(stage.process(-0.5, 0.01).abs() <= 0.01);
        for _ in 0..FS * 2 {
            stage.process(0., 0.01);
        }
        assert!(stage.reduction() < 0.01);
    }
    #[test]
    fn no_fatigue_matches_direct() {
        let mut a = Dsp::new();
        let mut b = Dsp::new();
        let p = Params {
            depth: 0.,
            ..Params::default()
        };
        let direct = Params { mode: 0, ..p };
        for i in 0..FS {
            let x = 0.3 * (TAU * 353.9 * i as f32 / FS as f32).sin();
            assert_eq!(a.sample(x, &p, true), b.sample(x, &direct, true));
        }
    }
    #[test]
    fn peak_does_not_disconnect_or_train_fatigue_in_mute() {
        let mut d = Dsp::new();
        let mut p = Params::default();
        for i in 0..FS {
            assert_eq!(d.sample((i as f32 * 0.045).sin(), &p, false), 0.);
        }
        assert_eq!(d.fatigue, [0.; N]);
        assert!(!d.clipping && d.hot > 0);
        d.reset_memory();
        p.mode = 0;
        for i in 0..FS * 2 {
            let v = d.sample(0.2 * (i as f32 * 0.045).sin(), &p, true);
            assert!(v.abs() < 0.051);
            if i == FS {
                d.take_balance();
            }
        }
        assert_eq!(d.hot, 0);
        let balance = d.take_balance().unwrap();
        assert!((-40. ..-36.).contains(&balance));
        assert!(!d.clipping);
    }
    #[test]
    fn feedback_backs_off_then_recovers() {
        let mut d = Dsp::new();
        let p = Params {
            gain: -2.,
            ..Params::default()
        };
        for i in 0..FS {
            d.sample(0.45 * (TAU * 353.9 * i as f32 / FS as f32).sin(), &p, true);
        }
        let cut = d.retreat;
        assert!((1.5..=2.).contains(&cut));
        for _ in 0..FS * 2 {
            d.sample(0., &p, true);
        }
        assert!(d.retreat > 0. && d.retreat < cut);
        for _ in 0..FS * 4 {
            d.sample(0., &p, true);
        }
        assert_eq!(d.retreat, 0.);
    }
    #[test]
    fn return_gain_range() {
        for gain in [-60., -5., -4., -2.1, -2., -1.9, -0.1, 0.] {
            assert!(Params {
                gain,
                ..Params::default()
            }
            .valid());
        }
        assert!(!Params {
            gain: 0.1,
            ..Params::default()
        }
        .valid());
    }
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
    pub fn notch_centers(&self) -> [f32; 6] {
        self.suppression
            .slots
            .map(|s| if s.mix > 0.1 { s.hz } else { 0. })
    }
    pub fn take_balance(&mut self) -> Option<f32> {
        let [input, output] = std::mem::take(&mut self.energies);
        if input < 1e-9 || output < 1e-16 {
            None
        } else {
            Some((10. * (output / input).log10()) as f32)
        }
    }
    pub fn reset_memory(&mut self) {
        self.retreat = 0.;
        self.energies = [0.; 2];
        self.fatigue.fill(0.);
        self.weight.fill(1.);
        self.target.fill(1.);
        self.output = OutputStage::default();
        self.suppression = Suppression::default();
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
