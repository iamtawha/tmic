//! Decoupled Studio-Grade Dark UI + Windows System Tray + Global Hotkey (Thread 3).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, Color32, CornerRadius, RichText, Sense, Stroke, Vec2};
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use qrcode::{Color as QrColor, QrCode};
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::audio_out::{AudioStats, TransportKind};
use crate::bt_rfcomm::{self, BtDeviceInfo};
use crate::dsp::{DspConfig, EqPreset};
use crate::protocol::DEFAULT_NET_PORT;

const BG_CANVAS: Color32 = Color32::from_rgb(10, 12, 16);
const BG_CARD: Color32 = Color32::from_rgb(18, 22, 31);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(33, 40, 55);
const ACCENT_GREEN: Color32 = Color32::from_rgb(16, 185, 129);
const ACCENT_AMBER: Color32 = Color32::from_rgb(245, 158, 11);
const ACCENT_RED: Color32 = Color32::from_rgb(239, 68, 68);
const ACCENT_BLUE: Color32 = Color32::from_rgb(37, 99, 235);
const TEXT_MUTED: Color32 = Color32::from_rgb(148, 163, 184);

pub fn run_ui(
    output_device: String,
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

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("AirMic Studio")
            .with_inner_size([420.0, 690.0])
            .with_resizable(false)
            .with_visible(!start_minimized),
        ..Default::default()
    };

    let bt_devices = bt_rfcomm::list_paired_bt_devices();
    let app = AirMicApp {
        output_device,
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

    eframe::run_native(
        "AirMic Studio",
        options,
        Box::new(|cc| {
            configure_studio_theme(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| format!("UI error: {e}"))?;

    shutdown.store(true, Ordering::Relaxed);
    Ok(())
}

struct AirMicApp {
    output_device: String,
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

        let interval_ms = if self.visible { 33 } else { 150 };
        ctx.request_repaint_after(Duration::from_millis(interval_ms));

        if !self.visible {
            return;
        }

        let connected = self.stats.connected.load(Ordering::Relaxed);
        let transport = TransportKind::from_u8(self.stats.active_transport.load(Ordering::Relaxed));
        let muted = self.dsp_cfg.muted.load(Ordering::Relaxed);
        let vad_active = !muted && self.dsp_cfg.vad_active.load(Ordering::Relaxed);
        let peak = if muted { 0.0 } else { self.stats.load_peak() };
        let peak_db = if peak > 1e-4 {
            20.0 * peak.log10()
        } else {
            -60.0
        };
        let jitter_ms = self.stats.jitter_ms.load(Ordering::Relaxed);
        let pkts = self.stats.packets_rx.load(Ordering::Relaxed);
        let underruns = self.stats.underruns.load(Ordering::Relaxed);

        egui::CentralPanel::default()
            .frame(egui::Frame::central_panel(&ctx.style()).inner_margin(14.0))
            .show(ctx, |ui| {
                // Header
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("AirMic").size(20.0).strong().color(Color32::WHITE));
                        ui.label(RichText::new(&self.output_device).size(11.0).color(TEXT_MUTED));
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let badge_color = if connected { ACCENT_GREEN } else { ACCENT_AMBER };
                        egui::Frame::new()
                            .fill(badge_color.gamma_multiply(0.16))
                            .stroke(Stroke::new(1.0_f32, badge_color.gamma_multiply(0.5)))
                            .corner_radius(CornerRadius::same(12))
                            .inner_margin(egui::Margin::symmetric(10, 4))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(format!("● {}", transport.label()))
                                        .size(11.0)
                                        .strong()
                                        .color(badge_color),
                                );
                            });
                    });
                });

                ui.add_space(10.0);

                // Signal & Mute Card
                studio_card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("INPUT SIGNAL").size(11.0).strong().color(TEXT_MUTED));
                        if vad_active {
                            ui.label(RichText::new("● VOICE").size(10.5).strong().color(ACCENT_GREEN));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("{peak_db:.0} dBFS  ·  Buf {jitter_ms}ms  ·  Drop {underruns}"))
                                    .size(11.0)
                                    .color(TEXT_MUTED),
                            );
                        });
                    });
                    ui.add_space(6.0);
                    draw_dbfs_vu(ui, peak_db, muted);
                    ui.add_space(10.0);

                    ui.horizontal(|ui| {
                        let mute_label = if muted {
                            "MUTED  (Ctrl+Shift+M)"
                        } else {
                            "LIVE  (Ctrl+Shift+M)"
                        };
                        let btn_fill = if muted {
                            Color32::from_rgb(153, 27, 27)
                        } else {
                            ACCENT_BLUE
                        };
                        let mute_w = ui.available_width() - 108.0;
                        let mute_btn = egui::Button::new(
                            RichText::new(mute_label).size(12.5).strong().color(Color32::WHITE),
                        )
                        .fill(btn_fill)
                        .corner_radius(CornerRadius::same(8))
                        .min_size(Vec2::new(mute_w, 36.0));
                        if ui.add(mute_btn).clicked() {
                            self.toggle_mute();
                        }

                        let mon_on = self.dsp_cfg.monitor_enabled.load(Ordering::Relaxed);
                        let mon_btn = egui::Button::new(
                            RichText::new(if mon_on { "🎧 Monitor" } else { "Monitor Off" })
                                .size(11.5)
                                .color(if mon_on { Color32::WHITE } else { TEXT_MUTED }),
                        )
                        .fill(if mon_on { ACCENT_GREEN.gamma_multiply(0.35) } else { BG_CANVAS })
                        .stroke(Stroke::new(1.0_f32, if mon_on { ACCENT_GREEN } else { BORDER_SUBTLE }))
                        .corner_radius(CornerRadius::same(8))
                        .min_size(Vec2::new(100.0, 36.0));
                        if ui.add(mon_btn).clicked() {
                            self.dsp_cfg.monitor_enabled.store(!mon_on, Ordering::Relaxed);
                        }
                    });
                });

                ui.add_space(8.0);

                // Connection Card
                studio_card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("BLUETOOTH PHONE").size(11.0).strong().color(TEXT_MUTED));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(format!("Pkts: {pkts}")).size(10.5).color(TEXT_MUTED));
                        });
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let current_addr = self.bt_target_addr.load(Ordering::Relaxed);
                        let selected_label = if current_addr == 0 {
                            "Select paired phone...".to_string()
                        } else {
                            self.bt_devices
                                .iter()
                                .find(|d| d.addr == current_addr)
                                .map(|d| format!("{} ({})", d.name, d.mac))
                                .unwrap_or_else(|| "Selected".to_string())
                        };
                        egui::ComboBox::from_id_salt("bt_device_combo")
                            .selected_text(selected_label)
                            .width(ui.available_width() - 38.0)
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
                        if ui
                            .add_sized([28.0, 24.0], egui::Button::new("↻"))
                            .on_hover_text("Refresh paired Bluetooth devices")
                            .clicked()
                        {
                            self.bt_devices = bt_rfcomm::list_paired_bt_devices();
                        }
                    });
                });

                ui.add_space(8.0);

                // Studio DSP Rack Card
                studio_card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("STUDIO DSP RACK").size(11.0).strong().color(TEXT_MUTED));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let mut bypass = self.dsp_cfg.bypass.load(Ordering::Relaxed);
                            if toggle_row(ui, "Bypass", &mut bypass) {
                                self.dsp_cfg.bypass.store(bypass, Ordering::Relaxed);
                            }
                        });
                    });
                    ui.add_space(6.0);

                    let bypass = self.dsp_cfg.bypass.load(Ordering::Relaxed);
                    ui.add_enabled_ui(!bypass, |ui| {
                        let mut in_gain = self.dsp_cfg.input_gain_db();
                        if ui
                            .add(
                                egui::Slider::new(&mut in_gain, -12.0..=18.0)
                                    .text("Input Gain")
                                    .suffix(" dB")
                                    .step_by(0.5),
                            )
                            .changed()
                        {
                            self.dsp_cfg.set_input_gain_db(in_gain);
                        }

                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            let mut denoise_on = self.dsp_cfg.denoise_enabled.load(Ordering::Relaxed);
                            if toggle_row(ui, "AI Denoise", &mut denoise_on) {
                                self.dsp_cfg.denoise_enabled.store(denoise_on, Ordering::Relaxed);
                            }
                            let mut mix_pct = self.dsp_cfg.denoise_mix() * 100.0;
                            if ui
                                .add_enabled(
                                    denoise_on,
                                    egui::Slider::new(&mut mix_pct, 0.0..=100.0)
                                        .suffix("%")
                                        .step_by(5.0),
                                )
                                .changed()
                            {
                                self.dsp_cfg.set_denoise_mix(mix_pct / 100.0);
                            }
                        });

                        ui.horizontal(|ui| {
                            let mut gate_on = self.dsp_cfg.gate_enabled.load(Ordering::Relaxed);
                            if toggle_row(ui, "Noise Gate", &mut gate_on) {
                                self.dsp_cfg.gate_enabled.store(gate_on, Ordering::Relaxed);
                            }
                            let mut gate_db = self.dsp_cfg.gate_threshold_db();
                            if ui
                                .add_enabled(
                                    gate_on,
                                    egui::Slider::new(&mut gate_db, -80.0..=-10.0)
                                        .suffix(" dB")
                                        .step_by(1.0),
                                )
                                .changed()
                            {
                                self.dsp_cfg.set_gate_threshold_db(gate_db);
                            }
                        });

                        ui.horizontal(|ui| {
                            let mut agc_on = self.dsp_cfg.agc_enabled.load(Ordering::Relaxed);
                            if toggle_row(ui, "AGC & Limiter", &mut agc_on) {
                                self.dsp_cfg.agc_enabled.store(agc_on, Ordering::Relaxed);
                            }
                            ui.add_space(16.0);
                            let mut eq_on = self.dsp_cfg.eq_enabled.load(Ordering::Relaxed);
                            if toggle_row(ui, "3-Band EQ", &mut eq_on) {
                                self.dsp_cfg.eq_enabled.store(eq_on, Ordering::Relaxed);
                            }
                        });

                        let eq_on = self.dsp_cfg.eq_enabled.load(Ordering::Relaxed);
                        let current_preset = self.dsp_cfg.eq_preset();
                        ui.add_enabled_ui(eq_on, |ui| {
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                for (preset, name) in [
                                    (EqPreset::Neutral, "Neutral"),
                                    (EqPreset::MeetingClarity, "Meeting"),
                                    (EqPreset::PodcastWarmth, "Podcast"),
                                    (EqPreset::DiscordClean, "Discord"),
                                ] {
                                    let active = current_preset == preset;
                                    let btn = egui::Button::new(
                                        RichText::new(name)
                                            .size(11.5)
                                            .color(if active { Color32::WHITE } else { TEXT_MUTED }),
                                    )
                                    .fill(if active { ACCENT_BLUE } else { BG_CANVAS })
                                    .corner_radius(CornerRadius::same(6));
                                    if ui.add(btn).clicked() {
                                        self.dsp_cfg.set_eq_preset(preset);
                                    }
                                }
                            });

                            let (mut low, mut mid, mut high) = self.dsp_cfg.eq_bands_db();
                            let mut eq_changed = false;
                            eq_changed |= ui
                                .add(egui::Slider::new(&mut low, -12.0..=12.0).text("Bass").suffix(" dB").step_by(0.5))
                                .changed();
                            eq_changed |= ui
                                .add(egui::Slider::new(&mut mid, -12.0..=12.0).text("Mid").suffix(" dB").step_by(0.5))
                                .changed();
                            eq_changed |= ui
                                .add(egui::Slider::new(&mut high, -12.0..=12.0).text("Treble").suffix(" dB").step_by(0.5))
                                .changed();
                            if eq_changed {
                                self.dsp_cfg.set_eq_bands_db(low, mid, high);
                            }
                        });
                    });
                });

                ui.add_space(6.0);

                ui.collapsing(RichText::new("Wi-Fi QR & USB ADB").size(12.0).color(TEXT_MUTED), |ui| {
                    if let Ok(ip) = local_ip_address::local_ip() {
                        let uri = format!("airmic://udp?ip={ip}&port={DEFAULT_NET_PORT}");
                        ui.label(RichText::new(&uri).size(11.0).color(Color32::LIGHT_GRAY));
                        if let Ok(code) = QrCode::new(uri.as_bytes()) {
                            draw_qr_code(ui, &code);
                        }
                    }
                    ui.label(
                        RichText::new(format!("adb reverse tcp:{DEFAULT_NET_PORT} tcp:{DEFAULT_NET_PORT}"))
                            .size(11.0)
                            .color(TEXT_MUTED),
                    );
                });
            });
    }
}

