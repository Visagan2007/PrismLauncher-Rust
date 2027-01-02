use crate::ui::localization::tr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;

use eframe::egui::{
    self, Align, Color32, ColorImage, Context, FontFamily, FontId, Frame, Layout, Margin,
    RichText, TextureHandle, TextureOptions, Ui, vec2,
};
use qrcode::{Color as QrColor, EcLevel, QrCode};

use crate::auth::{Account, AccountState};
use crate::system::http::HttpConfig;
use crate::system::msa::{AuthFlowOutcome, MsaFlowAction, MsaProgress, execute_auth_flow};

use super::Event;

pub(super) const QR_IMAGE_PX: usize = 150;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum MsaLoginContext {
    SettingsAccounts,
    SetupWizard,
    ReauthAndLaunch,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum MsaLoginResult {
    Active,
    Cancelled,
    Succeeded(Box<Account>),
}

enum BrowserBranchStage {
    Preparing { status: String },
    UrlReady { url: String, copied_backup: bool },
    Completing { status: String },
    Failed { error: String },
}

enum DeviceBranchStage {
    Waiting { status: String },
    CodeReady {
        verification_uri: String,
        otc_url: String,
        user_code: String,
        qr_texture: Option<TextureHandle>,
        copied: bool,
    },
    Completing { status: String },
    Failed { error: String },
}

struct BrowserBranch {
    id: u64,
    active: bool,
    cancel: Arc<AtomicBool>,
    stage: BrowserBranchStage,
}

struct DeviceBranch {
    id: u64,
    active: bool,
    cancel: Arc<AtomicBool>,
    stage: DeviceBranchStage,
}

pub(super) struct MsaLoginDialog {
    pub(super) origin: MsaLoginContext,
    browser: BrowserBranch,
    open_sign_in: fn(&str) -> bool,
    device: DeviceBranch,
    user_cancelled: bool,
    resolved: Option<MsaLoginResult>,
}

impl Drop for MsaLoginDialog {
    fn drop(&mut self) {
        self.browser.cancel.store(true, Ordering::Relaxed);
        self.device.cancel.store(true, Ordering::Relaxed);
    }
}

impl MsaLoginDialog {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn start(
        ctx: &Context,
        root: &Path,
        http: HttpConfig,
        client_id: String,
        origin: MsaLoginContext,
        tx: &mpsc::Sender<Event>,
        mut next_req_id: impl FnMut() -> u64,
    ) -> Self {
        let browser_id = next_req_id();
        let device_id = next_req_id();
        let browser_cancel = Arc::new(AtomicBool::new(false));
        let device_cancel = Arc::new(AtomicBool::new(false));

        spawn_auth_branch(
            browser_id,
            MsaFlowAction::LoginBrowser,
            root.to_path_buf(),
            http.clone(),
            client_id.clone(),
            browser_cancel.clone(),
            tx.clone(),
            ctx.clone(),
        );
        spawn_auth_branch(
            device_id,
            MsaFlowAction::LoginDeviceCode,
            root.to_path_buf(),
            http,
            client_id,
            device_cancel.clone(),
            tx.clone(),
            ctx.clone(),
        );

        Self::new_detached(origin, browser_id, device_id, browser_cancel, device_cancel)
    }

    pub(super) fn new_detached(
        origin: MsaLoginContext,
        browser_id: u64,
        device_id: u64,
        browser_cancel: Arc<AtomicBool>,
        device_cancel: Arc<AtomicBool>,
    ) -> Self {
        Self {
            origin,
            open_sign_in: |url| webbrowser::open(url).is_ok(),
            browser: BrowserBranch {
                id: browser_id,
                active: true,
                cancel: browser_cancel,
                stage: BrowserBranchStage::Preparing {
                    status: "Please wait...".into(),
                },
            },
            device: DeviceBranch {
                id: device_id,
                active: true,
                cancel: device_cancel,
                stage: DeviceBranchStage::Waiting {
                    status: "Please wait...".into(),
                },
            },
            user_cancelled: false,
            resolved: None,
        }
    }

    pub(super) fn on_progress(&mut self, ctx: &Context, branch_id: u64, progress: MsaProgress) {
        if self.user_cancelled || self.resolved.is_some() {
            return;
        }
        if branch_id == self.browser.id {
            match progress {
                MsaProgress::BrowserUrlReady(url) => {
                    self.browser.stage = BrowserBranchStage::UrlReady {
                        url,
                        copied_backup: false,
                    };
                }
                MsaProgress::Status(status) => match &mut self.browser.stage {
                    BrowserBranchStage::Preparing { status: current } => *current = status,
                    BrowserBranchStage::UrlReady { .. } => {
                        self.browser.stage = BrowserBranchStage::Completing { status };
                    }
                    BrowserBranchStage::Completing { status: current } => *current = status,
                    BrowserBranchStage::Failed { .. } => {}
                },
                MsaProgress::DeviceCodeReady { .. } => {}
            }
        } else if branch_id == self.device.id {
            match progress {
                MsaProgress::DeviceCodeReady {
                    verification_uri,
                    user_code,
                    ..
                } => {
                    let otc_url = device_code_qr_url(&verification_uri, &user_code);
                    let qr_texture = build_qr_color_image(&otc_url, QR_IMAGE_PX).map(|image| {
                        ctx.load_texture(
                            format!("msa-login-qr-{branch_id}"),
                            image,
                            TextureOptions::NEAREST,
                        )
                    });
                    self.device.stage = DeviceBranchStage::CodeReady {
                        verification_uri,
                        otc_url,
                        user_code,
                        qr_texture,
                        copied: false,
                    };
                }
                MsaProgress::Status(status) => match &mut self.device.stage {
                    DeviceBranchStage::Waiting { status: current } => *current = status,
                    DeviceBranchStage::CodeReady { .. } => {
                        self.device.stage = DeviceBranchStage::Completing { status };
                    }
                    DeviceBranchStage::Completing { status: current } => *current = status,
                    DeviceBranchStage::Failed { .. } => {}
                },
                MsaProgress::BrowserUrlReady(_) => {}
            }
        }
    }

    pub(super) fn on_finished(&mut self, branch_id: u64, outcome: AuthFlowOutcome) {
        let is_browser = if branch_id == self.browser.id {
            self.browser.active = false;
            true
        } else if branch_id == self.device.id {
            self.device.active = false;
            false
        } else {
            return;
        };

        if self.user_cancelled || self.resolved.is_some() {
            return;
        }

        if outcome.state == AccountState::Online {
            let other_cancel = if is_browser {
                &self.device.cancel
            } else {
                &self.browser.cancel
            };
            other_cancel.store(true, Ordering::Relaxed);
            self.resolved = Some(MsaLoginResult::Succeeded(Box::new(outcome.account)));
            return;
        }

        let error = outcome
            .error
            .unwrap_or_else(|| format!("Authentication failed ({}).", outcome.state.label()));
        if is_browser {
            self.browser.stage = BrowserBranchStage::Failed { error };
        } else {
            self.device.stage = DeviceBranchStage::Failed { error };
        }
    }

    pub(super) fn cancel(&mut self) {
        self.user_cancelled = true;
        self.browser.cancel.store(true, Ordering::Relaxed);
        self.device.cancel.store(true, Ordering::Relaxed);
        self.browser.active = false;
        self.device.active = false;
        if self.resolved.is_none() {
            self.resolved = Some(MsaLoginResult::Cancelled);
        }
    }

    #[cfg(test)]
    pub(super) fn show(&mut self, _ctx: &Context, ui: &mut Ui) -> MsaLoginResult {
        if let Some(result) = &self.resolved {
            return result.clone();
        }

        self.show_body(ui);
        ui.add_space(8.0);
        self.show_footer(ui);

        self.resolved.clone().unwrap_or(MsaLoginResult::Active)
    }

    pub(super) fn show_body(&mut self, ui: &mut Ui) {
        if self.resolved.is_some() {
            return;
        }
        self.render_browser_card(ui);
        render_or_divider(ui);
        self.render_device_card(ui);
    }

    pub(super) fn show_footer(&mut self, ui: &mut Ui) -> MsaLoginResult {
        if let Some(result) = &self.resolved {
            return result.clone();
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add(egui::Button::new(tr("Cancel")).min_size(vec2(78.0, 26.0)))
                .clicked()
            {
                self.cancel();
            }
        });
        self.resolved.clone().unwrap_or(MsaLoginResult::Active)
    }

    fn render_browser_card(&mut self, ui: &mut Ui) {
        Frame::group(ui.style())
            .inner_margin(Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_min_height(74.0);
                match &mut self.browser.stage {
                    BrowserBranchStage::Preparing { status }
                    | BrowserBranchStage::Completing { status } => {
                        ui.allocate_ui_with_layout(
                            vec2(ui.available_width(), 74.0),
                            Layout::centered_and_justified(egui::Direction::TopDown),
                            |ui| {
                                render_centered_spinner_status(ui, status.as_str());
                            },
                        );
                    }
                    BrowserBranchStage::UrlReady { url, copied_backup } => {
                        ui.vertical_centered(|ui| {
                            ui.add_space(4.0);
                            let accent = ui.visuals().selection.bg_fill;
                            let fg = contrast_text_on(accent);
                            let btn = egui::Button::new(
                                RichText::new(tr("Sign in with Microsoft"))
                                    .size(14.0)
                                    .strong()
                                    .color(fg),
                            )
                            .fill(accent)
                            .min_size(vec2(250.0, 40.0));
                            if ui.add(btn).clicked() {
                                *copied_backup = !(self.open_sign_in)(url);
                                if *copied_backup {
                                    ui.ctx().copy_text(url.clone());
                                }
                            }
                            ui.add_space(4.0);
                            if *copied_backup {
                                ui.label(
                                    RichText::new(tr("Copied")).small().weak(),
                                );
                            }
                        });
                    }
                    BrowserBranchStage::Failed { error } => {
                        ui.vertical_centered(|ui| {
                            ui.add_space(16.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(error.as_str())
                                        .color(ui.visuals().error_fg_color),
                                )
                                .wrap(),
                            );
                        });
                    }
                }
            });
    }

    fn render_device_card(&mut self, ui: &mut Ui) {
        Frame::group(ui.style())
            .inner_margin(Margin::symmetric(14, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_min_height(240.0);
                match &mut self.device.stage {
                    DeviceBranchStage::Waiting { status }
                    | DeviceBranchStage::Completing { status } => {
                        ui.allocate_ui_with_layout(
                            vec2(ui.available_width(), 240.0),
                            Layout::centered_and_justified(egui::Direction::TopDown),
                            |ui| {
                                render_centered_spinner_status(ui, status.as_str());
                            },
                        );
                    }
                    DeviceBranchStage::CodeReady {
                        verification_uri,
                        otc_url,
                        user_code,
                        qr_texture,
                        copied,
                    } => {
                        ui.vertical_centered(|ui| {
                            if let Some(tex) = qr_texture {
                                let qr_size = vec2(QR_IMAGE_PX as f32, QR_IMAGE_PX as f32);
                                let qr_resp = ui.add(egui::Image::from_texture((tex.id(), qr_size)));
                                ui.painter().rect_stroke(
                                    qr_resp.rect,
                                    2.0,
                                    ui.visuals().widgets.noninteractive.bg_stroke,
                                    egui::StrokeKind::Outside,
                                );
                                ui.add_space(6.0);
                            }

                            render_centered_code_row(ui, user_code, copied);
                            ui.add_space(6.0);

                            let max_w = (ui.available_width() - 8.0).max(160.0);
                            let mut job = egui::text::LayoutJob::default();
                            job.wrap.max_width = max_w;
                            job.halign = Align::Center;
                            let normal_fmt = egui::TextFormat {
                                font_id: FontId::proportional(12.5),
                                color: ui.visuals().text_color(),
                                ..Default::default()
                            };
                            let link_fmt = egui::TextFormat {
                                font_id: FontId::proportional(12.5),
                                color: ui.visuals().hyperlink_color,
                                underline: egui::Stroke::new(1.0_f32, ui.visuals().hyperlink_color),
                                ..Default::default()
                            };
                            job.append("Open ", 0.0, normal_fmt.clone());
                            job.append(verification_uri.as_str(), 0.0, link_fmt);
                            job.append(
                                " or scan the QR and enter the above code if needed.",
                                0.0,
                                normal_fmt,
                            );
                            let msg_resp = ui
                                .add(egui::Label::new(job).sense(egui::Sense::click()))
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text(otc_url.as_str());
                            if msg_resp.clicked() {
                                ui.ctx().open_url(egui::OpenUrl::new_tab(otc_url.clone()));
                            }
                        });
                    }
                    DeviceBranchStage::Failed { error } => {
                        ui.vertical_centered(|ui| {
                            ui.add_space(84.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(error.as_str())
                                        .color(ui.visuals().error_fg_color),
                                )
                                .wrap(),
                            );
                        });
                    }
                }
            });
    }
}

