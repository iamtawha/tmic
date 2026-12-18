//! Decoupled Studio-Grade Dark UI (`--ui-only` subprocess talking to tray_daemon via IPC).

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use eframe::egui::{self, Color32, CornerRadius, RichText, Sense, Stroke, Vec2};
use qrcode::{Color as QrColor, QrCode};

use crate::audio_out::TransportKind;
use crate::bt_rfcomm::{self, BtDeviceInfo};
use crate::dsp::EqPreset;
use crate::protocol::DEFAULT_NET_PORT;
use crate::tray_daemon::CONTROL_IPC_ADDR;
use crate::updater::{self, UpdateStatus, CURRENT_VERSION};

const BG_CANVAS: Color32 = Color32::from_rgb(10, 12, 16);
const BG_CARD: Color32 = Color32::from_rgb(18, 22, 31);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(33, 40, 55);
const ACCENT_GREEN: Color32 = Color32::from_rgb(16, 185, 129);
const ACCENT_AMBER: Color32 = Color32::from_rgb(245, 158, 11);
const ACCENT_RED: Color32 = Color32::from_rgb(239, 68, 68);
const ACCENT_BLUE: Color32 = Color32::from_rgb(37, 99, 235);
const TEXT_MUTED: Color32 = Color32::from_rgb(148, 163, 184);

#[derive(Default)]
struct RemoteSnapshot {
    connected: bool,
    transport: u8,
    muted: bool,
    vad_active: bool,
    peak: f32,
    jitter_ms: u32,
    packets_rx: u64,
    underruns: u64,
    monitor: bool,
    bypass: bool,
    input_gain_db: f32,
    denoise_on: bool,
    gate_on: bool,
    gate_db: f32,
    agc_on: bool,
    eq_on: bool,
    preset: u8,
    eq_low: f32,
    eq_mid: f32,
    eq_high: f32,
    bt_addr: u64,
    output_device: String,
    peer_name: String,
}

