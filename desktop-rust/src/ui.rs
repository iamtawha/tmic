//! Decoupled Studio-Grade Dark UI + Windows System Tray + Global Hotkey (Thread 3).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, Color32, CornerRadius, RichText, Stroke, Vec2};
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use qrcode::{Color as QrColor, QrCode};
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::audio_out::{AudioStats, TransportKind};
use crate::bt_rfcomm::{self, BtDeviceInfo};
use crate::dsp::{DspConfig, EqPreset};
use crate::protocol::DEFAULT_NET_PORT;

const BG_CANVAS: Color32 = Color32::from_rgb(11, 13, 17);
const BG_CARD: Color32 = Color32::from_rgb(19, 23, 32);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(34, 41, 56);
const ACCENT_GREEN: Color32 = Color32::from_rgb(16, 185, 129);
const ACCENT_AMBER: Color32 = Color32::from_rgb(245, 158, 11);
const ACCENT_RED: Color32 = Color32::from_rgb(239, 68, 68);
const ACCENT_BLUE: Color32 = Color32::from_rgb(37, 99, 235);
const TEXT_MUTED: Color32 = Color32::from_rgb(148, 163, 184);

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
            .with_title("AirMic")
            .with_inner_size([400.0, 610.0])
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

    eframe::run_native(
        "AirMic",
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

        egui::CentralPanel::default()
            .frame(egui::Frame::central_panel(&ctx.style()).inner_margin(14.0))
            .show(ctx, |ui| {
                // Header
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("AirMic")
                                .size(20.0)
                                .strong()
                                .color(Color32::WHITE),
                        );
                        ui.label(
                            RichText::new(format!(
                                "{} · Monitor {}",
                                self.output_device,
                                if self.monitor { "ON" } else { "OFF" }
                            ))
                            .size(11.0)
                            .color(TEXT_MUTED),
                        );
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
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("Buf {jitter_ms}ms · Pkts {pkts} · Drop {underruns}"))
                                    .size(11.0)
                                    .color(TEXT_MUTED),
                            );
                        });
                    });
                    ui.add_space(6.0);
                    draw_segmented_vu(ui, peak, muted);
                    ui.add_space(10.0);

                    let mute_label = if muted {
                        "🔇  MUTED  (Ctrl+Shift+M to Unmute)"
                    } else {
                        "🎙  LIVE  (Ctrl+Shift+M to Mute)"
                    };
                    let btn_fill = if muted {
                        Color32::from_rgb(153, 27, 27)
                    } else {
                        ACCENT_BLUE
                    };
                    let mute_btn = egui::Button::new(
                        RichText::new(mute_label).size(13.0).strong().color(Color32::WHITE),
                    )
                    .fill(btn_fill)
                    .corner_radius(CornerRadius::same(8))
                    .min_size(Vec2::new(ui.available_width(), 38.0));

                    if ui.add(mute_btn).clicked() {
                        self.toggle_mute();
                    }
                });

                ui.add_space(8.0);

                // Connection Card
                studio_card(ui, |ui| {
                    ui.label(RichText::new("BLUETOOTH PHONE (WO MIC MODE)").size(11.0).strong().color(TEXT_MUTED));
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

                // DSP Rack Card
                studio_card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("REAL-TIME DSP RACK").size(11.0).strong().color(TEXT_MUTED));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let mut bypass = self.dsp_cfg.bypass.load(Ordering::Relaxed);
                            if ui.checkbox(&mut bypass, "Bypass").changed() {
                                self.dsp_cfg.bypass.store(bypass, Ordering::Relaxed);
                            }
                        });
                    });
                    ui.add_space(4.0);

                    let bypass = self.dsp_cfg.bypass.load(Ordering::Relaxed);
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
                                    .suffix(" dB")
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
                        if ui.checkbox(&mut agc_on, "AGC & Peak Limiter").changed() {
                            self.dsp_cfg.agc_enabled.store(agc_on, Ordering::Relaxed);
                        }

                        let mut eq_on = self.dsp_cfg.eq_enabled.load(Ordering::Relaxed);
                        if ui.checkbox(&mut eq_on, "Voice Clarity EQ").changed() {
                            self.dsp_cfg.eq_enabled.store(eq_on, Ordering::Relaxed);
                        }

                        let current_preset = self.dsp_cfg.eq_preset();
                        ui.add_enabled_ui(eq_on, |ui| {
                            ui.add_space(4.0);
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
                        });
                    });
                });

                ui.add_space(8.0);

                // Wi-Fi QR / USB Info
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

fn studio_card(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(12.0)
        .show(ui, add_contents);
}

fn draw_segmented_vu(ui: &mut egui::Ui, peak: f32, muted: bool) {
    const SEGMENTS: usize = 24;
    let width = ui.available_width();
    let height = 14.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), egui::Sense::hover());
    let painter = ui.painter();

    let gap = 3.0;
    let seg_w = (width - gap * (SEGMENTS as f32 - 1.0)) / SEGMENTS as f32;
    let active_count = if muted {
        0
    } else {
        ((peak.clamp(0.0, 1.0) * SEGMENTS as f32).ceil() as usize).min(SEGMENTS)
    };

    for i in 0..SEGMENTS {
        let x = rect.min.x + i as f32 * (seg_w + gap);
        let seg_rect = egui::Rect::from_min_size(egui::pos2(x, rect.min.y), Vec2::new(seg_w, height));
        let lit = i < active_count;
        let base_color = if i >= 20 {
            ACCENT_RED
        } else if i >= 15 {
            ACCENT_AMBER
        } else {
            ACCENT_GREEN
        };
        let fill = if lit {
            base_color
        } else {
            Color32::from_rgb(28, 34, 46)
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
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total, total), egui::Sense::hover());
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
