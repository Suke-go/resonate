use crate::dsp::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
type Res<T> = Result<T, String>;
#[cfg(windows)]
#[path = "wasapi.rs"]
mod backend;
#[cfg(target_os = "macos")]
#[path = "coreaudio.rs"]
mod backend;
use backend::run;
pub use backend::{enumerate, probe_output};
#[derive(Serialize, Debug)]
pub struct Device {
    pub name: String,
    pub id: String,
    pub input: bool,
    pub channels: u16,
}
#[derive(Clone, Deserialize)]
pub struct Setup {
    pub input: String,
    pub output: String,
    pub channel: usize,
    pub route: usize,
    pub demo: bool,
}
#[derive(Clone, Serialize, Default)]
pub struct Report {
    pub phase: String,
    pub message: String,
    pub armed: bool,
    pub peak: f32,
    pub out: f32,
    pub freq: f32,
    pub reduction: f32,
    pub limiting: f32,
    pub hot: bool,
    pub retreat: f32,
    pub balance: Option<f32>,
    pub testing: bool,
    pub notches: [f32; 6],
    pub levels: [f32; N],
    pub cuts: [f32; N],
    pub drops: u32,
    pub seconds: f32,
}
#[derive(Default)]
pub struct Tone {
    pub left: usize,
}
impl Tone {
    pub fn next(&mut self) -> f32 {
        if self.left == 0 {
            return 0.;
        }
        let i = FS * 3 / 4 - self.left;
        let env = i.min(self.left).min(2400) as f32 / 2400.;
        self.left -= 1;
        0.0063 * env * (std::f32::consts::TAU * 440. * i as f32 / FS as f32).sin()
    }
}
#[test]
fn tone_is_bounded() {
    let mut t = Tone { left: FS * 3 / 4 };
    let mut peak = 0f32;
    for _ in 0..FS * 3 / 4 {
        peak = peak.max(t.next().abs());
    }
    assert!((0.006..=0.0063).contains(&peak));
    assert_eq!(t.next(), 0.);
}
pub struct Inner {
    pub id: u32,
    pub report: Report,
    pub params: Params,
    pub heartbeat: Instant,
    pub tone: Tone,
}
pub type Shared = Arc<Mutex<Inner>>;
pub fn state() -> Shared {
    Arc::new(Mutex::new(Inner {
        id: 0,
        report: Report::default(),
        params: Params::default(),
        heartbeat: Instant::now(),
        tone: Tone::default(),
    }))
}
pub fn cancel(s: &Shared, msg: &str) {
    let mut b = s.lock().unwrap();
    b.id = b.id.wrapping_add(1);
    b.report = Report {
        phase: if msg.is_empty() { "idle" } else { "error" }.into(),
        message: msg.into(),
        ..Default::default()
    };
}
pub fn launch(s: Shared, setup: Setup, p: Params) -> Res<u32> {
    if !p.valid()
        || setup.output.is_empty()
        || setup.route > 2
        || (!setup.demo && setup.input.is_empty())
    {
        return Err("入出力の指定を確認してください".into());
    }
    let id = {
        let mut b = s.lock().unwrap();
        if matches!(b.report.phase.as_str(), "running" | "opening") {
            return Err("いったん停止してください".into());
        }
        b.id = b.id.wrapping_add(1);
        b.heartbeat = Instant::now();
        b.params = p;
        b.tone = Tone::default();
        b.report = Report {
            phase: "opening".into(),
            ..Default::default()
        };
        b.id
    };
    let t = s.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(7));
        let mut b = t.lock().unwrap();
        if b.id == id && b.report.phase == "opening" {
            b.id = b.id.wrapping_add(1);
            b.report.phase = "error".into();
            b.report.message = "機器が応答しません。USB機器の接続・選択を確認してください。".into();
        }
    });
    thread::spawn(move || {
        let res = unsafe { run(&s, id, setup) };
        if let Err(e) = res {
            let mut b = s.lock().unwrap();
            if b.id == id {
                b.report = Report {
                    phase: "error".into(),
                    message: e,
                    ..Default::default()
                }
            }
        }
    });
    Ok(id)
}