fn render_centered_spinner_status(ui: &mut Ui, status: &str) {
    let text_galley = ui.painter().layout_no_wrap(
        status.to_owned(),
        FontId::proportional(13.0),
        ui.visuals().text_color(),
    );
    let spinner_sz = ui.spacing().interact_size.y;
    let total_w = (spinner_sz + ui.spacing().item_spacing.x + text_galley.size().x)
        .min(ui.available_width());
    ui.vertical_centered(|ui| {
        ui.allocate_ui_with_layout(
            vec2(total_w, spinner_sz.max(22.0)),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spinner();
                ui.label(status);
            },
        );
    });
}

fn render_centered_code_row(ui: &mut Ui, user_code: &str, copied: &mut bool) {
    let code_font = FontId::new(28.0, FontFamily::Monospace);
    let code_color = ui.visuals().strong_text_color();
    let code_galley = ui
        .painter()
        .layout_no_wrap(user_code.to_owned(), code_font.clone(), code_color);
    let copy_galley = ui.painter().layout_no_wrap(
        tr("Copy code to clipboard").to_string(),
        FontId::proportional(12.5),
        ui.visuals().text_color(),
    );
    let spacing = 10.0;
    let copy_btn_w = copy_galley.size().x + ui.spacing().button_padding.x * 2.0 + 4.0;
    let copied_badge_w = if *copied {
        let badge = ui.painter().layout_no_wrap(
            "Copied".to_owned(),
            FontId::proportional(11.0),
            ui.visuals().weak_text_color(),
        );
        spacing * 0.6 + badge.size().x
    } else {
        0.0
    };
    let row_w = (code_galley.size().x + spacing + copy_btn_w + copied_badge_w)
        .min(ui.available_width());
    let row_h = code_galley.size().y.max(28.0);
    ui.allocate_ui_with_layout(vec2(row_w, row_h), Layout::left_to_right(Align::Center), |ui| {
        ui.label(
            RichText::new(user_code)
                .font(code_font)
                .color(code_color)
                .strong(),
        );
        ui.add_space(4.0);
        if ui.button(tr("Copy code to clipboard")).clicked() {
            ui.ctx().copy_text(user_code.to_owned());
            *copied = true;
        }
        if *copied {
            ui.label(RichText::new(tr("Copied")).small().weak());
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn spawn_auth_branch(
    branch_id: u64,
    action: MsaFlowAction,
    root: std::path::PathBuf,
    http: HttpConfig,
    client_id: String,
    cancelled: Arc<AtomicBool>,
    tx: mpsc::Sender<Event>,
    ctx: Context,
) {
    thread::spawn(move || {
        let tx_progress = tx.clone();
        let ctx_progress = ctx.clone();
        let outcome = execute_auth_flow(&root, &http, &client_id, action, &cancelled, |progress| {
            let _ = tx_progress.send(Event::MsaLoginProgress {
                branch_id,
                progress,
            });
            ctx_progress.request_repaint();
        });
        let _ = tx.send(Event::MsaLoginFinished { branch_id, outcome });
        ctx.request_repaint();
    });
}

fn render_or_divider(ui: &mut Ui) {
    ui.add_space(4.0);
    let avail_w = ui.available_width().max(64.0);
    let (rect, _) = ui.allocate_exact_size(vec2(avail_w, 22.0), egui::Sense::hover());
    let color = ui.visuals().weak_text_color();
    let galley = ui
        .painter()
        .layout_no_wrap("Or".to_owned(), FontId::proportional(14.5), color);
    let text_pos = egui::pos2(
        rect.center().x - galley.size().x * 0.5,
        rect.center().y - galley.size().y * 0.5,
    );
    let gap = 10.0;
    let line_y = rect.center().y;
    let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
    let left_end = (text_pos.x - gap).max(rect.left());
    let right_start = (text_pos.x + galley.size().x + gap).min(rect.right());
    if left_end > rect.left() {
        ui.painter().hline(rect.left()..=left_end, line_y, stroke);
    }
    if rect.right() > right_start {
        ui.painter().hline(right_start..=rect.right(), line_y, stroke);
    }
    ui.painter().galley(text_pos, galley, color);
    ui.add_space(4.0);
}

fn contrast_text_on(bg: Color32) -> Color32 {
    let luma = (bg.r() as u32) * 299 + (bg.g() as u32) * 587 + (bg.b() as u32) * 114;
    if luma > 150_000 {
        Color32::BLACK
    } else {
        Color32::WHITE
    }
}

pub(super) fn device_code_qr_url(verification_uri: &str, user_code: &str) -> String {
    let trimmed = verification_uri.trim();
    if trimmed.contains("microsoft.com/link") && !trimmed.contains("otc=") {
        let sep = if trimmed.contains('?') { '&' } else { '?' };
        format!("{trimmed}{sep}otc={user_code}")
    } else {
        trimmed.to_owned()
    }
}

pub(super) fn build_qr_color_image(url: &str, canvas_px: usize) -> Option<ColorImage> {
    if url.is_empty() || canvas_px == 0 {
        return None;
    }
    let code = QrCode::with_error_correction_level(url.as_bytes(), EcLevel::M).ok()?;
    let modules = code.width();
    if modules == 0 {
        return None;
    }
    let colors = code.to_colors();
    let target_inner = ((canvas_px * 4) / 5).max(1);
    let mut img = ColorImage::new([canvas_px, canvas_px], Color32::WHITE);
    if target_inner >= modules {
        let cell = (target_inner / modules).max(1);
        let draw_span = cell * modules;
        let offset = canvas_px.saturating_sub(draw_span) / 2;
        for y in 0..modules {
            for x in 0..modules {
                if colors[y * modules + x] == QrColor::Dark {
                    let px0 = offset + x * cell;
                    let py0 = offset + y * cell;
                    for dy in 0..cell {
                        for dx in 0..cell {
                            let px = px0 + dx;
                            let py = py0 + dy;
                            if px < canvas_px && py < canvas_px {
                                img.pixels[py * canvas_px + px] = Color32::BLACK;
                            }
                        }
                    }
                }
            }
        }
    } else {
        let draw_span = canvas_px.min(modules);
        let offset = (canvas_px - draw_span) / 2;
        for py in 0..draw_span {
            let my = (py * modules) / draw_span;
            for px in 0..draw_span {
                let mx = (px * modules) / draw_span;
                if colors[my * modules + mx] == QrColor::Dark {
                    img.pixels[(offset + py) * canvas_px + (offset + px)] = Color32::BLACK;
                }
            }
        }
    }
    Some(img)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    use crate::auth::{AccountState, AccountType};
    use eframe::egui::{Pos2, RawInput, Rect, vec2};

    fn run_frame(
        ctx: &Context,
        dialog: &mut MsaLoginDialog,
        events: Vec<egui::Event>,
    ) -> (MsaLoginResult, egui::FullOutput) {
        let mut res = MsaLoginResult::Active;
        let out = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(460.0, 480.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(
                        Frame::central_panel(&ctx.style())
                            .fill(ctx.style().visuals.window_fill)
                            .inner_margin(Margin::same(16)),
                    )
                    .show(ctx, |ui| {
                        res = dialog.show(ctx, ui);
                    });
            },
        );
        (res, out)
    }

    fn collect_texts(output: &egui::FullOutput) -> Vec<(String, Rect)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(String, Rect)>) {
            match shape {
                egui::Shape::Text(t) => {
                    out.push((t.galley.text().to_owned(), t.visual_bounding_rect()));
                }
                egui::Shape::Vec(items) => {
                    for s in items {
                        walk(s, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for c in &output.shapes {
            walk(&c.shape, &mut out);
        }
        out
    }

    fn click_button(
        ctx: &Context,
        dialog: &mut MsaLoginDialog,
        label: &str,
    ) -> (MsaLoginResult, egui::FullOutput) {
        let (_, out) = run_frame(ctx, dialog, vec![]);
        let texts = collect_texts(&out);
        let rect = texts
            .iter()
            .find(|(t, _)| t == label)
            .map(|(_, r)| *r)
            .unwrap_or_else(|| panic!("Missing button {label:?} in {:?}", texts));
        let pos = rect.center();
        let make = |pressed| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        let _ = run_frame(ctx, dialog, make(true));
        run_frame(ctx, dialog, make(false))
    }

    fn textured_rects(output: &egui::FullOutput, tex_id: egui::TextureId) -> Vec<Rect> {
        fn walk(shape: &egui::Shape, tex_id: egui::TextureId, out: &mut Vec<Rect>) {
            match shape {
                egui::Shape::Rect(r)
                    if r.brush.as_ref().is_some_and(|b| b.fill_texture_id == tex_id) =>
                {
                    out.push(r.rect);
                }
                egui::Shape::Mesh(m) if m.texture_id == tex_id => {
                    out.push(m.calc_bounds());
                }
                egui::Shape::Vec(items) => {
                    for s in items {
                        walk(s, tex_id, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for c in &output.shapes {
            walk(&c.shape, tex_id, &mut out);
        }
        out
    }

    #[test]
    fn msa_login_dialog_renders_qr_code_and_browser_button_with_upstream_labels() {
        let ctx = Context::default();
        let b_cancel = Arc::new(AtomicBool::new(false));
        let d_cancel = Arc::new(AtomicBool::new(false));
        let mut dialog = MsaLoginDialog::new_detached(
            MsaLoginContext::SettingsAccounts,
            1,
            2,
            b_cancel,
            d_cancel,
        );

        let qr_img = build_qr_color_image("https://www.microsoft.com/link?otc=ABCD-EFGH", QR_IMAGE_PX)
            .expect("QR color image must be built");
        assert_eq!(qr_img.size, [150, 150]);
        assert_eq!(qr_img.pixels[0], Color32::WHITE);
        assert!(qr_img.pixels.contains(&Color32::BLACK));

        dialog.on_progress(
            &ctx,
            1,
            MsaProgress::BrowserUrlReady(
                "https://login.microsoftonline.com/common/oauth2/v2.0/authorize?client_id=abc"
                    .into(),
            ),
        );
        dialog.on_progress(
            &ctx,
            2,
            MsaProgress::DeviceCodeReady {
                verification_uri: "https://www.microsoft.com/link".into(),
                user_code: "ABCD-EFGH".into(),
                expires_in: 900,
            },
        );

        let (res, out) = run_frame(&ctx, &mut dialog, vec![]);
        assert_eq!(res, MsaLoginResult::Active);
        let texts = collect_texts(&out);
        for expected in [
            "Sign in with Microsoft",
            "Or",
            "ABCD-EFGH",
            "https://www.microsoft.com/link",
            "Copy code to clipboard",
            "Open https://www.microsoft.com/link or scan the QR and enter the above code if needed.",
            "Cancel",
        ] {
            let found = texts
                .iter()
                .find(|(t, _)| t == expected || t.contains(expected))
                .unwrap_or_else(|| panic!("Expected text {expected:?} in {texts:?}"));
            assert!(
                found.1.bottom() <= 480.0 && found.1.right() <= 460.0,
                "Expected {expected:?} inside 460x480 viewport, got {:?}",
                found.1
            );
        }

        // Verify horizontal centering of "Or", code + Copy, and QR above code.
        let or_rect = texts.iter().find(|(t, _)| t == "Or").unwrap().1;
        let code_rect = texts.iter().find(|(t, _)| t == "ABCD-EFGH").unwrap().1;
        let copy_rect = texts.iter().find(|(t, _)| t == "Copy code to clipboard").unwrap().1;
        assert!(
            (or_rect.center().x - 230.0).abs() < 4.0,
            "Expected Or divider centered around 230px, got {:?}",
            or_rect
        );
        let code_row_center_x = (code_rect.left() + copy_rect.right()) * 0.5;
        assert!(
            (code_row_center_x - 230.0).abs() < 24.0,
            "Expected code + Copy row horizontally centered, got center_x={code_row_center_x}"
        );

        let qr_tex_id = out
            .textures_delta
            .set
            .iter()
            .find(|(_, d)| d.image.size() == [150, 150])
            .map(|(id, _)| *id)
            .expect("Expected 150x150 QR texture uploaded");
        let qr_rects = textured_rects(&out, qr_tex_id);
        assert!(
            !qr_rects.is_empty(),
            "Expected QR texture painted in dialog"
        );
        assert!(
            qr_rects[0].bottom() <= code_rect.top(),
            "Expected QR image above device code (qr={:?}, code={:?})",
            qr_rects[0],
            code_rect
        );

        dialog.open_sign_in = |url| {
            assert!(url.starts_with("https://login.microsoftonline.com/"));
            true
        };
        let (_, browser) = click_button(&ctx, &mut dialog, "Sign in with Microsoft");
        assert!(!browser.platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(_))));
        dialog.open_sign_in = |_| false;
        let (_, fallback) = click_button(&ctx, &mut dialog, "Sign in with Microsoft");
        assert!(fallback.platform_output.commands.iter().any(|c| matches!(c,
            egui::OutputCommand::CopyText(link) if link.starts_with("https://login.microsoftonline.com/"))));
        for code in ["ABCD-EFGH", "JKLM-NPQR"] {
            dialog.on_progress(
                &ctx,
                2,
                MsaProgress::DeviceCodeReady {
                    verification_uri: "https://www.microsoft.com/link".into(),
                    user_code: code.into(),
                    expires_in: 900,
                },
            );
            let (result, output) = click_button(&ctx, &mut dialog, "Copy code to clipboard");
            assert_eq!(result, MsaLoginResult::Active);
            assert!(output.platform_output.commands.iter().any(|command| {
                matches!(command, egui::OutputCommand::CopyText(value) if value == code)
            }));
        }
    }

    #[test]
    fn msa_login_dialog_survives_single_branch_failure_and_closes_when_both_fail() {
        let ctx = Context::default();
        let b_cancel = Arc::new(AtomicBool::new(false));
        let d_cancel = Arc::new(AtomicBool::new(false));
        let mut dialog = MsaLoginDialog::new_detached(
            MsaLoginContext::SetupWizard,
            10,
            20,
            b_cancel,
            d_cancel.clone(),
        );
        dialog.on_progress(
            &ctx,
            20,
            MsaProgress::DeviceCodeReady {
                verification_uri: "https://www.microsoft.com/link".into(),
                user_code: "WXYZ-1234".into(),
                expires_in: 900,
            },
        );
        dialog.on_finished(
            10,
            AuthFlowOutcome {
                account: Account::default(),
                state: AccountState::Errored,
                error: Some("Browser listener failed to bind".into()),
                network_error: false,
                server_unavailable: false,
            },
        );

        let (res, out) = run_frame(&ctx, &mut dialog, vec![]);
        assert_eq!(res, MsaLoginResult::Active);
        assert!(
            !d_cancel.load(Ordering::Relaxed),
            "Single branch failure must leave device code branch active"
        );
        let texts: Vec<String> = collect_texts(&out).into_iter().map(|(t, _)| t).collect();
        assert!(texts.iter().any(|t| t.contains("Browser listener failed to bind")));
        assert!(texts.iter().any(|t| t.contains("WXYZ-1234")));

        let abort_d_cancel = Arc::new(AtomicBool::new(false));
        let mut abort_dialog = MsaLoginDialog::new_detached(
            MsaLoginContext::SettingsAccounts,
            30,
            40,
            Arc::new(AtomicBool::new(false)),
            abort_d_cancel.clone(),
        );
        abort_dialog.on_finished(
            30,
            AuthFlowOutcome {
                account: Account::default(),
                state: AccountState::Errored,
                error: Some("Browser failed".into()),
                network_error: false,
                server_unavailable: false,
            },
        );
        abort_dialog.cancel();
        assert!(abort_d_cancel.load(Ordering::Relaxed));

        dialog.on_finished(
            20,
            AuthFlowOutcome {
                account: Account::default(),
                state: AccountState::Offline,
                error: Some("Device code endpoint unreachable".into()),
                network_error: true,
                server_unavailable: false,
            },
        );
        let (res, out) = run_frame(&ctx, &mut dialog, vec![]);
        assert_eq!(res, MsaLoginResult::Active);
        let texts: Vec<String> = collect_texts(&out).into_iter().map(|(t, _)| t).collect();
        assert!(texts.iter().any(|t| t.contains("Device code endpoint unreachable")));
        let (click_res, _) = click_button(&ctx, &mut dialog, "Cancel");
        assert_eq!(click_res, MsaLoginResult::Cancelled);
    }

    #[test]
    fn msa_login_dialog_wins_on_first_branch_success() {
        let ctx = Context::default();
        let b_cancel = Arc::new(AtomicBool::new(false));
        let d_cancel = Arc::new(AtomicBool::new(false));
        let mut dialog = MsaLoginDialog::new_detached(
            MsaLoginContext::SettingsAccounts,
            100,
            200,
            b_cancel.clone(),
            d_cancel.clone(),
        );
        let won_account = Account {
            id: "msa_123".into(),
            account_type: AccountType::Msa,
            uuid: "0123456789abcdef0123456789abcdef".into(),
            username: "Steve".into(),
            ..Default::default()
        };

        dialog.on_finished(
            100,
            AuthFlowOutcome {
                account: won_account.clone(),
                state: AccountState::Online,
                error: None,
                network_error: false,
                server_unavailable: false,
            },
        );
        assert!(!b_cancel.load(Ordering::Relaxed));
        assert!(
            d_cancel.load(Ordering::Relaxed),
            "Winning branch must cancel the competing branch"
        );
        let (res, _) = run_frame(&ctx, &mut dialog, vec![]);
        assert_eq!(res, MsaLoginResult::Succeeded(Box::new(won_account)));
    }
}
