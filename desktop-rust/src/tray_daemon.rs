//! Lightweight Win32 System Tray daemon + local IPC server (<20 MB idle RAM).
//!
//! Spawns `airmic-desktop.exe --ui-only` on demand when the user opens the UI,
//! and frees all GPU/OpenGL memory the moment the UI window is closed.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use windows::core::PCWSTR;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
};

use crate::audio_out::AudioStats;
use crate::dsp::{DspConfig, EqPreset};

pub const CONTROL_IPC_ADDR: &str = "127.0.0.1:48112";
const RUN_KEY_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run\0";
const RUN_VALUE_NAME: &str = "AirMic\0";

pub fn run_tray_daemon(
    output_device: String,
    start_minimized: bool,
    dsp_cfg: Arc<DspConfig>,
    stats: Arc<AudioStats>,
    bt_target_addr: Arc<AtomicU64>,
    shutdown: Arc<AtomicBool>,
) -> Result<(), String> {
    // Start local IPC control server for --ui-only child process
    let ipc_dsp = Arc::clone(&dsp_cfg);
    let ipc_stats = Arc::clone(&stats);
    let ipc_bt = Arc::clone(&bt_target_addr);
    let ipc_shutdown = Arc::clone(&shutdown);
    let ipc_dev = output_device;
    thread::spawn(move || {
        run_ipc_server(ipc_dev, ipc_dsp, ipc_stats, ipc_bt, ipc_shutdown);
    });

    let menu = Menu::new();
    let item_open = MenuItem::new("Open AirMic Studio", true, None);
    let item_mute = MenuItem::new("Toggle Mute (Ctrl+Shift+M)", true, None);
    let item_autostart = CheckMenuItem::new("Start with Windows", true, is_autostart_enabled(), None);
    let item_exit = MenuItem::new("Exit", true, None);

    let id_open = item_open.id().clone();
    let id_mute = item_mute.id().clone();
    let id_autostart = item_autostart.id().clone();
    let id_exit = item_exit.id().clone();

    menu.append_items(&[
        &item_open,
        &item_mute,
        &item_autostart,
        &PredefinedMenuItem::separator(),
        &item_exit,
    ])
    .map_err(|e| format!("Failed to build tray menu: {e}"))?;

    let _tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("AirMic — Studio Virtual Microphone")
        .with_icon(build_tray_icon())
        .build()
        .map_err(|e| format!("Failed to create tray icon: {e}"))?;

    let hotkey_mgr = GlobalHotKeyManager::new().ok();
    let mute_hotkey = HotKey::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::KeyM);
    let mute_hotkey_id = mute_hotkey.id();
    if let Some(mgr) = hotkey_mgr.as_ref() {
        let _ = mgr.register(mute_hotkey);
    }

    let mut ui_child: Option<Child> = None;
    if !start_minimized {
        ui_child = spawn_ui_process();
    }

    let mut msg = MSG::default();
    while !shutdown.load(Ordering::Relaxed) {
        // Pump Win32 messages for tray_icon & global_hotkey
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = ev
            {
                toggle_ui_child(&mut ui_child);
            }
        }

        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            if ev.id == id_open {
                ensure_ui_open(&mut ui_child);
            } else if ev.id == id_mute {
                let prev = dsp_cfg.muted.load(Ordering::Relaxed);
                dsp_cfg.muted.store(!prev, Ordering::Relaxed);
            } else if ev.id == id_autostart {
                let next = !is_autostart_enabled();
                let _ = set_autostart_enabled(next);
                item_autostart.set_checked(next);
            } else if ev.id == id_exit {
                shutdown.store(true, Ordering::Relaxed);
                if let Some(mut c) = ui_child.take() {
                    let _ = c.kill();
                }
                break;
            }
        }

        while let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
            if ev.id == mute_hotkey_id && ev.state == HotKeyState::Pressed {
                let prev = dsp_cfg.muted.load(Ordering::Relaxed);
                dsp_cfg.muted.store(!prev, Ordering::Relaxed);
            }
        }

        thread::sleep(Duration::from_millis(30));
    }

    if let Some(mut c) = ui_child.take() {
        let _ = c.kill();
    }
    Ok(())
}

fn ensure_ui_open(ui_child: &mut Option<Child>) {
    if let Some(child) = ui_child.as_mut() {
        if let Ok(None) = child.try_wait() {
            return; // already running
        }
    }
    *ui_child = spawn_ui_process();
}