pub fn run_ui_client() -> Result<(), String> {
    let stream = TcpStream::connect(CONTROL_IPC_ADDR)
        .map_err(|e| format!("Failed to connect to AirMic daemon ({CONTROL_IPC_ADDR}): {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
    let writer = stream.try_clone().map_err(|e| e.to_string())?;
    let reader = BufReader::new(stream);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(format!("AirMic Studio v{CURRENT_VERSION}"))
            .with_icon(std::sync::Arc::new(build_window_icon()))
            .with_inner_size([420.0, 715.0])
            .with_resizable(false),
        ..Default::default()
    };

    let app = AirMicUiApp {
        writer,
        reader,
        snap: RemoteSnapshot::default(),
        bt_devices: bt_rfcomm::list_paired_bt_devices(),
        update_status: Arc::new(Mutex::new(UpdateStatus::Idle)),
    };

    eframe::run_native(
        "AirMic Studio",
        options,
        Box::new(|cc| {
            configure_studio_theme(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| format!("UI error: {e}"))
}

struct AirMicUiApp {
    writer: TcpStream,
    reader: BufReader<TcpStream>,
    snap: RemoteSnapshot,
    bt_devices: Vec<BtDeviceInfo>,
    update_status: Arc<Mutex<UpdateStatus>>,
}

impl AirMicUiApp {
    fn trigger_update_check(&self) {
        if let Ok(mut st) = self.update_status.lock() {
            if matches!(*st, UpdateStatus::Checking) {
                return;
            }
            *st = UpdateStatus::Checking;
        }
        let status_ref = Arc::clone(&self.update_status);
        thread::spawn(move || {
            let res = updater::check_latest_release();
            if let Ok(mut st) = status_ref.lock() {
                *st = res;
            }
        });
    }

    fn start_download_update(&self, tag: String, url: String) {
        if let Ok(mut st) = self.update_status.lock() {
            *st = UpdateStatus::Downloading(tag);
        }
        let status_ref = Arc::clone(&self.update_status);
        thread::spawn(move || {
            let next = match updater::download_update_exe(&url) {
                Ok(staged) => UpdateStatus::ReadyToRestart(staged),
                Err(e) => UpdateStatus::Error(e),
            };
            if let Ok(mut st) = status_ref.lock() {
                *st = next;
            }
        });
    }
    fn send_cmd(&mut self, cmd: &str) {
        let _ = writeln!(self.writer, "{cmd}");
    }

    fn poll_snapshot(&mut self) -> bool {
        if writeln!(self.writer, "GET").is_err() {
            return false;
        }
        let mut line = String::new();
        if self.reader.read_line(&mut line).is_err() {
            return false;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 23 || parts[0] != "STAT" {
            return true;
        }
        self.snap.connected = parts[1] == "1";
        self.snap.transport = parts[2].parse().unwrap_or(0);
        self.snap.muted = parts[3] == "1";
        self.snap.vad_active = parts[4] == "1";
        self.snap.peak = parts[5].parse().unwrap_or(0.0);
        self.snap.jitter_ms = parts[6].parse().unwrap_or(0);
        self.snap.packets_rx = parts[7].parse().unwrap_or(0);
        self.snap.underruns = parts[8].parse().unwrap_or(0);
        self.snap.monitor = parts[9] == "1";
        self.snap.bypass = parts[10] == "1";
        self.snap.input_gain_db = parts[11].parse().unwrap_or(0.0);
        self.snap.denoise_on = parts[12] == "1";
        self.snap.gate_on = parts[13] == "1";
        self.snap.gate_db = parts[14].parse().unwrap_or(-46.0);
        self.snap.agc_on = parts[15] == "1";
        self.snap.eq_on = parts[16] == "1";
        self.snap.preset = parts[17].parse().unwrap_or(3);
        self.snap.eq_low = parts[18].parse().unwrap_or(0.0);
        self.snap.eq_mid = parts[19].parse().unwrap_or(0.0);
        self.snap.eq_high = parts[20].parse().unwrap_or(0.0);
        self.snap.bt_addr = parts[21].parse().unwrap_or(0);
        self.snap.output_device = parts[22].replace('_', " ");
        self.snap.peer_name = parts
            .get(23)
            .filter(|&&s| s != "-")
            .map(|s| s.replace('_', " "))
            .unwrap_or_default();
        true
    }
}

impl eframe::App for AirMicUiApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.poll_snapshot() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(33));

        let transport = TransportKind::from_u8(self.snap.transport);
        let peak_db = if !self.snap.muted && self.snap.peak > 1e-4 {
            20.0 * self.snap.peak.log10()
        } else {
            -60.0
        };

        egui::CentralPanel::default()
            .frame(egui::Frame::central_panel(&ctx.style()).inner_margin(14.0))
            .show(ctx, |ui| {
                // Header
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("AirMic").size(20.0).strong().color(Color32::WHITE));
                            ui.label(
                                RichText::new(format!("v{CURRENT_VERSION}"))
                                    .size(11.0)
                                    .color(ACCENT_GREEN),
                            );
                        });
                        ui.label(RichText::new(&self.snap.output_device).size(11.0).color(TEXT_MUTED));
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let badge_color = if self.snap.connected { ACCENT_GREEN } else { ACCENT_AMBER };
                        egui::Frame::new()
                            .fill(badge_color.gamma_multiply(0.16))
                            .stroke(Stroke::new(1.0_f32, badge_color.gamma_multiply(0.5)))
                            .corner_radius(CornerRadius::same(12))
                            .inner_margin(egui::Margin::symmetric(10, 4))
                            .show(ui, |ui| {
                                let status_txt = if self.snap.connected && !self.snap.peer_name.is_empty() {
                                    format!("● {} · {}", transport.label(), self.snap.peer_name)
                                } else {
                                    format!("● {}", transport.label())
                                };
                                ui.label(
                                    RichText::new(status_txt)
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
                        if self.snap.vad_active && !self.snap.muted {
                            ui.label(RichText::new("● VOICE").size(10.5).strong().color(ACCENT_GREEN));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "{peak_db:.0} dBFS  ·  Buf {}ms  ·  Drop {}",
                                    self.snap.jitter_ms, self.snap.underruns
                                ))
                                .size(11.0)
                                .color(TEXT_MUTED),
                            );
                        });
                    });
                    ui.add_space(6.0);
                    draw_dbfs_vu(ui, peak_db, self.snap.muted);
                    ui.add_space(10.0);

                    ui.horizontal(|ui| {
                        let mute_label = if self.snap.muted {
                            "MUTED  (Ctrl+Shift+M)"
                        } else {
                            "LIVE  (Ctrl+Shift+M)"
                        };
                        let btn_fill = if self.snap.muted {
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
                            let next = u8::from(!self.snap.muted);
                            self.send_cmd(&format!("MUTE {next}"));
                        }

                        let mon_on = self.snap.monitor;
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
                            let next = u8::from(!mon_on);
                            self.send_cmd(&format!("MON {next}"));
                        }
                    });
                });

                ui.add_space(8.0);

                // Connection Card
                studio_card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("BLUETOOTH PHONE").size(11.0).strong().color(TEXT_MUTED));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(format!("Pkts: {}", self.snap.packets_rx)).size(10.5).color(TEXT_MUTED));
                        });
                    });
                    ui.add_space(6.0);
                    let current_addr = self.snap.bt_addr;
                    let mut picked_addr = current_addr;
                    ui.horizontal_wrapped(|ui| {
                        let off_btn = egui::Button::new(
                            RichText::new("Off")
                                .size(11.5)
                                .color(if current_addr == 0 { Color32::WHITE } else { TEXT_MUTED }),
                        )
                        .fill(if current_addr == 0 { ACCENT_BLUE } else { BG_CANVAS })
                        .corner_radius(CornerRadius::same(6));
                        if ui.add(off_btn).clicked() {
                            picked_addr = 0;
                        }

                        for dev in &self.bt_devices {
                            let active = current_addr == dev.addr;
                            let btn = egui::Button::new(
                                RichText::new(&dev.name)
                                    .size(11.5)
                                    .color(if active { Color32::WHITE } else { TEXT_MUTED }),
                            )
                            .fill(if active { ACCENT_GREEN.gamma_multiply(0.45) } else { BG_CANVAS })
                            .stroke(Stroke::new(1.0_f32, if active { ACCENT_GREEN } else { BORDER_SUBTLE }))
                            .corner_radius(CornerRadius::same(6));
                            if ui.add(btn).on_hover_text(&dev.mac).clicked() {
                                picked_addr = dev.addr;
                            }
                        }

                        if ui
                            .add_sized([26.0, 22.0], egui::Button::new("↻"))
                            .on_hover_text("Refresh paired Bluetooth devices")
                            .clicked()
                        {
                            self.bt_devices = bt_rfcomm::list_paired_bt_devices();
                        }
                    });
                    if picked_addr != current_addr {
                        self.snap.bt_addr = picked_addr;
                        self.send_cmd(&format!("BT_ADDR {picked_addr}"));
                    }
                });

                ui.add_space(8.0);

                // Studio DSP Rack Card
                studio_card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("STUDIO DSP RACK").size(11.0).strong().color(TEXT_MUTED));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let mut bypass = self.snap.bypass;
                            if toggle_row(ui, "Bypass", &mut bypass) {
                                self.send_cmd(&format!("BYP {}", u8::from(bypass)));
                            }
                        });
                    });
                    ui.add_space(6.0);

                    ui.add_enabled_ui(!self.snap.bypass, |ui| {
                        let mut in_gain = self.snap.input_gain_db;
                        if ui
                            .add(
                                egui::Slider::new(&mut in_gain, -12.0..=18.0)
                                    .text("Input Gain")
                                    .suffix(" dB")
                                    .step_by(0.5),
                            )
                            .changed()
                        {
                            self.send_cmd(&format!("IN_GAIN {in_gain:.2}"));
                        }

                        ui.add_space(4.0);
                        let mut denoise_on = self.snap.denoise_on;
                        if toggle_row(ui, "AI Denoise (RNNoise)", &mut denoise_on) {
                            self.send_cmd(&format!("DEN_ON {}", u8::from(denoise_on)));
                        }

                        ui.horizontal(|ui| {
                            let mut gate_on = self.snap.gate_on;
                            if toggle_row(ui, "Noise Gate", &mut gate_on) {
                                self.send_cmd(&format!("GATE_ON {}", u8::from(gate_on)));
                            }
                            let mut gate_db = self.snap.gate_db;
                            if ui
                                .add_enabled(
                                    gate_on,
                                    egui::Slider::new(&mut gate_db, -80.0..=-10.0)
                                        .suffix(" dB")
                                        .step_by(1.0),
                                )
                                .changed()
                            {
                                self.send_cmd(&format!("GATE_DB {gate_db:.2}"));
                            }
                        });

                        ui.horizontal(|ui| {
                            let mut agc_on = self.snap.agc_on;
                            if toggle_row(ui, "AGC & Limiter", &mut agc_on) {
                                self.send_cmd(&format!("AGC_ON {}", u8::from(agc_on)));
                            }
                            ui.add_space(16.0);
                            let mut eq_on = self.snap.eq_on;
                            if toggle_row(ui, "3-Band EQ", &mut eq_on) {
                                self.send_cmd(&format!("EQ_ON {}", u8::from(eq_on)));
                            }
                        });

                        let current_preset = EqPreset::from_u8(self.snap.preset);
                        ui.add_enabled_ui(self.snap.eq_on, |ui| {
                            ui.add_space(6.0);
                            let mut picked_preset: Option<EqPreset> = None;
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
                                        picked_preset = Some(preset);
                                    }
                                }
                            });
                            if let Some(p) = picked_preset {
                                self.send_cmd(&format!("PRESET {}", p as u8));
                            }

                            let (mut low, mut mid, mut high) =
                                (self.snap.eq_low, self.snap.eq_mid, self.snap.eq_high);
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
                                self.send_cmd(&format!("EQ_BANDS {low:.2} {mid:.2} {high:.2}"));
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

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("v{CURRENT_VERSION}")).size(11.0).color(TEXT_MUTED));
                    let st = self.update_status.lock().map(|g| g.clone()).unwrap_or(UpdateStatus::Idle);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        match st {
                            UpdateStatus::Idle => {
                                if ui.small_button("Check for Update").clicked() {
                                    self.trigger_update_check();
                                }
                            }
                            UpdateStatus::Checking => {
                                ui.label(RichText::new("Checking...").size(11.0).color(ACCENT_AMBER));
                            }
                            UpdateStatus::UpToDate => {
                                ui.label(RichText::new("Up to date ✓").size(11.0).color(ACCENT_GREEN));
                                if ui.small_button("Recheck").clicked() {
                                    self.trigger_update_check();
                                }
                            }
                            UpdateStatus::Available { tag, url } => {
                                if ui.small_button(format!("Update {tag} ⬇")).clicked() {
                                    self.start_download_update(tag, url);
                                }
                            }
                            UpdateStatus::Downloading(tag) => {
                                ui.label(RichText::new(format!("Downloading {tag}...")).size(11.0).color(ACCENT_AMBER));
                            }
                            UpdateStatus::ReadyToRestart(staged) => {
                                if ui.small_button("Restart & Apply ↻").clicked()
                                    && updater::apply_update_and_restart(&staged).is_ok()
                                {
                                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                                }
                            }
                            UpdateStatus::Error(err) => {
                                ui.label(RichText::new(err).size(10.5).color(ACCENT_RED));
                                if ui.small_button("Retry").clicked() {
                                    self.trigger_update_check();
                                }
                            }
                        }
                    });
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

fn build_window_icon() -> egui::IconData {
    const SIZE: usize = 32;
    let mut rgba = vec![0_u8; SIZE * SIZE * 4];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let dx = x as f32 - 15.5;
            let dy = y as f32 - 15.5;
            let dist = (dx * dx + dy * dy).sqrt();
            let idx = (y * SIZE + x) * 4;
            if dist <= 14.5 {
                // Dark obsidian badge with emerald mic core
                let (r, g, b) = if dist <= 6.5 || dist >= 12.0 {
                    (16, 185, 129)
                } else {
                    (18, 22, 31)
                };
                rgba[idx] = r;
                rgba[idx + 1] = g;
                rgba[idx + 2] = b;
                rgba[idx + 3] = 255;
            }
        }
    }
    egui::IconData {
        rgba,
        width: SIZE as u32,
        height: SIZE as u32,
    }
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
