//! Decoupled minimal dark UI + Windows System Tray + Global Hotkey (Thread 3).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use eframe::egui;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::audio_out::{AudioStats, TransportKind};
use crate::bt_rfcomm::{self, BtDeviceInfo};
use crate::dsp::{DspConfig, EqPreset};
use crate::protocol::DEFAULT_NET_PORT;
use qrcode::{Color as QrColor, QrCode};

pub fn run_ui(
    output_device: String,
    monitor: bool,
    start_minimized: bool,
    dsp_cfg: Arc<DspConfig>,
    stats: Arc<AudioStats>,
    bt_target_addr: Arc<AtomicU64>,
    shutdown: Arc<AtomicBool>,
) -> Result<(), String> {
    let menu = Menu::new();
    let item_show = MenuItem::new("Show / Hide AirMic", true, None);
    let item_mute = MenuItem::new("Toggle Mute (Ctrl+Shift+M)", true, None);
    let item_exit = MenuItem::new("Exit", true, None);
    let id_show = item_show.id().clone();
    let id_mute = item_mute.id().clone();
    let id_exit = item_exit.id().clone();

    menu.append_items(&[
        &item_show,
        &item_mute,
        &PredefinedMenuItem::separator(),
        &item_exit,
    ])
    .map_err(|e| format!("Failed to build tray menu: {e}"))?;

    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("AirMic — Virtual Microphone")
        .with_icon(build_tray_icon())
        .build()
        .map_err(|e| format!("Failed to create tray icon: {e}"))?;

    let hotkey_mgr = GlobalHotKeyManager::new().ok();
    let mute_hotkey = HotKey::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::KeyM);
    let mute_hotkey_id = mute_hotkey.id();
    if let Some(mgr) = hotkey_mgr.as_ref() {
        let _ = mgr.register(mute_hotkey);
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("AirMic")
            .with_inner_size([390.0, 560.0])
            .with_resizable(false)
            .with_visible(!start_minimized),
        ..Default::default()
    };

    let bt_devices = bt_rfcomm::list_paired_bt_devices();
    let app = AirMicApp {
        output_device,
        monitor,
        dsp_cfg,
        stats,
        bt_target_addr,
        bt_devices,
        shutdown: Arc::clone(&shutdown),
        visible: !start_minimized,
        should_exit: false,
        _tray: tray,
        _hotkey_mgr: hotkey_mgr,
        mute_hotkey_id,
        id_show,
        id_mute,
        id_exit,
    };

    eframe::run_native("AirMic", options, Box::new(|cc| {
        configure_dark_theme(&cc.egui_ctx);
        Ok(Box::new(app))
    }))
    .map_err(|e| format!("UI error: {e}"))?;

    shutdown.store(true, Ordering::Relaxed);
    Ok(())
}

struct AirMicApp {
    output_device: String,
    monitor: bool,
    dsp_cfg: Arc<DspConfig>,
    stats: Arc<AudioStats>,
    bt_target_addr: Arc<AtomicU64>,
    bt_devices: Vec<BtDeviceInfo>,
    shutdown: Arc<AtomicBool>,
    visible: bool,
    should_exit: bool,
    _tray: TrayIcon,
    _hotkey_mgr: Option<GlobalHotKeyManager>,
    mute_hotkey_id: u32,
    id_show: MenuId,
    id_mute: MenuId,
    id_exit: MenuId,
}

impl AirMicApp {
    fn toggle_mute(&self) {
        let prev = self.dsp_cfg.muted.load(Ordering::Relaxed);
        self.dsp_cfg.muted.store(!prev, Ordering::Relaxed);
    }

    fn set_visible(&mut self, ctx: &egui::Context, show: bool) {
        self.visible = show;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(show));
        if show {
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
    }

    fn poll_system_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = ev
            {
                self.set_visible(ctx, !self.visible);
            }
        }

        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            if ev.id == self.id_show {
                self.set_visible(ctx, !self.visible);
            } else if ev.id == self.id_mute {
                self.toggle_mute();
            } else if ev.id == self.id_exit {
                self.should_exit = true;
                self.shutdown.store(true, Ordering::Relaxed);
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }

        while let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
            if ev.id == self.mute_hotkey_id && ev.state == HotKeyState::Pressed {
                self.toggle_mute();
            }
        }
    }
}

