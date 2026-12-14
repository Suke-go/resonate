#![cfg_attr(windows, windows_subsystem = "windows")]
mod audio;
mod dsp;
use audio::{Device, Report, Setup, Shared};
use dsp::Params;
use tauri::State;
#[tauri::command]
async fn devices() -> Result<Vec<Device>, String> {
    tauri::async_runtime::spawn_blocking(audio::enumerate)
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
fn start(s: State<Shared>, setup: Setup, params: Params) -> Result<u32, String> {
    audio::launch(s.inner().clone(), setup, params)
}
#[tauri::command]
fn stop(s: State<Shared>) {
    audio::cancel(&s, "")
}
#[tauri::command]
fn tone(s: State<Shared>, id: u32) -> Result<(), String> {
    let mut b = s.lock().unwrap();
    if b.id != id || b.report.phase != "running" || b.report.armed || b.report.testing {
        return Err("Output must be muted".into());
    }
    b.tone.left = dsp::FS * 3 / 4;
    b.report.testing = true;
    Ok(())
}
#[tauri::command]
fn arm(s: State<Shared>, id: u32, value: bool) -> Result<(), String> {
    let mut b = s.lock().unwrap();
    if b.id != id || b.report.phase != "running" {
        return Err("接続を確認してください".into());
    }
    if value && b.report.testing {
        return Err("Test tone active".into());
    }
    b.report.armed = value;
    Ok(())
}
#[tauri::command]
fn poll(s: State<Shared>, id: u32, params: Params) -> Result<Report, String> {
    let mut b = s.lock().unwrap();
    if b.id == id {
        if !params.valid() {
            return Err("設定値が範囲外です".into());
        }
        b.heartbeat = std::time::Instant::now();
        b.params = params;
    }
    Ok(b.report.clone())
}
#[tauri::command]
fn ready(app: tauri::AppHandle, inputs: usize, outputs: usize) {
    if std::env::args().any(|a| a == "--smoke") {
        println!("UI OK: inputs={inputs} outputs={outputs}");
        app.exit(0)
    }
}
fn panel() {
    use serde_json::{json, Value};
    use std::io::{self, BufRead, Write};
    let s = audio::state();
    for line in io::stdin().lock().lines().map_while(Result::ok) {
        let request = || -> Result<Value, String> {
            let r: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
            let id = r["id"].as_u64().unwrap_or(0) as u32;
            match r["cmd"].as_str().unwrap_or("") {
                "devices" => Ok(json!(audio::enumerate()?)),
                "start" => {
                    let cfg =
                        serde_json::from_value(r["setup"].clone()).map_err(|e| e.to_string())?;
                    let p =
                        serde_json::from_value(r["params"].clone()).map_err(|e| e.to_string())?;
                    Ok(json!(audio::launch(s.clone(), cfg, p)?))
                }
                "stop" => {
                    audio::cancel(&s, "");
                    Ok(json!(true))
                }
                "arm" => {
                    let mut b = s.lock().unwrap();
                    if b.id == id && b.report.phase == "running" {
                        b.report.armed = r["value"].as_bool().unwrap_or(false)
                    }
                    Ok(json!(b.report.armed))
                }
                "poll" => {
                    let p: Params =
                        serde_json::from_value(r["params"].clone()).map_err(|e| e.to_string())?;
                    if !p.valid() {
                        return Err("Parameter error".into());
                    }
                    let mut b = s.lock().unwrap();
                    if b.id == id {
                        b.heartbeat = std::time::Instant::now();
                        b.params = p;
                    }
                    Ok(json!(b.report))
                }
                _ => Err("Unsupported command".into()),
            }
        };
        let response = match request() {
            Ok(v) => json!({"ok":v}),
            Err(m) => json!({"error":m}),
        };
        if writeln!(io::stdout(), "{}", response).is_err() || io::stdout().flush().is_err() {
            break;
        }
    }
    audio::cancel(&s, "");
}

fn main() {
    if std::env::args().any(|s| s == "--panel") {
        panel();
        return;
    }
    let s = audio::state();
    if std::env::args().any(|a| a == "--check-devices") {
        let result = audio::enumerate();
        println!("{result:?}");
        return;
    }
    if std::env::args().any(|a| a == "--probe-output") {
        audio::probe_output();
        return;
    }
    let mut ctx = tauri::generate_context!();
    if std::env::args().any(|a| a == "--smoke") {
        ctx.config_mut().app.windows[0].visible = false;
    }
    let config = ctx.config_mut().app.windows.remove(0);
    tauri::Builder::default()
        .setup(move |app| {
            use tauri::Manager;
            let mut dir = app.path().app_local_data_dir()?;
            if std::fs::create_dir_all(&dir).is_err() {
                dir = std::env::temp_dir().join("studio.resonate.instrument");
                std::fs::create_dir_all(&dir)?;
            }
            tauri::WebviewWindowBuilder::from_config(app, &config)?
                .data_directory(dir)
                .build()?;
            Ok(())
        })
        .manage(s.clone())
        .on_window_event(move |_, e| {
            if matches!(
                e,
                tauri::WindowEvent::CloseRequested { .. } | tauri::WindowEvent::Destroyed
            ) {
                audio::cancel(&s, "")
            }
        })
        .invoke_handler(tauri::generate_handler![
            devices, start, stop, arm, tone, poll, ready
        ])
        .run(ctx)
        .expect("Tauri launch");
}