fn toggle_row(ui: &mut egui::Ui, label: &str, on: &mut bool) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let desired_size = Vec2::new(32.0, 18.0);
        let (rect, response) = ui.allocate_exact_size(desired_size, Sense::click());
        if response.clicked() {
            *on = !*on;
            changed = true;
        }
        let how_on = ui.ctx().animate_bool_responsive(response.id, *on);
        let bg = if *on {
            ACCENT_GREEN.gamma_multiply(0.85)
        } else {
            Color32::from_rgb(45, 53, 72)
        };
        ui.painter().rect_filled(rect, CornerRadius::same(9), bg);
        let circle_x = egui::lerp((rect.min.x + 9.0)..=(rect.max.x - 9.0), how_on);
        ui.painter().circle_filled(
            egui::pos2(circle_x, rect.center().y),
            6.5,
            Color32::WHITE,
        );
        ui.label(RichText::new(label).size(12.0).color(Color32::LIGHT_GRAY));
    });
    changed
}

fn studio_card(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(12.0)
        .show(ui, add_contents);
}

fn draw_dbfs_vu(ui: &mut egui::Ui, peak_db: f32, muted: bool) {
    const SEGMENTS: usize = 28;
    let width = ui.available_width();
    let height = 14.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let painter = ui.painter();

    let norm = ((peak_db + 60.0) / 60.0).clamp(0.0, 1.0);
    let active_count = if muted || peak_db <= -59.5 {
        0
    } else {
        ((norm * SEGMENTS as f32).ceil() as usize).min(SEGMENTS)
    };

    let gap = 2.5;
    let seg_w = (width - gap * (SEGMENTS as f32 - 1.0)) / SEGMENTS as f32;
    for i in 0..SEGMENTS {
        let x = rect.min.x + i as f32 * (seg_w + gap);
        let seg_rect = egui::Rect::from_min_size(egui::pos2(x, rect.min.y), Vec2::new(seg_w, height));
        let lit = i < active_count;
        let base_color = if i >= 24 {
            ACCENT_RED
        } else if i >= 19 {
            ACCENT_AMBER
        } else {
            ACCENT_GREEN
        };
        let fill = if lit {
            base_color
        } else {
            Color32::from_rgb(26, 32, 44)
        };
        painter.rect_filled(seg_rect, CornerRadius::same(2), fill);
    }
}

fn configure_studio_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG_CANVAS;
    visuals.window_fill = BG_CANVAS;
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(28, 34, 46);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(39, 47, 64);
    visuals.widgets.active.bg_fill = ACCENT_BLUE;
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
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total, total), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 2.0, Color32::WHITE);
    for y in 0..w {
        for x in 0..w {
            if code[(x, y)] == QrColor::Dark {
                let min = rect.min + Vec2::new(x as f32 * module_px, y as f32 * module_px);
                let cell = egui::Rect::from_min_size(min, Vec2::splat(module_px));
                painter.rect_filled(cell, 0.0, Color32::BLACK);
            }
        }
    }
}