impl eframe::App for AirMicApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_system_events(ctx);

        if ctx.input(|i| i.viewport().close_requested()) && !self.should_exit {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.set_visible(ctx, false);
        }

        // Cap UI repaint at ~30fps when visible; slow-poll when hidden in tray
        let interval_ms = if self.visible { 33 } else { 150 };
        ctx.request_repaint_after(Duration::from_millis(interval_ms));

        if !self.visible {
            return;
        }

        let connected = self.stats.connected.load(Ordering::Relaxed);
        let transport = TransportKind::from_u8(self.stats.active_transport.load(Ordering::Relaxed));
        let muted = self.dsp_cfg.muted.load(Ordering::Relaxed);
        let peak = if muted { 0.0 } else { self.stats.load_peak() };
        let jitter_ms = self.stats.jitter_ms.load(Ordering::Relaxed);
        let pkts = self.stats.packets_rx.load(Ordering::Relaxed);
        let underruns = self.stats.underruns.load(Ordering::Relaxed);

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading(egui::RichText::new("AirMic").strong().color(egui::Color32::WHITE));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let color = if connected {
                        egui::Color32::from_rgb(16, 185, 129)
                    } else {
                        egui::Color32::from_rgb(245, 158, 11)
                    };
                    ui.label(egui::RichText::new(transport.label()).small().strong().color(color));
                });
            });

            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(format!(
                    "Sink: {}  |  Monitor: {}",
                    self.output_device,
                    if self.monitor { "ON" } else { "OFF" }
                ))
                .small()
                .color(egui::Color32::GRAY),
            );
            ui.separator();

            // Live VU Meter
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Input Level");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(format!("Buf: {jitter_ms}ms  |  Pkts: {pkts}  |  Drop: {underruns}"))
                            .small()
                            .color(egui::Color32::GRAY),
                    );
                });
            });
            let vu_color = if muted {
                egui::Color32::from_rgb(107, 114, 128)
            } else if peak > 0.85 {
                egui::Color32::from_rgb(239, 68, 68)
            } else {
                egui::Color32::from_rgb(16, 185, 129)
            };
            ui.add(
                egui::ProgressBar::new(peak.clamp(0.0, 1.0))
                    .fill(vu_color)
                    .desired_height(14.0),
            );

            ui.add_space(12.0);
            let mute_text = if muted {
                "MUTED  (Ctrl+Shift+M to Unmute)"
            } else {
                "LIVE  (Ctrl+Shift+M to Mute)"
            };
            let mute_btn = egui::Button::new(
                egui::RichText::new(mute_text).strong().color(egui::Color32::WHITE),
            )
            .fill(if muted {
                egui::Color32::from_rgb(185, 28, 28)
            } else {
                egui::Color32::from_rgb(29, 78, 216)
            })
            .min_size(egui::vec2(ui.available_width(), 40.0));
            if ui.add(mute_btn).clicked() {
                self.toggle_mute();
            }

            ui.add_space(10.0);
            ui.separator();
            ui.label(egui::RichText::new("Real-Time DSP Chain").strong());
            ui.add_space(6.0);

            let mut bypass = self.dsp_cfg.bypass.load(Ordering::Relaxed);
            if ui.checkbox(&mut bypass, "Bypass All DSP (Raw Opus)").changed() {
                self.dsp_cfg.bypass.store(bypass, Ordering::Relaxed);
            }

            ui.add_enabled_ui(!bypass, |ui| {
                let mut gate_on = self.dsp_cfg.gate_enabled.load(Ordering::Relaxed);
                if ui.checkbox(&mut gate_on, "Noise Gate").changed() {
                    self.dsp_cfg.gate_enabled.store(gate_on, Ordering::Relaxed);
                }

                let mut gate_db = self.dsp_cfg.gate_threshold_db();
                if ui
                    .add_enabled(
                        gate_on,
                        egui::Slider::new(&mut gate_db, -80.0..=-10.0)
                            .text("Gate dB")
                            .step_by(1.0),
                    )
                    .changed()
                {
                    self.dsp_cfg.set_gate_threshold_db(gate_db);
                }

                let mut denoise_on = self.dsp_cfg.denoise_enabled.load(Ordering::Relaxed);
                if ui.checkbox(&mut denoise_on, "AI Noise Cancel (nnnoiseless)").changed() {
                    self.dsp_cfg.denoise_enabled.store(denoise_on, Ordering::Relaxed);
                }

                let mut agc_on = self.dsp_cfg.agc_enabled.load(Ordering::Relaxed);
                if ui.checkbox(&mut agc_on, "AGC & Compressor").changed() {
                    self.dsp_cfg.agc_enabled.store(agc_on, Ordering::Relaxed);
                }

                let mut eq_on = self.dsp_cfg.eq_enabled.load(Ordering::Relaxed);
                if ui.checkbox(&mut eq_on, "Voice Clarity EQ").changed() {
                    self.dsp_cfg.eq_enabled.store(eq_on, Ordering::Relaxed);
                }

                let current_preset = self.dsp_cfg.eq_preset();
                ui.add_enabled_ui(eq_on, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Preset:");
                        for (preset, name) in [
                            (EqPreset::Neutral, "Neutral"),
                            (EqPreset::MeetingClarity, "Meeting"),
                            (EqPreset::PodcastWarmth, "Podcast"),
                            (EqPreset::DiscordClean, "Discord"),
                        ] {
                            if ui.selectable_label(current_preset == preset, name).clicked() {
                                self.dsp_cfg.set_eq_preset(preset);
                            }
                        }
                    });
                });
            });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("BT Phone:");
                let current_addr = self.bt_target_addr.load(Ordering::Relaxed);
                let selected_label = if current_addr == 0 {
                    "Off / Select Phone".to_string()
                } else {
                    self.bt_devices
                        .iter()
                        .find(|d| d.addr == current_addr)
                        .map(|d| format!("{} ({})", d.name, d.mac))
                        .unwrap_or_else(|| "Selected".to_string())
                };
                egui::ComboBox::from_id_salt("bt_device_combo")
                    .selected_text(selected_label)
                    .width(210.0)
                    .show_ui(ui, |ui| {
                        if ui.selectable_label(current_addr == 0, "Off (USB / Wi-Fi only)").clicked() {
                            self.bt_target_addr.store(0, Ordering::Relaxed);
                        }
                        for dev in &self.bt_devices {
                            let label = format!("{} ({})", dev.name, dev.mac);
                            if ui.selectable_label(current_addr == dev.addr, label).clicked() {
                                self.bt_target_addr.store(dev.addr, Ordering::Relaxed);
                            }
                        }
                    });
                if ui.button("↻").on_hover_text("Refresh paired BT devices").clicked() {
                    self.bt_devices = bt_rfcomm::list_paired_bt_devices();
                }
            });

            ui.add_space(6.0);
            ui.collapsing("Wi-Fi QR / USB ADB Info", |ui| {
                if let Ok(ip) = local_ip_address::local_ip() {
                    let uri = format!("airmic://udp?ip={ip}&port={DEFAULT_NET_PORT}");
                    ui.label(egui::RichText::new(&uri).small().color(egui::Color32::LIGHT_GRAY));
                    if let Ok(code) = QrCode::new(uri.as_bytes()) {
                        draw_qr_code(ui, &code);
                    }
                } else {
                    ui.label(egui::RichText::new("LAN IP unavailable").small());
                }
                ui.label(
                    egui::RichText::new(format!("USB: adb reverse tcp:{DEFAULT_NET_PORT} tcp:{DEFAULT_NET_PORT}"))
                        .small()
                        .color(egui::Color32::GRAY),
                );
            });

            ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                ui.label(
                    egui::RichText::new("Closing window minimizes to System Tray.")
                        .small()
                        .color(egui::Color32::DARK_GRAY),
                );
            });
        });
    }
}

fn configure_dark_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = egui::Color32::from_rgb(12, 12, 15);
    visuals.window_fill = egui::Color32::from_rgb(12, 12, 15);
    ctx.set_visuals(visuals);
}

fn build_tray_icon() -> Icon {
    const SIZE: usize = 16;
    let mut rgba = vec![0_u8; SIZE * SIZE * 4];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let dx = x as f32 - 7.5;
            let dy = y as f32 - 7.5;
            let dist = (dx * dx + dy * dy).sqrt();
            let idx = (y * SIZE + x) * 4;
            if dist <= 6.5 {
                // Emerald green circle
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

fn draw_qr_code(ui: &mut egui::Ui, code: &QrCode) {
    let w = code.width();
    let module_px = 3.0_f32;
    let total = (w as f32) * module_px;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(total, total), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 2.0, egui::Color32::WHITE);
    for y in 0..w {
        for x in 0..w {
            if code[(x, y)] == QrColor::Dark {
                let min = rect.min + egui::vec2(x as f32 * module_px, y as f32 * module_px);
                let cell = egui::Rect::from_min_size(min, egui::vec2(module_px, module_px));
                painter.rect_filled(cell, 0.0, egui::Color32::BLACK);
            }
        }
    }
}
