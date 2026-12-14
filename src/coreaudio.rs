//! Core Audio via CPAL. Keep the control lock and DSP out of audio callbacks.
use super::*;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

fn devices(input: bool) -> Res<Vec<(Device, cpal::Device, StreamConfig)>> {
    let mut result = Vec::new();
    let host = cpal::default_host();
    for d in host.devices().map_err(|e| e.to_string())? {
        let Ok(name) = d.name() else { continue };
        let Ok(config) = (if input {
            d.default_input_config()
        } else {
            d.default_output_config()
        }) else {
            continue;
        };
        let channels = config.channels();
        if channels == 0 || config.sample_format() != SampleFormat::F32 {
            continue;
        }
        let id = format!("{}:{}:{}", if input { "in" } else { "out" }, channels, name);
        result.push((
            Device {
                id,
                name,
                input,
                channels,
            },
            d,
            config.config(),
        ));
    }
    Ok(result)
}
pub fn enumerate() -> Res<Vec<Device>> {
    let mut list = Vec::new();
    for input in [true, false] {
        list.extend(devices(input)?.into_iter().map(|(info, _, _)| info));
    }
    Ok(list)
}
fn select(id: &str, input: bool) -> Res<(cpal::Device, StreamConfig)> {
    let mut ds = devices(input)?
        .into_iter()
        .filter(|(info, _, _)| info.id == id);
    let (_, dev, cfg) = ds.next().ok_or("機器を再検出してください")?;
    if ds.next().is_some() {
        return Err(
            "同名の機器があります。Audio MIDI 設定で区別できる名前を付けてください。".into(),
        );
    }
    if !(16000..=192000).contains(&cfg.sample_rate.0) {
        return Err("Audio MIDI 設定で 48 kHz を選んでください。".into());
    }
    Ok((dev, cfg))
}
const CAP: usize = 16384;
#[derive(Default)]
struct Health {
    failed: AtomicBool,
    drops: AtomicU32,
    playing: AtomicBool,
    clock: AtomicU32,
}
impl Health {
    fn drop_buffer(&self) {
        self.drops.fetch_add(1, Relaxed);
    }
}
fn fail(h: &Arc<Health>) -> impl FnMut(cpal::StreamError) + Send + 'static {
    let h = h.clone();
    move |_| {
        h.failed.store(true, Relaxed);
    }
}
// Linear rate bridge for the band-limited contact signal. The DSP stays at 48 kHz.
struct Bridge {
    prev: f32,
    phase: f64,
    step: f64,
}
impl Bridge {
    fn new(src: u32, dst: u32) -> Self {
        Self {
            prev: 0.,
            phase: 0.,
            step: src as f64 / dst as f64,
        }
    }
    fn push(&mut self, sample: f32, mut write: impl FnMut(f32)) {
        while self.phase < 1. {
            write(self.prev + (sample - self.prev) * self.phase as f32);
            self.phase += self.step;
        }
        self.phase -= 1.;
        self.prev = sample;
    }
}
pub(super) unsafe fn run(s: &Shared, id: u32, setup: Setup) -> Res<()> {
    let health = Arc::new(Health::default());
    let capture = Arc::new(Mutex::new(VecDeque::<f32>::with_capacity(CAP)));
    let render = Arc::new(Mutex::new(VecDeque::<f32>::with_capacity(CAP)));
    let (output, oc) = select(&setup.output, false)?;
    let channels = oc.channels as usize;
    if setup.route == 2 && channels < 2 {
        return Err("モノラル出力では L を選択してください".into());
    }
    let input = if setup.demo {
        None
    } else {
        let (dev, cfg) = select(&setup.input, true)?;
        let n = cfg.channels as usize;
        let ch = setup.channel;
        if ch >= n {
            return Err("入力チャンネルを確認してください".into());
        }
        let mut rate = Bridge::new(cfg.sample_rate.0, FS as u32);
        let ring = capture.clone();
        let status = health.clone();
        let st = dev
            .build_input_stream(
                &cfg,
                move |buf: &[f32], _| {
                    let Ok(mut q) = ring.try_lock() else {
                        status.drop_buffer();
                        return;
                    };
                    for frame in buf.chunks_exact(n) {
                        let x = frame[ch];
                        if !x.is_finite() {
                            status.failed.store(true, Relaxed);
                            return;
                        }
                        rate.push(x, |v| {
                            if q.len() < CAP {
                                q.push_back(v)
                            } else {
                                status.failed.store(true, Relaxed)
                            }
                        })
                    }
                },
                fail(&health),
                None,
            )
            .map_err(|e| format!("マイクの許可と入力を確認してください。{e}"))?;
        Some(st)
    };
    if s.lock().unwrap().id != id {
        return Ok(());
    }
    let status = health.clone();
    let ring = render.clone();
    let route = setup.route;
    let out = output
        .build_output_stream(
            &oc,
            move |buf: &mut [f32], _| {
                buf.fill(0.);
                status.clock.fetch_add(1, Relaxed);
                if !status.playing.load(Relaxed) || status.failed.load(Relaxed) {
                    return;
                }
                let Ok(mut q) = ring.try_lock() else {
                    status.drop_buffer();
                    return;
                };
                for frame in buf.chunks_exact_mut(channels) {
                    let Some(v) = q.pop_front() else {
                        status.drop_buffer();
                        break;
                    };
                    if route != 2 {
                        frame[0] = v
                    }
                    if route != 1 && channels > 1 {
                        frame[1] = v
                    }
                }
            },
            fail(&health),
            None,
        )
        .map_err(|e| e.to_string())?;
    if let Some(i) = &input {
        i.play().map_err(|e| e.to_string())?
    }
    out.play().map_err(|e| e.to_string())?;
    let start = Instant::now();
    let mut last = start;
    let mut read = start;
    let mut written = start;
    let mut clock = 0;
    let mut rate = Bridge::new(FS as u32, oc.sample_rate.0);
    let mut model = Model::new();
    let mut monitor = OutputStage::default();
    let mut dsp = Dsp::new();
    let mut armed = false;
    let mut work = Vec::with_capacity(CAP);
    let mut buffer = Vec::with_capacity(CAP * 4 + 4);
    let (mut peak, mut outpeak) = (0f32, 0f32);
    let prefill = (oc.sample_rate.0 / 32) as usize;
    loop {
        let (params, on, mut tone) = {
            let mut b = s.lock().unwrap();
            if b.id != id {
                break;
            }
            if b.heartbeat.elapsed() > Duration::from_secs(4) {
                return Err("操作画面が応答しません".into());
            }
            if b.report.phase == "opening" {
                b.report.phase = "running".into();
                b.report.armed = setup.demo;
            }
            (b.params, b.report.armed, std::mem::take(&mut b.tone))
        };
        if health.failed.load(Relaxed) {
            return Err("入力過大または機器エラー。入力ゲインと接続を確認してください。".into());
        }
        let testing = tone.left > 0 && !on && !setup.demo;
        if armed != on {
            health.playing.store(false, Relaxed);
            render.lock().unwrap().clear();
            capture.lock().unwrap().clear();
            armed = on;
            dsp.reset_memory();
            monitor = OutputStage::default();
            rate.prev = 0.;
            outpeak = 0.;
        }
        let now = health.clock.load(Relaxed);
        if now != clock {
            clock = now;
            written = Instant::now()
        }
        if written.elapsed() > Duration::from_secs(2) {
            return Err("出力が停止しました".into());
        }
        work.clear();
        buffer.clear();
        if setup.demo {
            if armed && render.lock().unwrap().len() < prefill + 512 {
                work.resize(480, 0.)
            }
        } else {
            work.extend(capture.lock().unwrap().drain(..));
            if !work.is_empty() {
                read = Instant::now()
            }
            if read.elapsed() > Duration::from_secs(2) {
                return Err("入力を受け取れません。マイクへのアクセスを確認してください。".into());
            }
        }
        for &sample in &work {
            let x = if setup.demo { model.input() } else { sample };
            peak = peak.max(x.abs());
            let v = if setup.demo {
                let mut p = params;
                p.gain = 3.;
                p.limit = -19.;
                let y = dsp.sample(x, &p, true);
                model.feed(y);
                let lim = 10f32.powf(params.limit / 20.);
                monitor.process(y * 10f32.powf(params.gain.min(0.) / 20.), lim)
            } else {
                dsp.sample(x, &params, armed)
            };
            if dsp.clipping {
                return Err("入力過大で停止しました".into());
            }
            let v = if testing { tone.next() } else { v };
            outpeak = outpeak.max(v.abs());
            if armed || testing {
                rate.push(v, |val| buffer.push(val))
            }
        }
        if !buffer.is_empty() {
            let mut q = render.lock().unwrap();
            if buffer.len() > CAP {
                return Err("音声バッファーが大きすぎます".into());
            }
            if q.len() + buffer.len() > CAP {
                q.clear();
                health.drop_buffer()
            }
            q.extend(buffer.iter().copied());
            if q.len() >= prefill {
                health.playing.store(true, Relaxed)
            }
        }
        if testing {
            let mut b = s.lock().unwrap();
            if b.id != id {
                break;
            }
            b.report.testing = tone.left > 0;
            b.tone = tone;
        }
        if last.elapsed().as_millis() >= 60 {
            let mut b = s.lock().unwrap();
            if b.id != id {
                break;
            }
            let r = &mut b.report;
            r.hot = dsp.hot > 0;
            r.retreat = dsp.retreat;
            r.balance = dsp.take_balance().filter(|_| armed && !setup.demo);
            r.peak = peak;
            r.out = outpeak;
            r.freq = dsp.freq;
            r.notches = dsp.notch_centers();
            r.limiting = if setup.demo {
                monitor.reduction()
            } else {
                dsp.output.reduction()
            };
            r.reduction = dsp.reduction;
            r.seconds = start.elapsed().as_secs_f32();
            r.drops = health.drops.load(Relaxed);
            r.levels = dsp.level.map(f32::sqrt);
            r.cuts = if params.mode % 2 == 1 {
                dsp.weight.map(|w| -db(w))
            } else {
                [0.; N]
            };
            peak = 0.;
            outpeak = 0.;
            last = Instant::now();
        }
        thread::sleep(Duration::from_millis(2))
    }
    health.playing.store(false, Relaxed);
    Ok(())
}
pub fn probe_output() {
    if let Ok(ds) = devices(false) {
        for (info, d, cfg) in ds {
            let s = d.build_output_stream(
                &cfg,
                |data: &mut [f32], _| data.fill(0.),
                |e| eprintln!("{e}"),
                None,
            );
            match s {
                Ok(st) => {
                    println!("{}: {:?}", info.name, st.play());
                    thread::sleep(Duration::from_millis(100))
                }
                Err(e) => eprintln!("{e}"),
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resample() {
        for (a, b) in [
            (44100, 48000),
            (48000, 44100),
            (48000, 96000),
            (96000, 48000),
        ] {
            let mut r = Bridge::new(a, b);
            let mut n = 0i32;
            for _ in 0..a {
                r.push(0.5, |v| {
                    assert!((0.0..=0.5).contains(&v));
                    n += 1;
                });
            }
            assert!((n - b as i32).abs() <= 1)
        }
    }
}
