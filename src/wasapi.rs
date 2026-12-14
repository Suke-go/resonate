use super::*;
use windows::{
    core::{HSTRING, PWSTR},
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Media::Audio::*,
        System::Com::{StructuredStorage::PropVariantToStringAlloc, *},
    },
};

fn err(e: windows::core::Error) -> String {
    format!("{} ({:08X})", e.message(), e.code().0)
}
struct Com;
impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}
unsafe fn init() -> Res<(Com, IMMDeviceEnumerator)> {
    CoInitializeEx(None, COINIT_MULTITHREADED)
        .ok()
        .map_err(err)?;
    let c = Com;
    let e = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(err)?;
    Ok((c, e))
}
unsafe fn read_string(p: PWSTR) -> String {
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0.cast()));
    s
}
pub fn enumerate() -> Res<Vec<Device>> {
    unsafe {
        let (_c, e) = init()?;
        let mut v = vec![];
        for input in [true, false] {
            let ds = e
                .EnumAudioEndpoints(if input { eCapture } else { eRender }, DEVICE_STATE_ACTIVE)
                .map_err(err)?;
            for i in 0..ds.GetCount().map_err(err)? {
                let Ok(d) = ds.Item(i) else { continue };
                let id = read_string(d.GetId().map_err(err)?);
                let name = d
                    .OpenPropertyStore(STGM_READ)
                    .and_then(|p| p.GetValue(&PKEY_Device_FriendlyName))
                    .and_then(|k| PropVariantToStringAlloc(&k))
                    .map(|p| read_string(p))
                    .unwrap_or_else(|_| id.clone());
                let channels = d
                    .Activate::<IAudioClient>(CLSCTX_ALL, None)
                    .and_then(|a| a.GetMixFormat())
                    .map(|f| {
                        let n = (*f).nChannels;
                        CoTaskMemFree(Some(f.cast()));
                        n
                    })
                    .unwrap_or(2);
                v.push(Device {
                    name,
                    id,
                    input,
                    channels,
                })
            }
        }
        Ok(v)
    }
}
unsafe fn open(e: &IMMDeviceEnumerator, id: &str) -> Res<(IAudioClient, usize)> {
    let d = e.GetDevice(&HSTRING::from(id)).map_err(err)?;
    let a: IAudioClient = d.Activate(CLSCTX_ALL, None).map_err(err)?;
    let fmt = a.GetMixFormat().map_err(err)?;
    let ch = (*fmt).nChannels;
    CoTaskMemFree(Some(fmt.cast()));
    if ch == 0 || ch > 32 {
        return Err("対応しないチャンネル数です".into());
    }
    let f = WAVEFORMATEX {
        wFormatTag: 3,
        nChannels: ch,
        nSamplesPerSec: 48000,
        nAvgBytesPerSec: 48000 * 4 * ch as u32,
        nBlockAlign: 4 * ch,
        wBitsPerSample: 32,
        cbSize: 0,
    };
    a.Initialize(
        AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
        800000,
        0,
        &f,
        None,
    )
    .map_err(err)?;
    Ok((a, ch as usize))
}
#[link(name = "winmm")]
extern "system" {
    fn timeBeginPeriod(p: u32) -> u32;
    fn timeEndPeriod(p: u32) -> u32;
}
struct Timer;
impl Drop for Timer {
    fn drop(&mut self) {
        unsafe {
            timeEndPeriod(1);
        }
    }
}
pub(super) unsafe fn run(s: &Shared, id: u32, setup: Setup) -> Res<()> {
    let (_c, e) = init()?;
    let cap = if setup.demo {
        None
    } else {
        let (client, n) = open(&e, &setup.input).map_err(|x| format!("入力を開けません：{x}"))?;
        if setup.channel >= n {
            return Err("入力チャンネルが見つかりません".into());
        }
        let reader: IAudioCaptureClient = client.GetService().map_err(err)?;
        Some((client, reader, n))
    };
    if s.lock().unwrap().id != id {
        return Ok(());
    }
    let (out, channels) = open(&e, &setup.output).map_err(|x| format!("出力を開けません：{x}"))?;
    if channels == 1 && setup.route == 2 {
        return Err("モノラル出力です。L または L+R を選択してください".into());
    }
    let writer: IAudioRenderClient = out.GetService().map_err(err)?;
    let max = out.GetBufferSize().map_err(err)? as usize;
    let mut queue = VecDeque::with_capacity(16000);
    let mut d = Dsp::new();
    let mut model = Model::new();
    let mut monitor = OutputStage::default();
    let mut armed = false;
    if s.lock().unwrap().id != id {
        return Ok(());
    }
    if let Some((c, _, _)) = &cap {
        c.Start().map_err(err)?
    }
    out.Start().map_err(err)?;
    let _timer = if timeBeginPeriod(1) == 0 {
        Some(Timer)
    } else {
        None
    };
    let start = Instant::now();
    let mut last = start;
    let mut last_in = start;
    let mut last_out = start;
    let mut peak = 0f32;
    let mut outpeak = 0f32;
    let mut drops = 0;
    let mut live_started = false;
    let mut fade = 0f32;
    loop {
        let (p, on, mut tone) = {
            let mut b = s.lock().unwrap();
            if b.id != id {
                break;
            }
            if b.heartbeat.elapsed() > Duration::from_secs(4) {
                return Err("操作画面の応答がないため停止しました".into());
            }
            if b.report.phase == "opening" {
                b.report.phase = "running".into();
                b.report.armed = setup.demo
            }
            (b.params, b.report.armed, std::mem::take(&mut b.tone))
        };
        let testing = tone.left > 0 && !on && !setup.demo;
        if armed != on {
            armed = on;
            queue.clear();
            d.reset_memory();
            monitor = OutputStage::default();
            live_started = false
        }
        if let Some((_, reader, n)) = &cap {
            for _ in 0..16 {
                if reader.GetNextPacketSize().map_err(err)? == 0 {
                    break;
                }
                let (mut ptr, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                reader
                    .GetBuffer(&mut ptr, &mut frames, &mut flags, None, None)
                    .map_err(err)?;
                if frames == 0 {
                    break;
                }
                last_in = Instant::now();
                let silent = flags & 2 != 0 || ptr.is_null();
                if flags & 1 != 0 && start.elapsed().as_secs() > 0 {
                    drops += 1
                }
                for j in 0..frames as usize {
                    let raw = if silent {
                        0.
                    } else {
                        *ptr.cast::<f32>().add(j * n + setup.channel)
                    };
                    peak = peak.max(raw.abs());
                    let v = d.sample(raw, &p, armed);
                    if armed {
                        queue.push_back(v)
                    }
                }
                reader.ReleaseBuffer(frames).map_err(err)?;
                if d.clipping {
                    return Err(
                        "入力過大で停止しました。インターフェースの入力ゲインを下げてください。"
                            .into(),
                    );
                }
            }
            if last_in.elapsed() > Duration::from_secs(2) {
                return Err("入力信号の転送が停止しました".into());
            }
            if queue.len() > 4800 {
                queue.drain(..queue.len() - 1440);
                live_started = false;
                drops += 1;
            }
        }
        let padding = out.GetCurrentPadding().map_err(err)? as usize;
        let space = max.min(1440).saturating_sub(padding);
        if space > 0 {
            last_out = Instant::now();
            let ptr = writer.GetBuffer(space as u32).map_err(err)?.cast::<f32>();
            let dest = std::slice::from_raw_parts_mut(ptr, space * channels);
            dest.fill(0.);
            if !live_started && queue.len() >= space + 960 {
                fade = 0.;
                live_started = true
            }
            if !setup.demo && armed && live_started && queue.len() < space {
                drops += 1;
                live_started = false
            }
            for frame in dest.chunks_exact_mut(channels) {
                let v = if testing {
                    tone.next()
                } else if setup.demo {
                    let x = model.input();
                    peak = peak.max(x.abs());
                    let mut test = p;
                    test.gain = 3.;
                    test.limit = -19.;
                    let y = d.sample(x, &test, true);
                    model.feed(y);
                    let lim = 10f32.powf(p.limit / 20.);
                    if armed {
                        monitor.process(y * 10f32.powf(p.gain.min(0.) / 20.), lim)
                    } else {
                        0.
                    }
                } else if armed && live_started {
                    fade = (fade + 1. / 240.).min(1.);
                    queue.pop_front().unwrap_or(0.) * fade
                } else {
                    0.
                };
                outpeak = outpeak.max(v.abs());
                if setup.route != 2 {
                    frame[0] = v
                }
                if channels > 1 && setup.route != 1 {
                    frame[1] = v
                }
            }
            writer.ReleaseBuffer(space as u32, 0).map_err(err)?;
        }
        if last_out.elapsed() > Duration::from_secs(2) {
            return Err("出力が応答しません".into());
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
            r.hot = d.hot > 0;
            r.retreat = d.retreat;
            r.balance = d.take_balance().filter(|_| armed && !setup.demo);
            r.peak = peak;
            r.out = outpeak;
            r.freq = d.freq;
            r.notches = d.notch_centers();
            r.limiting = if setup.demo {
                monitor.reduction()
            } else {
                d.output.reduction()
            };
            r.reduction = d.reduction;
            r.drops = drops;
            r.seconds = start.elapsed().as_secs_f32();
            r.levels = d.level.map(f32::sqrt);
            r.cuts = if p.mode % 2 == 1 {
                d.weight.map(|v| -db(v))
            } else {
                [0.; N]
            };
            peak = 0.;
            outpeak = 0.;
            last = Instant::now();
        }
        thread::sleep(Duration::from_millis(2))
    }
    let _ = out.Stop();
    if let Some((c, _, _)) = cap {
        let _ = c.Stop();
    }
    Ok(())
}

// Explicit diagnostics: open one shared render stream at a time and only write silence.
pub fn probe_output() {
    if let Ok(ds) = enumerate() {
        for d in ds.into_iter().filter(|d| !d.input) {
            let (tx, rx) = std::sync::mpsc::channel();
            let name = d.name.clone();
            thread::spawn(move || {
                let _ = tx.send(silent_test(&d.id));
            });
            println!("{name}: {:?}", rx.recv_timeout(Duration::from_secs(4)));
        }
    }
}
fn silent_test(id: &str) -> Res<()> {
    unsafe {
        let (_com, e) = init()?;
        let (a, _) = open(&e, id)?;
        let w: IAudioRenderClient = a.GetService().map_err(err)?;
        let n = a.GetBufferSize().map_err(err)?.min(960);
        w.GetBuffer(n).map_err(err)?;
        w.ReleaseBuffer(n, 2).map_err(err)?;
        a.Start().map_err(err)?;
        thread::sleep(Duration::from_millis(120));
        let left = a.GetCurrentPadding().map_err(err)?;
        a.Stop().map_err(err)?;
        if left >= n {
            return Err("no playback clock".into());
        }
        Ok(())
    }
}