fn toggle_ui_child(ui_child: &mut Option<Child>) {
    if let Some(mut child) = ui_child.take() {
        if let Ok(None) = child.try_wait() {
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
    }
    *ui_child = spawn_ui_process();
}

fn spawn_ui_process() -> Option<Child> {
    let exe = std::env::current_exe().ok()?;
    Command::new(exe).arg("--ui-only").spawn().ok()
}

fn run_ipc_server(
    output_device: String,
    dsp_cfg: Arc<DspConfig>,
    stats: Arc<AudioStats>,
    bt_target_addr: Arc<AtomicU64>,
    shutdown: Arc<AtomicBool>,
) {
    let Ok(listener) = TcpListener::bind(CONTROL_IPC_ADDR) else {
        eprintln!("[ipc] Failed to bind {CONTROL_IPC_ADDR}");
        return;
    };
    let _ = listener.set_nonblocking(true);

    while !shutdown.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _)) => {
                handle_ipc_client(
                    stream,
                    &output_device,
                    &dsp_cfg,
                    &stats,
                    &bt_target_addr,
                    &shutdown,
                );
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(50));
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(200));
            }
        }
    }
}

fn handle_ipc_client(
    stream: TcpStream,
    output_device: &str,
    dsp_cfg: &DspConfig,
    stats: &AudioStats,
    bt_target_addr: &AtomicU64,
    shutdown: &AtomicBool,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    let mut line = String::new();

    while !shutdown.load(Ordering::Relaxed) {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                let cmd = line.trim();
                if cmd == "GET" {
                    let (low, mid, high) = dsp_cfg.eq_bands_db();
                    let peer = stats.get_peer_name().replace(' ', "_");
                    let peer_field = if peer.is_empty() { "-".to_string() } else { peer };
                    let resp = format!(
                        "STAT {} {} {} {} {:.5} {} {} {} {} {} {:.2} {} {} {:.2} {} {} {} {:.2} {:.2} {:.2} {} {} {}\n",
                        u8::from(stats.connected.load(Ordering::Relaxed)),
                        stats.active_transport.load(Ordering::Relaxed),
                        u8::from(dsp_cfg.muted.load(Ordering::Relaxed)),
                        u8::from(dsp_cfg.vad_active.load(Ordering::Relaxed)),
                        stats.load_peak(),
                        stats.jitter_ms.load(Ordering::Relaxed),
                        stats.packets_rx.load(Ordering::Relaxed),
                        stats.underruns.load(Ordering::Relaxed),
                        u8::from(dsp_cfg.monitor_enabled.load(Ordering::Relaxed)),
                        u8::from(dsp_cfg.bypass.load(Ordering::Relaxed)),
                        dsp_cfg.input_gain_db(),
                        u8::from(dsp_cfg.denoise_enabled.load(Ordering::Relaxed)),
                        u8::from(dsp_cfg.gate_enabled.load(Ordering::Relaxed)),
                        dsp_cfg.gate_threshold_db(),
                        u8::from(dsp_cfg.agc_enabled.load(Ordering::Relaxed)),
                        u8::from(dsp_cfg.eq_enabled.load(Ordering::Relaxed)),
                        dsp_cfg.eq_preset() as u8,
                        low,
                        mid,
                        high,
                        bt_target_addr.load(Ordering::Relaxed),
                        output_device.replace(' ', "_"),
                        peer_field,
                    );
                    if writer.write_all(resp.as_bytes()).is_err() {
                        break;
                    }
                } else if cmd == "QUIT" {
                    return;
                } else {
                    apply_ipc_command(cmd, dsp_cfg, bt_target_addr);
                }
            }
            Err(ref e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(_) => break,
        }
    }
}

fn apply_ipc_command(cmd: &str, dsp_cfg: &DspConfig, bt_target_addr: &AtomicU64) {
    let mut parts = cmd.split_whitespace();
    let Some(op) = parts.next() else { return };
    let arg1 = parts.next();

    let parse_bool = |s: Option<&str>| s == Some("1");
    match op {
        "QUIT" => {}
        "MUTE" => dsp_cfg.muted.store(parse_bool(arg1), Ordering::Relaxed),
        "MON" => dsp_cfg.monitor_enabled.store(parse_bool(arg1), Ordering::Relaxed),
        "BYP" => dsp_cfg.bypass.store(parse_bool(arg1), Ordering::Relaxed),
        "GATE_ON" => dsp_cfg.gate_enabled.store(parse_bool(arg1), Ordering::Relaxed),
        "DEN_ON" => dsp_cfg.denoise_enabled.store(parse_bool(arg1), Ordering::Relaxed),
        "AGC_ON" => dsp_cfg.agc_enabled.store(parse_bool(arg1), Ordering::Relaxed),
        "EQ_ON" => dsp_cfg.eq_enabled.store(parse_bool(arg1), Ordering::Relaxed),
        "IN_GAIN" => {
            if let Some(Ok(v)) = arg1.map(str::parse::<f32>) {
                dsp_cfg.set_input_gain_db(v);
            }
        }
        "GATE_DB" => {
            if let Some(Ok(v)) = arg1.map(str::parse::<f32>) {
                dsp_cfg.set_gate_threshold_db(v);
            }
        }
        "PRESET" => {
            if let Some(Ok(v)) = arg1.map(str::parse::<u8>) {
                dsp_cfg.set_eq_preset(EqPreset::from_u8(v));
            }
        }
        "EQ_BANDS" => {
            if let (Some(Ok(l)), Some(Ok(m)), Some(Ok(h))) = (
                arg1.map(str::parse::<f32>),
                parts.next().map(str::parse::<f32>),
                parts.next().map(str::parse::<f32>),
            ) {
                dsp_cfg.set_eq_bands_db(l, m, h);
            }
        }
        "BT_ADDR" => {
            if let Some(Ok(v)) = arg1.map(str::parse::<u64>) {
                bt_target_addr.store(v, Ordering::Relaxed);
            }
        }
        _ => {}
    }
}

fn is_autostart_enabled() -> bool {
    let subkey: Vec<u16> = RUN_KEY_PATH.encode_utf16().collect();
    let val_name: Vec<u16> = RUN_VALUE_NAME.encode_utf16().collect();
    let mut hkey = HKEY::default();
    let open_res = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
    };
    if open_res.is_err() {
        return false;
    }
    let exists = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_name.as_ptr()),
            None,
            None,
            None,
            None,
        )
        .is_ok()
    };
    let _ = unsafe { RegCloseKey(hkey) };
    exists
}

fn set_autostart_enabled(enable: bool) -> Result<(), String> {
    let subkey: Vec<u16> = RUN_KEY_PATH.encode_utf16().collect();
    let val_name: Vec<u16> = RUN_VALUE_NAME.encode_utf16().collect();
    let mut hkey = HKEY::default();
    unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_WRITE,
            &mut hkey,
        )
    }
    .ok()
    .map_err(|e| format!("RegOpenKeyExW failed: {e}"))?;

    let res = if enable {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let cmd_str = format!("\"{}\" --minimized\0", exe.display());
        let utf16: Vec<u16> = cmd_str.encode_utf16().collect();
        let bytes = unsafe {
            std::slice::from_raw_parts(utf16.as_ptr().cast::<u8>(), utf16.len() * 2)
        };
        unsafe { RegSetValueExW(hkey, PCWSTR(val_name.as_ptr()), 0, REG_SZ, Some(bytes)) }
    } else {
        unsafe { RegDeleteValueW(hkey, PCWSTR(val_name.as_ptr())) }
    };
    let _ = unsafe { RegCloseKey(hkey) };
    res.ok().map_err(|e| format!("Registry update failed: {e}"))
}

pub fn build_tray_icon() -> Icon {
    const SIZE: usize = 16;
    let mut rgba = vec![0_u8; SIZE * SIZE * 4];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let dx = x as f32 - 7.5;
            let dy = y as f32 - 7.5;
            let dist = (dx * dx + dy * dy).sqrt();
            let idx = (y * SIZE + x) * 4;
            if dist <= 6.5 {
                rgba[idx] = 16;
                rgba[idx + 1] = 185;
                rgba[idx + 2] = 129;
                rgba[idx + 3] = 255;
            }
        }
    }
    Icon::from_rgba(rgba, SIZE as u32, SIZE as u32).unwrap_or_else(|_| {
        Icon::from_rgba(vec![255; 4], 1, 1).expect("1x1 fallback icon")
    })
}
