use crate::ui::localization::{number, tr, tr_args};
use super::*;
use crate::system::progress::{
    RetryDecision, RetryDialogState, TaskProgress, TaskSnapshot, TaskStepSnapshot, TaskStepState,
};

use super::message_box::{MessageBoxIcon, message_viewport_title, paint_status_icon};
use super::theme::{ResolvedTheme, ThemeColorScheme};
use super::widgets::{
    DialogButtonGroup, dialog_escape, platform_button_order, prism_progress_bar,
};

const PROGRESS_MODAL_ID: &str = "progress-dialog";
const RETRY_MODAL_ID: &str = "network-job-failed-dialog";
pub(super) const PROGRESS_WIDTH: f32 = 480.0;
const CONTENT_MARGIN: Margin = Margin::symmetric(12, 10);
const ROW_SPACING: f32 = 6.0;
const CONTROL_HEIGHT: f32 = 24.0;
const STEP_PANEL_MIN_HEIGHT: f32 = 100.0;

pub(in crate::ui) struct ProgressDialogUiState {
    pub(in crate::ui) progress: Arc<TaskProgress>,
    pub(in crate::ui) abort_button_id: Option<Id>,
    pub(in crate::ui) retry_selection: BTreeSet<usize>,
    pub(in crate::ui) retry_anchor: Option<usize>,
    retry_prompt_id: Option<u64>,
    pub(in crate::ui) modal_size: Option<Vec2>,
    last_base_height: Option<f32>,
    native_theme: Option<egui::SystemTheme>,
    pub(in crate::ui) last_retry_prompt: bool,
    pub(in crate::ui) pre_retry_viewport_height: Option<f32>,
}

impl ProgressDialogUiState {
    pub(in crate::ui) fn new(progress: Arc<TaskProgress>) -> Self {
        Self {
            progress,
            abort_button_id: None,
            retry_selection: BTreeSet::new(),
            retry_anchor: None,
            retry_prompt_id: None,
            modal_size: None,
            last_base_height: None,
            native_theme: None,
            last_retry_prompt: false,
            pre_retry_viewport_height: None,
        }
    }
}

pub(in crate::ui) fn show_progress_dialog(
    ctx: &Context,
    state: &mut ProgressDialogUiState,
    detach_dialogs: bool,
    allow_error_host: bool,
    app_icon: Option<Arc<egui::IconData>>,
    mut render_error_in_viewport: impl FnMut(&Context),
) {
    let snap = state.progress.ui_snapshot();
    if snap.retry_prompt.is_none() {
        state.retry_selection.clear();
        state.retry_anchor = None;
        state.retry_prompt_id = None;
    }
    if !snap.finished {
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    let has_retry = snap.retry_prompt.is_some();

    if detach_dialogs {
        let vp_id = egui::ViewportId::from_hash_of(PROGRESS_MODAL_ID);
        let width = ctx.input(|input| {
            input.raw.viewports.get(&vp_id).and_then(|info| info.inner_rect)
                .map_or(PROGRESS_WIDTH, |rect| rect.width().max(PROGRESS_WIDTH))
        });
        let base_min_h = minimum_progress_height(ctx, &snap, width);
        let detached_min_h = if has_retry { base_min_h.max(380.0) } else { base_min_h };
        let raw_title = if snap.title.trim().is_empty() {
            "Please wait..."
        } else {
            &snap.title
        };
        let title = message_viewport_title(raw_title);
        let mut builder = egui::ViewportBuilder::default()
            .with_title(&title)
            .with_min_inner_size([PROGRESS_WIDTH, detached_min_h])
            .with_minimize_button(false)
            .with_maximize_button(false)
            .with_resizable(true);
        if state.last_base_height.is_none() {
            let size = vec2(PROGRESS_WIDTH, detached_min_h);
            builder = builder.with_inner_size(size);
            if let Some(parent) = ctx.input(|i| i.viewport().outer_rect) {
                builder = builder.with_position(parent.center() - size * 0.5);
            }
        }
        if let Some(icon) = app_icon {
            builder = builder.with_icon(icon);
        }

        ctx.show_viewport_immediate(vp_id, builder, |vp_ctx, class| {
            if !snap.finished {
                vp_ctx.request_repaint_after(Duration::from_millis(100));
            }
            let close_requested = vp_ctx.input(|i| i.viewport().close_requested());
            if close_requested && !snap.finished {
                vp_ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            }

            let current = vp_ctx.input(|i| {
                i.viewport()
                    .inner_rect
                    .map(|r| r.size())
                    .unwrap_or_else(|| i.screen_rect().size())
            });
            resize_progress_viewport(vp_ctx, state, current, base_min_h, detached_min_h, has_retry);

            let theme = ResolvedTheme::from_ctx(vp_ctx);
            let native = class == egui::ViewportClass::Immediate;
            if native {
                let scheme = match theme.color_scheme {
                    ThemeColorScheme::Dark => egui::SystemTheme::Dark,
                    ThemeColorScheme::Light => egui::SystemTheme::Light,
                };
                if state.native_theme.replace(scheme) != Some(scheme) {
                    vp_ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(scheme));
                }
            }
            let retry_layer = egui::Modal::default_area(Id::new(RETRY_MODAL_ID)).layer();
            let has_foreign_modal = vp_ctx.memory(|m| {
                m.top_modal_layer()
                    .is_some_and(|layer| layer != retry_layer)
            });
            let panel_disabled = snap.retry_prompt.is_some() || has_foreign_modal;

            egui::CentralPanel::default()
                .frame(
                    egui::Frame::central_panel(&vp_ctx.style())
                        .fill(progress_window_fill(&theme))
                        .inner_margin(CONTENT_MARGIN),
                )
                .show(vp_ctx, |ui| {
                    if panel_disabled {
                        ui.disable();
                    }
                    show_progress_contents_inner(ui, vp_ctx, state, &snap, true, false, StatusHeight::AtLeast(15.0));
                    if native && !panel_disabled {
                        let corner = vp_ctx.screen_rect().max;
                        let grip = egui::Rect::from_min_max(corner - vec2(12.0, 12.0), corner);
                        let painter = vp_ctx.layer_painter(ui.layer_id());
                        paint_size_grip(&painter, grip, theme.muted_text_color());
                        let response = ui.interact(grip, Id::new("progress-native-grip"), Sense::drag())
                            .on_hover_and_drag_cursor(egui::CursorIcon::ResizeNwSe);
                        if response.drag_started_by(egui::PointerButton::Primary) {
                            vp_ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(
                                egui::ResizeDirection::SouthEast,
                            ));
                        }
                    }
                });

            if let Some(ref prompt) = snap.retry_prompt {
                show_network_job_failed_modal(vp_ctx, state, prompt);
            }
            if allow_error_host {
                render_error_in_viewport(vp_ctx);
            }

            if !close_requested
                && !panel_disabled
                && snap.retry_prompt.is_none()
                && snap.show_abort
                && snap.can_abort
                && !snap.cancelled
                && !vp_ctx.memory(|m| {
                    m.any_popup_open()
                        || m.top_modal_layer()
                            .is_some_and(|layer| layer != retry_layer)
                })
                && vp_ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            {
                state.progress.abort();
            }
        });
    } else {
        state.native_theme = None;
        let screen = ctx.screen_rect();
        let max_w = (screen.width() - 56.0).max(320.0);
        let max_h = (screen.height() - 56.0).max(160.0);
        let min_w = PROGRESS_WIDTH.min(max_w);
        let width = state.modal_size.map_or(min_w, |size| size.x.clamp(min_w, max_w));
        let min_h = minimum_progress_height(ctx, &snap, width).min(max_h);
        let mut modal_size = state.modal_size.unwrap_or(vec2(width, min_h));
        if state.last_base_height.is_some_and(|prev| (modal_size.y - prev).abs() < 1.0) {
            modal_size.y = min_h;
        }
        modal_size.x = width;
        modal_size.y = modal_size.y.clamp(min_h, max_h);
        state.last_base_height = Some(min_h);
        state.modal_size = Some(modal_size);

        let theme = ResolvedTheme::from_ctx(ctx);
        let backdrop = if theme.color_scheme == ThemeColorScheme::Dark {
            Color32::from_black_alpha(180)
        } else {
            Color32::from_black_alpha(110)
        };
        let progress_modal_id = Id::new(PROGRESS_MODAL_ID);
        let progress_area = egui::Modal::default_area(progress_modal_id).constrain(true);
        let progress_layer = progress_area.layer();
        let retry_layer = egui::Modal::default_area(Id::new(RETRY_MODAL_ID)).layer();
        let obscured = ctx.memory(|m| {
            m.top_modal_layer()
                .is_some_and(|layer| layer != progress_layer && layer != retry_layer)
        });
        let disabled = snap.retry_prompt.is_some() || obscured;

        let modal = egui::Modal::new(progress_modal_id)
            .area(progress_area)
            .backdrop_color(backdrop)
            .frame(
                Frame::new()
                    .fill(progress_window_fill(&theme))
                    .stroke(Stroke::new(1.0_f32, theme.border_color()))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::ZERO),
            )
            .show(ctx, |ui| {
                if disabled {
                    ui.disable();
                }
                ui.set_width(modal_size.x);
                ui.set_max_width(modal_size.x);
                ui.set_min_height(modal_size.y);
                if snap.is_multi_step {
                    ui.set_height(modal_size.y);
                }

                let inner_resp = Frame::new()
                    .inner_margin(CONTENT_MARGIN)
                    .show(ui, |ui| {
                        ui.set_width(modal_size.x - CONTENT_MARGIN.sum().x);
                        ui.set_min_height(modal_size.y - CONTENT_MARGIN.sum().y);
                        show_progress_contents_inner(ui, ctx, state, &snap, true, false, StatusHeight::AtLeast(15.0));
                    });

                let full_rect = inner_resp.response.rect;
                let grip_rect =
                    egui::Rect::from_min_max(full_rect.max - vec2(12.0, 12.0), full_rect.max);
                paint_size_grip(ui.painter(), grip_rect, theme.muted_text_color());
                if !disabled {
                    let grip_resp = ui
                        .interact(
                            grip_rect,
                            Id::new("progress-dialog-size-grip"),
                            Sense::drag(),
                        )
                        .on_hover_and_drag_cursor(egui::CursorIcon::ResizeNwSe);
                    if grip_resp.dragged() {
                        let delta = grip_resp.drag_delta();
                        if let Some(size) = state.modal_size.as_mut() {
                            size.x = (size.x + delta.x).clamp(min_w, max_w);
                            size.y = (size.y + delta.y).clamp(min_h, max_h);
                        }
                    }
                }
            });

        if let Some(ref prompt) = snap.retry_prompt {
            show_network_job_failed_modal(ctx, state, prompt);
        } else if !disabled
            && snap.show_abort
            && snap.can_abort
            && !snap.cancelled
            && dialog_escape(ctx, &modal)
        {
            state.progress.abort();
        }
    }
}

fn resize_progress_viewport(
    ctx: &Context,
    state: &mut ProgressDialogUiState,
    current: Vec2,
    base_height: f32,
    minimum_height: f32,
    has_retry: bool,
) {
    let previous = state.last_base_height.replace(base_height);
    let was_retry = std::mem::replace(&mut state.last_retry_prompt, has_retry);
    let target_height = match (previous, was_retry, has_retry) {
        (None, _, true) => {
            state.pre_retry_viewport_height = Some(base_height);
            return;
        }
        (None, _, false) => return,
        (Some(_), false, true) => {
            state.pre_retry_viewport_height = (current.y < minimum_height).then_some(current.y);
            current.y.max(minimum_height)
        }
        (Some(_), true, false) => state.pre_retry_viewport_height.take()
            .unwrap_or(current.y).max(base_height),
        (Some(old), _, _) if (base_height - old).abs() > 0.5 => {
            if !has_retry && (current.y - old).abs() < 1.0 {
                base_height
            } else {
                current.y.max(minimum_height)
            }
        }
        _ => return,
    };
    if (current.y - target_height).abs() > 0.5 || current.x < PROGRESS_WIDTH {
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(vec2(
            current.x.max(PROGRESS_WIDTH), target_height,
        )));
    }
}

fn minimum_progress_height(ctx: &Context, snap: &TaskSnapshot, window_width: f32) -> f32 {
    let width = window_width - CONTENT_MARGIN.sum().x;
    let color = ResolvedTheme::from_ctx(ctx).active.text;
    let status = StatusRow::new(ctx, &snap.status, &snap.details, 12.5, color, width, StatusHeight::AtLeast(15.0));
    let mut height = CONTENT_MARGIN.sum().y + status.height + ROW_SPACING + CONTROL_HEIGHT;
    if snap.is_multi_step {
        height += ROW_SPACING + STEP_PANEL_MIN_HEIGHT;
    }
    if snap.show_abort {
        height += ROW_SPACING + CONTROL_HEIGHT;
    }
    height.ceil().max(if snap.is_multi_step { 210.0 } else if snap.show_abort { 104.0 } else { 72.0 })
}

fn progress_window_fill(theme: &ResolvedTheme) -> Color32 {
    if theme.uses_windows11_controls() && theme.color_scheme == ThemeColorScheme::Dark {
        Color32::from_gray(30)
    } else {
        theme.active.window
    }
}

/// A startup task occupies the root viewport before a main window exists.
pub(super) fn show_startup_progress(ctx: &Context, state: &mut ProgressDialogUiState) -> Vec2 {
    let snap = state.progress.ui_snapshot();
    let theme = ResolvedTheme::from_ctx(ctx);
    let margin = Margin::symmetric(12, 8);
    // Reserve the same two rows for scanning, short paths and long filenames.
    let height = (2.0 * ctx.fonts(|fonts| fonts.row_height(&FontId::proportional(12.5)))).ceil();
    egui::CentralPanel::default()
        .frame(
            Frame::central_panel(&ctx.style())
                .fill(progress_window_fill(&theme))
                .inner_margin(margin),
        )
        .show(ctx, |ui| {
            show_progress_contents_inner(ui, ctx, state, &snap, true, true, StatusHeight::TwoLines(height));
        });
    vec2(PROGRESS_WIDTH, margin.sum().y + height + 2.0 * (ROW_SPACING + CONTROL_HEIGHT))
}

#[cfg(test)]
pub(in crate::ui) fn show_progress_contents(
    ui: &mut Ui,
    ctx: &Context,
    state: &mut ProgressDialogUiState,
    snap: &TaskSnapshot,
    animate: bool,
) {
    show_progress_contents_inner(ui, ctx, state, snap, animate, true, StatusHeight::AtLeast(15.0));
}

fn show_progress_contents_inner(
    ui: &mut Ui,
    ctx: &Context,
    state: &mut ProgressDialogUiState,
    snap: &TaskSnapshot,
    animate: bool,
    handle_escape: bool,
    status_height: StatusHeight,
) {
    if !snap.finished {
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    let theme = ResolvedTheme::from_ctx(ctx);
    let enabled = ui.is_enabled();
    ui.spacing_mut().item_spacing.y = ROW_SPACING;

    // 1. Top Status Row
    let total_w = ui.available_width();
    StatusRow::new(ctx, &snap.status, &snap.details, 12.5, theme.active.text, total_w, status_height)
        .show(ui, total_w, false);

    // 2. Global progress bar
    let active_anim = animate && !snap.cancelled && !snap.finished;
    prism_progress_bar(
        ui,
        ctx,
        snap.total.map(|t| (snap.current, t)),
        CONTROL_HEIGHT,
        12.5,
        active_anim,
    );

    if snap.is_multi_step {
        show_transfer_list(ui, ctx, snap, &theme, active_anim);
    }

    if snap.show_abort {
        let btn_enabled = snap.can_abort && !snap.cancelled;
        let resp = progress_abort_button(ui, &theme, &snap.abort_label, btn_enabled);
        state.abort_button_id = Some(resp.id);
        if resp.clicked() {
            state.progress.abort();
        }
    } else {
        state.abort_button_id = None;
    }

    // Keyboard shortcuts when active & unobstructed
    if enabled
        && snap.retry_prompt.is_none()
        && !ctx.memory(|m| {
            m.any_popup_open()
                || m.top_modal_layer()
                    .is_some_and(|top| top != ui.layer_id())
        })
    {
        if snap.show_abort
            && snap.can_abort
            && !snap.cancelled
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Tab))
            && let Some(id) = state.abort_button_id
        {
            ctx.memory_mut(|m| m.request_focus(id));
        }

        if handle_escape
            && snap.show_abort
            && snap.can_abort
            && !snap.cancelled
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            state.progress.abort();
        }
    }
}

fn progress_abort_button(ui: &mut Ui, theme: &ResolvedTheme, label: &str, enabled: bool) -> Response {
    let size = vec2(ui.available_width(), CONTROL_HEIGHT);
    ui.allocate_ui_with_layout(size, Layout::top_down(Align::Center), |ui| {
        let text = if enabled { theme.active.button_text } else { theme.disabled.button_text };
        if theme.uses_windows11_controls() {
            let widgets = &mut ui.visuals_mut().widgets;
            let border = progress_control_border(theme);
            widgets.inactive.bg_stroke = Stroke::new(1.0_f32, border);
            widgets.hovered.weak_bg_fill = super::theme::rainbow::mix(theme.active.button, theme.active.text, 0.06);
            widgets.hovered.bg_stroke = widgets.inactive.bg_stroke;
            widgets.active.weak_bg_fill = super::theme::rainbow::mix(theme.active.button, theme.active.window, 0.35);
        }
        ui.add_enabled(
            enabled,
            egui::Button::new(RichText::new(tr(label)).size(12.5).color(text))
                .truncate()
                .min_size(size),
        )
    }).inner
}

fn progress_control_border(theme: &ResolvedTheme) -> Color32 {
    if theme.uses_windows11_controls() && theme.color_scheme == ThemeColorScheme::Dark {
        Color32::from_gray(51)
    } else {
        theme.border_color()
    }
}

fn show_transfer_list(ui: &mut Ui, ctx: &Context, snap: &TaskSnapshot, theme: &ResolvedTheme, animate: bool) {
    let footer = if snap.show_abort { ROW_SPACING + CONTROL_HEIGHT } else { 0.0 };
    let height = (ui.available_height() - footer).max(STEP_PANEL_MIN_HEIGHT);
    let width = ui.available_width();
    let win11 = theme.uses_windows11_controls();
    let fill = if win11 { progress_window_fill(theme) } else { theme.active.base };
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, progress_control_border(theme)))
        .corner_radius(if win11 { 3.0 } else { 0.0 })
        .show(ui, |ui| {
            ui.set_width(width - 2.0);
            if win11 {
                let scroll = &mut ui.spacing_mut().scroll;
                *scroll = egui::style::ScrollStyle::thin();
                scroll.floating_allocated_width = 10.0;
                scroll.bar_inner_margin = 1.0;
                scroll.foreground_color = true;
                scroll.dormant_handle_opacity = 0.5;
                scroll.active_handle_opacity = 0.75;
                scroll.interact_handle_opacity = 1.0;
            }
            egui::ScrollArea::vertical()
                .id_salt("task-progress-scroll")
                .auto_shrink([false, false])
                .min_scrolled_height(height - 2.0)
                .max_height(height - 2.0)
                .show(ui, |ui| {
                    Frame::new().inner_margin(Margin::same(9)).show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for step in snap.steps.iter().filter(|s| {
                            matches!(s.state, TaskStepState::Waiting | TaskStepState::Running)
                        }) {
                            render_subtask_row(ui, ctx, step, theme, animate);
                        }
                    });
                });
        });
}

enum StatusHeight {
    AtLeast(f32),
    TwoLines(f32),
}

struct StatusRow {
    status: Arc<egui::Galley>,
    details: Option<Arc<egui::Galley>>,
    height: f32,
}

impl StatusRow {
    fn new(
        ctx: &Context,
        status: &str,
        details: &str,
        font_size: f32,
        color: Color32,
        width: f32,
        sizing: StatusHeight,
    ) -> Self {
        ctx.fonts(|fonts| {
            let font = FontId::proportional(font_size);
            let mut status_width = width;
            let details = (!details.is_empty()).then(|| {
                let mut job = egui::text::LayoutJob::simple(
                    details.to_owned(), font.clone(), color, width * 0.55,
                );
                job.halign = Align::RIGHT;
                if matches!(sizing, StatusHeight::TwoLines(_)) {
                    job.wrap.max_rows = 2;
                }
                let galley = fonts.layout_job(job);
                status_width -= galley.size().x.ceil() + 8.0;
                galley
            });
            let mut job = egui::text::LayoutJob::simple(
                tr(status).into_owned(), font, color, status_width.max(1.0),
            );
            job.wrap.break_anywhere = status.starts_with("Requesting http");
            if matches!(sizing, StatusHeight::TwoLines(_)) {
                job.wrap.max_rows = 2;
                job.wrap.break_anywhere = true;
            }
            let status = fonts.layout_job(job);
            let details_height = details.as_ref().map_or(0.0, |galley| galley.size().y);
            let height = match sizing {
                StatusHeight::AtLeast(min) => min.max(status.size().y).max(details_height).ceil(),
                StatusHeight::TwoLines(height) => height,
            };
            Self { status, details, height }
        })
    }

    fn show(self, ui: &mut Ui, width: f32, selectable: bool) {
        let (rect, _) = ui.allocate_exact_size(vec2(width, self.height), Sense::hover());
        let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        let size = self.status.size();
        let status_rect = egui::Rect::from_min_size(
            pos2(rect.left(), rect.center().y - size.y * 0.5), size,
        );
        row.put(status_rect, egui::Label::new(self.status).selectable(selectable));
        if let Some(details) = self.details {
            let size = details.size();
            let details_rect = egui::Rect::from_min_size(
                pos2(rect.right() - size.x, rect.center().y - size.y * 0.5), size,
            );
            row.put(details_rect, egui::Label::new(details).selectable(selectable));
        }
    }
}

fn render_subtask_row(
    ui: &mut Ui,
    ctx: &Context,
    step: &TaskStepSnapshot,
    theme: &ResolvedTheme,
    animate: bool,
) {
    ui.push_id(step.uid, |ui| {
        let mut margin = Margin::same(9);
        if step.parent_uid.is_some() {
            margin.left += 14;
        }
        Frame::new().inner_margin(margin).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let width = ui.available_width();
            StatusRow::new(ctx, &step.status, &step.details, 11.0, theme.active.text, width, StatusHeight::AtLeast(13.0))
                .show(ui, width, true);
            prism_progress_bar(ui, ctx, step.total.map(|t| (step.current, t)), 20.0, 11.0, animate);
        });
    });
}

fn paint_size_grip(painter: &egui::Painter, rect: egui::Rect, color: Color32) {
    let br = rect.max - vec2(3.0, 3.0);
    let stroke = Stroke::new(1.0_f32, color);
    painter.line_segment([br - vec2(7.0, 0.0), br - vec2(0.0, 7.0)], stroke);
    painter.line_segment([br - vec2(3.5, 0.0), br - vec2(0.0, 3.5)], stroke);
}

fn format_request_count_label(total_requests: usize, failed: usize, attempt: u32) -> String {
    let attempt = number(&attempt.to_string());
    if failed == total_requests {
        tr_args("All %1 requests have failed after %2 attempts", &[&number(&failed.to_string()), &attempt])
    } else if failed < total_requests / 2 {
        tr_args("Out of %1 requests, %2 have failed after %3 attempts", &[
            &number(&total_requests.to_string()), &number(&failed.to_string()), &attempt,
        ])
    } else {
        let succeeded = total_requests.saturating_sub(failed);
        tr_args("Out of %1 requests, only %2 succeeded after %3 attempts", &[
            &number(&total_requests.to_string()), &number(&succeeded.to_string()), &attempt,
        ])
    }
}

fn copy_selected_urls(ctx: &Context, state: &ProgressDialogUiState, prompt: &RetryDialogState) {
    let urls: Vec<&str> = prompt
        .failed_requests
        .iter()
        .enumerate()
        .filter(|(idx, _)| state.retry_selection.contains(idx))
        .map(|(_, item)| item.url.as_str())
        .collect();
    if !urls.is_empty() {
        ctx.copy_text(urls.join("\n"));
    }
}

fn show_network_job_failed_modal(
    ctx: &Context,
    state: &mut ProgressDialogUiState,
    prompt: &RetryDialogState,
) {
    if let Some(resolved) = network_job_failed_decision(ctx, state, prompt, false) {
        state.progress.resolve_retry_prompt(prompt.id, resolved);
    }
}

pub(super) fn network_job_failed_decision(
    ctx: &Context,
    state: &mut ProgressDialogUiState,
    prompt: &RetryDialogState,
    nested: bool,
) -> Option<RetryDecision> {
    if state.retry_prompt_id.replace(prompt.id) != Some(prompt.id) {
        state.retry_selection.clear();
        state.retry_anchor = None;
    }
    let len = prompt.failed_requests.len();
    state.retry_selection.retain(|&idx| idx < len);
    if state.retry_anchor.is_some_and(|a| a >= len) {
        state.retry_anchor = None;
    }
    if len == 0 {
        state.retry_selection.clear();
        state.retry_anchor = None;
    } else if state.retry_selection.is_empty() {
        state.retry_selection.insert(0);
        state.retry_anchor = Some(0);
    }

    let theme = ResolvedTheme::from_ctx(ctx);
    let backdrop = if theme.color_scheme == ThemeColorScheme::Dark {
        Color32::from_black_alpha(180)
    } else {
        Color32::from_black_alpha(110)
    };
    let screen = ctx.screen_rect().size();
    let width = 450.0_f32.min((screen.x - 40.0).max(280.0));
    let height = 350.0_f32.min((screen.y - 40.0).max(220.0));

    let modal_id = Id::new(RETRY_MODAL_ID);
    let modal_area = egui::Modal::default_area(modal_id).constrain(true);
    let modal_layer = modal_area.layer();
    let progress_layer = egui::Modal::default_area(Id::new(PROGRESS_MODAL_ID)).layer();
    let obscured = !nested && ctx.memory(|m| {
        m.top_modal_layer()
            .is_some_and(|layer| layer != modal_layer && layer != progress_layer)
    });

    let mut decision: Option<RetryDecision> = None;

    let modal = egui::Modal::new(modal_id)
        .area(modal_area)
        .backdrop_color(backdrop)
        .frame(
            Frame::new()
                .fill(progress_window_fill(&theme))
                .stroke(Stroke::new(1.0_f32, theme.border_color()))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(14, 12)),
        )
        .show(ctx, |ui| {
            if obscured {
                ui.disable();
            }
            let inner_w = (width - 28.0).max(220.0);
            let inner_h = (height - 24.0).max(180.0);
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.set_min_height(inner_h);
            ui.set_max_height(inner_h);

            ui.label(RichText::new(tr("Network error")).size(13.5).strong());
            ui.separator();

            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                paint_status_icon(ui, MessageBoxIcon::Warning, 32.0);
                ui.vertical(|ui| {
                    ui.set_width((ui.available_width()).max(120.0));
                    ui.add(
                        egui::Label::new(tr_args("A network operation has failed: %1", &[&prompt.job_name]))
                        .wrap(),
                    );
                    let count_text = format_request_count_label(
                        prompt.total_requests,
                        prompt.failed_requests.len(),
                        prompt.attempt,
                    );
                    ui.add(egui::Label::new(count_text).wrap());
                });
            });

            ui.add_space(6.0);

            // Reserve space below for "What would you like to do?" + footer buttons
            let footer_reserve = 64.0_f32;
            let table_outer_h = (ui.available_height() - footer_reserve).max(110.0);
            let header_h = 22.0_f32;
            let body_h = (table_outer_h - header_h - 4.0).max(60.0);
            let table_inner_w = (inner_w - 4.0).max(180.0);
            let scroll_reserve = 14.0_f32;
            let content_w = (table_inner_w - scroll_reserve).max(140.0);

            let cell_font = FontId::proportional(12.0);
            let header_err_w = ui
                .painter()
                .layout_no_wrap("Error".to_owned(), cell_font.clone(), theme.active.text)
                .size()
                .x
                .ceil();
            let max_err_w = prompt
                .failed_requests
                .iter()
                .map(|item| {
                    ui.painter()
                        .layout_no_wrap(item.error.clone(), cell_font.clone(), theme.active.text)
                        .size()
                        .x
                        .ceil()
                })
                .fold(header_err_w, f32::max);
            let error_col_w = (max_err_w + 14.0).clamp(90.0, (content_w * 0.45).max(100.0));
            let url_col_w = (content_w - error_col_w).max(100.0);

            Frame::new()
                .fill(theme.active.base)
                .stroke(Stroke::new(1.0_f32, theme.border_color()))
                .corner_radius(0.0)
                .inner_margin(Margin::same(1))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.set_width(table_inner_w);
                    ui.set_max_width(table_inner_w);

                    let (hdr_rect, _) =
                        ui.allocate_exact_size(vec2(table_inner_w, header_h), Sense::hover());
                    let border = Stroke::new(1.0_f32, theme.border_color());
                    let p = ui.painter();
                    p.rect_filled(hdr_rect, 0.0, theme.table_header_fill());
                    p.hline(hdr_rect.x_range(), hdr_rect.bottom(), border);
                    p.text(
                        pos2(hdr_rect.left() + 6.0, hdr_rect.center().y),
                        Align2::LEFT_CENTER,
                        "URL",
                        cell_font.clone(),
                        theme.active.text,
                    );
                    let div_x = hdr_rect.left() + url_col_w;
                    p.vline(
                        div_x,
                        (hdr_rect.top() + 3.0)..=(hdr_rect.bottom() - 3.0),
                        border,
                    );
                    p.text(
                        pos2(div_x + 6.0, hdr_rect.center().y),
                        Align2::LEFT_CENTER,
                        "Error",
                        cell_font.clone(),
                        theme.active.text,
                    );

                    egui::ScrollArea::vertical()
                        .id_salt("network-job-failed-table")
                        .auto_shrink([false, false])
                        .min_scrolled_height(body_h)
                        .max_height(body_h)
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            for (idx, item) in prompt.failed_requests.iter().enumerate() {
                                let selected = state.retry_selection.contains(&idx);
                                let bg = if selected {
                                    theme.active.highlight
                                } else if idx % 2 == 0 {
                                    theme.active.base
                                } else {
                                    theme.active.alternate_base
                                };
                                let fg = if selected {
                                    theme.active.highlighted_text
                                } else {
                                    theme.active.text
                                };

                                let url_galley = ui.painter().layout(
                                    item.url.clone(),
                                    cell_font.clone(),
                                    fg,
                                    (url_col_w - 12.0).max(40.0),
                                );
                                let error_galley = ui.painter().layout(
                                    item.error.clone(),
                                    cell_font.clone(),
                                    fg,
                                    (error_col_w - 12.0).max(40.0),
                                );
                                let row_h = url_galley
                                    .size()
                                    .y
                                    .max(error_galley.size().y)
                                    .max(18.0)
                                    + 6.0;

                                let (row_rect, row_resp) = ui.allocate_exact_size(
                                    vec2(content_w, row_h),
                                    Sense::click(),
                                );
                                let p = ui.painter();
                                p.rect_filled(row_rect, 0.0, bg);
                                p.with_clip_rect(egui::Rect::from_min_size(
                                    row_rect.min,
                                    vec2(url_col_w, row_h),
                                ))
                                .galley(
                                    pos2(row_rect.left() + 6.0, row_rect.top() + 3.0),
                                    url_galley,
                                    fg,
                                );
                                p.with_clip_rect(egui::Rect::from_min_size(
                                    pos2(row_rect.left() + url_col_w, row_rect.top()),
                                    vec2(error_col_w, row_h),
                                ))
                                .galley(
                                    pos2(row_rect.left() + url_col_w + 6.0, row_rect.top() + 3.0),
                                    error_galley,
                                    fg,
                                );

                                if row_resp.clicked() && !obscured {
                                    let modifiers = ctx.input(|i| {
                                        let event_mods = i.events.iter().rev().find_map(|ev| match ev {
                                            egui::Event::PointerButton { modifiers, .. } => {
                                                Some(*modifiers)
                                            }
                                            _ => None,
                                        });
                                        i.modifiers | event_mods.unwrap_or(egui::Modifiers::NONE)
                                    });
                                    let ctrl = modifiers.ctrl || modifiers.command;
                                    if modifiers.shift {
                                        let anchor = state
                                            .retry_anchor
                                            .unwrap_or(0)
                                            .min(len.saturating_sub(1));
                                        let (lo, hi) = if anchor <= idx {
                                            (anchor, idx)
                                        } else {
                                            (idx, anchor)
                                        };
                                        if !ctrl {
                                            state.retry_selection.clear();
                                        }
                                        for row_i in lo..=hi {
                                            state.retry_selection.insert(row_i);
                                        }
                                    } else if ctrl {
                                        if state.retry_selection.contains(&idx) {
                                            state.retry_selection.remove(&idx);
                                        } else {
                                            state.retry_selection.insert(idx);
                                        }
                                        state.retry_anchor = Some(idx);
                                    } else {
                                        state.retry_selection.clear();
                                        state.retry_selection.insert(idx);
                                        state.retry_anchor = Some(idx);
                                    }
                                }
                            }
                        });
                });

            ui.add_space(6.0);
            ui.label(tr("What would you like to do?"));
            ui.add_space(6.0);

            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), 26.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.spacing_mut().button_padding = vec2(12.0, 4.0);
                    let copy_resp = ui.add_enabled(
                        !state.retry_selection.is_empty(),
                        egui::Button::new(tr("Copy URL")).min_size(vec2(78.0, 24.0)),
                    );
                    if copy_resp.clicked() {
                        copy_selected_urls(ctx, state, prompt);
                    }

                    ui.allocate_ui_with_layout(
                        vec2(ui.available_width(), 26.0),
                        Layout::right_to_left(Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.spacing_mut().button_padding = vec2(12.0, 4.0);
                            let buttons = [
                                ("Retry", DialogButtonGroup::Accept, RetryDecision::Retry),
                                ("Abort", DialogButtonGroup::Reject, RetryDecision::Abort),
                            ];
                            for &(label, _, btn_decision) in
                                platform_button_order(&buttons, |(_, group, _)| *group)
                            {
                                if ui
                                    .add(egui::Button::new(label).min_size(vec2(78.0, 24.0)))
                                    .clicked()
                                {
                                    decision = Some(btn_decision);
                                }
                            }
                        },
                    );
                },
            );
        });

    if !modal.is_top_modal && !obscured {
        ctx.request_repaint();
    }

    if !obscured {
        let copy_shortcut = ctx.input_mut(|i| {
            i.events.iter().any(|e| matches!(e, egui::Event::Copy))
                || i.consume_key(egui::Modifiers::COMMAND, egui::Key::C)
                || i.consume_key(egui::Modifiers::CTRL, egui::Key::C)
        });
        if copy_shortcut {
            copy_selected_urls(ctx, state, prompt);
        }
    }

    if decision.is_none() && !obscured && dialog_escape(ctx, &modal) {
        decision = Some(RetryDecision::Abort);
    }

    if decision.is_some() {
        state.retry_selection.clear();
        state.retry_anchor = None;
    }
    decision
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::progress::{
        FailedTransferInfo, RetryDecision, TaskProgress, TaskSnapshot, TaskStepSnapshot,
        TaskStepState,
    };

    fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn click_events(pos: Pos2, modifiers: egui::Modifiers) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers,
            },
        ]
    }

    fn collect_shapes<'a>(shape: &'a egui::Shape, out: &mut Vec<&'a egui::Shape>) {
        out.push(shape);
        if let egui::Shape::Vec(children) = shape {
            for child in children {
                collect_shapes(child, out);
            }
        }
    }

    fn find_text_rect(output: &egui::FullOutput, needle: &str) -> Option<egui::Rect> {
        let mut all = Vec::new();
        for item in &output.shapes {
            collect_shapes(&item.shape, &mut all);
        }
        all.into_iter().find_map(|shape| match shape {
            egui::Shape::Text(text) if text.galley.job.text == needle => {
                Some(egui::Rect::from_min_size(text.pos, text.galley.size()))
            }
            _ => None,
        })
    }

    fn has_text(output: &egui::FullOutput, needle: &str) -> bool {
        find_text_rect(output, needle).is_some()
    }

    #[test]
    fn wrapped_download_status_leaves_room_for_abort() {
        let progress = TaskProgress::noop();
        progress.set_status("Downloading modpack...");
        progress.set_abortable(true, true);
        let ctx = Context::default();
        let mut state = ProgressDialogUiState::new(Arc::clone(&progress));
        let run = |state: &mut ProgressDialogUiState, size: Vec2| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, size)),
                    ..Default::default()
                },
                |ctx| show_progress_dialog(ctx, state, true, false, None, |_| {}),
            )
        };
        let compact = vec2(PROGRESS_WIDTH, 104.0);
        let _ = run(&mut state, compact);

        let status = "Requesting https://cdn.modrinth.com/data/Jkb29YJU/versions/.../COBBLEVERSE%201.8.1.mrpack";
        let details = "25.83 MiB / 221.35 MiB\n3.75 MiB /s (52 s)";
        progress.set_status(status);
        progress.set_details(details);
        progress.set_progress(2583, Some(22135));
        let resized = run(&mut state, compact);
        let size = resized.viewport_output[&egui::ViewportId::ROOT].commands.iter()
            .find_map(|cmd| match cmd {
                egui::ViewportCommand::InnerSize(size) => Some(*size),
                _ => None,
            }).expect("wrapped status should grow the detached dialog");
        assert!(size.y > compact.y);

        let output = run(&mut state, size);
        let screen = egui::Rect::from_min_size(Pos2::ZERO, size);
        let status_rect = find_text_rect(&output, status).expect("full wrapped URL");
        let abort = ctx.read_response(state.abort_button_id.unwrap()).unwrap().rect;
        assert!(has_text(&output, details));
        assert!(has_text(&output, "11%"));
        assert!(status_rect.bottom() < abort.top());
        assert!(screen.contains_rect(abort.expand(1.0)), "Abort was clipped: {abort:?}");

        let embedded_ctx = Context::default();
        let mut embedded = ProgressDialogUiState::new(progress);
        let _ = embedded_ctx.run(egui::RawInput::default(), |ctx| {
            show_progress_dialog(ctx, &mut embedded, false, false, None, |_| {});
        });
        assert_eq!(embedded.modal_size.unwrap().y, size.y);
    }

    #[test]
    fn single_step_hides_scroll_area_and_handles_abort_click_escape_and_tab() {
        let progress = TaskProgress::noop();
        progress.set_title("Preparing");
        progress.set_status("Checking files...");
        progress.set_details("1 out of 2 complete");
        progress.set_progress(1, Some(2));
        progress.set_abortable(true, true);

        let mut state = ProgressDialogUiState::new(Arc::clone(&progress));
        let ctx = Context::default();

        let render_contents = |ctx: &Context, state: &mut ProgressDialogUiState, events: Vec<egui::Event>| {
            let snap = state.progress.snapshot();
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(520.0, 260.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        show_progress_contents(ui, ctx, state, &snap, true);
                    });
                },
            )
        };

        let _ = render_contents(&ctx, &mut state, Vec::new());
        let output = render_contents(&ctx, &mut state, Vec::new());
        assert!(has_text(&output, "Checking files..."));
        assert!(has_text(&output, "1 out of 2 complete"));
        assert!(has_text(&output, "50%"));
        // Single-step must not render a SubTaskProgressBar scroll frame (>= 100px tall base box).
        let mut all_single = Vec::new();
        for item in &output.shapes {
            collect_shapes(&item.shape, &mut all_single);
        }
        let scroll_theme = ResolvedTheme::from_ctx(&ctx);
        assert!(
            !all_single.iter().any(|s| matches!(
                s,
                egui::Shape::Rect(r) if r.fill == scroll_theme.active.base && r.rect.height() >= 80.0
            )),
            "Single-step progress dialog must hide taskProgressScrollArea"
        );
        let abort_rect = find_text_rect(&output, "Abort").expect("Missing Abort button");
        assert!(state.abort_button_id.is_some());

        // Tab focuses Abort button.
        let _ = render_contents(&ctx, &mut state, vec![key_event(egui::Key::Tab, egui::Modifiers::NONE)]);
        let abort_id = state.abort_button_id.expect("abort_button_id set");
        assert!(ctx.memory(|m| m.has_focus(abort_id)));

        // Clicking Abort cancels progress.
        let _ = render_contents(
            &ctx,
            &mut state,
            click_events(abort_rect.center(), egui::Modifiers::NONE),
        );
        assert!(progress.is_cancelled());

        // Escape cancels another abortable task in embedded modal mode.
        let esc_progress = TaskProgress::noop();
        esc_progress.set_status("Working");
        esc_progress.set_abortable(true, true);
        let mut esc_state = ProgressDialogUiState::new(Arc::clone(&esc_progress));
        let esc_ctx = Context::default();
        let mut run_modal = |events: Vec<egui::Event>| {
            esc_ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    show_progress_dialog(ctx, &mut esc_state, false, false, None, |_| {});
                },
            )
        };
        let _ = run_modal(Vec::new());
        let _ = run_modal(Vec::new());
        let _ = run_modal(vec![key_event(egui::Key::Escape, egui::Modifiers::NONE)]);
        assert!(esc_progress.is_cancelled());
    }

    #[test]
    fn multi_step_shows_waiting_and_running_rows_and_hides_succeeded_and_failed_steps() {
        let progress = TaskProgress::noop();
        progress.set_multi_step(true);
        progress.set_status("Downloading assets");
        progress.set_details("2 out of 4 complete");
        progress.set_progress(2, Some(4));

        let snap = TaskSnapshot {
            title: "Please wait...".to_owned(),
            status: "Downloading assets".to_owned(),
            details: "2 out of 4 complete".to_owned(),
            current: 2,
            total: Some(4),
            is_multi_step: true,
            show_abort: false,
            can_abort: false,
            abort_label: "Abort".to_owned(),
            steps: vec![
                TaskStepSnapshot {
                    uid: 1,
                    parent_uid: None,
                    status: "Done step".to_owned(),
                    details: String::new(),
                    current: 100,
                    total: Some(100),
                    state: TaskStepState::Succeeded,
                },
                TaskStepSnapshot {
                    uid: 2,
                    parent_uid: None,
                    status: "Failed step".to_owned(),
                    details: String::new(),
                    current: 10,
                    total: Some(100),
                    state: TaskStepState::Failed,
                },
                TaskStepSnapshot {
                    uid: 3,
                    parent_uid: None,
                    status: "Running step".to_owned(),
                    details: "512.00 KiB / 1.00 MiB\n256.00 KiB /s ( 2 s)".to_owned(),
                    current: 512,
                    total: Some(1024),
                    state: TaskStepState::Running,
                },
                TaskStepSnapshot {
                    uid: 4,
                    parent_uid: None,
                    status: "Waiting step".to_owned(),
                    details: String::new(),
                    current: 0,
                    total: None,
                    state: TaskStepState::Waiting,
                },
            ],
            retry_prompt: None,
            cancelled: false,
            finished: false,
        };

        let mut state = ProgressDialogUiState::new(Arc::clone(&progress));
        let ctx = Context::default();
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(520.0, 260.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show_progress_contents(ui, ctx, &mut state, &snap, true);
                });
            },
        );

        assert!(has_text(&output, "Running step"));
        assert!(has_text(&output, "Waiting step"));
        assert!(has_text(&output, "512.00 KiB / 1.00 MiB\n256.00 KiB /s ( 2 s)"));
        assert!(!has_text(&output, "Done step"));
        assert!(!has_text(&output, "Failed step"));
        assert!(
            output.viewport_output[&egui::ViewportId::ROOT].repaint_delay
                <= Duration::from_millis(100)
        );
    }

    #[test]
    fn active_download_dialog_updates_transfers_and_abort_when_the_theme_changes() {
        let ctx = Context::default();
        let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
        let progress = TaskProgress::noop();
        progress.set_multi_step(true);
        progress.set_status("Downloading mods...");
        progress.set_details("10 out of 164 complete");
        progress.set_progress(10, Some(164));
        progress.set_abortable(true, true);
        let transfer = progress.begin_step("Requesting https://cdn.modrinth.com/data/.../example.jar");
        transfer.set_details("2.55 MiB / 5.47 MiB\n1.18 MiB /s (2 s)");
        transfer.set_progress(46, Some(100));
        let mut state = ProgressDialogUiState::new(Arc::clone(&progress));

        let mut custom = ResolvedTheme::dark();
        custom.id = "custom-fixture".to_owned();
        custom.active.highlight = Color32::from_rgb(202, 163, 255);
        for theme in [ResolvedTheme::windows11(true), ResolvedTheme::dark(), custom, ResolvedTheme::windows11(false)] {
            theme.store_in_ctx(&ctx);
            ctx.all_styles_mut(|style| {
                theme.apply_to_egui_visuals(&mut style.visuals);
                style.animation_time = 0.0;
            });
            let mut render = || ctx.run(
                egui::RawInput { screen_rect: Some(screen), ..Default::default() },
                |ctx| show_progress_dialog(ctx, &mut state, false, false, None, |_| {}),
            );
            let _ = render();
            let output = render();

            let mut shapes = Vec::new();
            for item in &output.shapes {
                collect_shapes(&item.shape, &mut shapes);
            }
            let abort_label = shapes.iter().find_map(|shape| match shape {
                egui::Shape::Text(text) if text.galley.job.text == "Abort" => Some(text.visual_bounding_rect()),
                _ => None,
            }).expect("Abort label");
            let abort = shapes.iter().find_map(|shape| match shape {
                egui::Shape::Rect(button)
                    if button.rect.contains_rect(abort_label)
                        && button.rect.width() >= PROGRESS_WIDTH - CONTENT_MARGIN.sum().x - 2.0
                        && (button.rect.height() - CONTROL_HEIGHT).abs() <= 2.0 => Some(button.rect),
                _ => None,
            }).expect("full-width Abort button");
            assert!((abort_label.center().x - abort.center().x).abs() <= 1.5, "{abort_label:?} should be centered in {abort:?}");
            assert!(has_text(&output, "10 out of 164 complete"));
            let global = find_text_rect(&output, "6%").expect("overall percentage");
            let subtask = find_text_rect(&output, "46%").expect("transfer percentage");
            assert!(global.center().y < subtask.center().y && subtask.bottom() < abort.top());

            let win11 = theme.uses_windows11_controls();
            if win11 {
                assert!(global.right() > abort.right() - 16.0);
            } else {
                assert!((global.center().x - abort.center().x).abs() <= 1.0);
            }
            let accent = if win11 && theme.color_scheme == ThemeColorScheme::Dark {
                Color32::from_rgb(76, 194, 255)
            } else {
                theme.active.highlight
            };
            assert!(shapes.iter().any(|shape| matches!(shape, egui::Shape::Rect(r)
                if r.fill == progress_window_fill(&theme) && r.rect.height() >= 200.0)));
            assert!(shapes.iter().any(|shape| matches!(shape, egui::Shape::Rect(r)
                if r.fill == accent && (r.rect.height() == 3.0) == win11)));
        }
        assert!(!progress.is_cancelled());
    }

    #[test]
    fn detached_mode_vetoes_close_while_running_expands_on_multi_step_and_allows_after_finish() {
        let progress = TaskProgress::noop();
        progress.set_status("Installing...");
        progress.set_abortable(true, true);

        let mut state = ProgressDialogUiState::new(Arc::clone(&progress));
        let ctx = Context::default();

        let run_detached = |state: &mut ProgressDialogUiState, close: bool, allow_err: bool| {
            let mut err_calls = 0usize;
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(480.0, 104.0))),
                ..Default::default()
            };
            if close {
                input
                    .viewports
                    .get_mut(&egui::ViewportId::ROOT)
                    .unwrap()
                    .events
                    .push(egui::ViewportEvent::Close);
            }
            let output = ctx.run(input, |ctx| {
                show_progress_dialog(ctx, state, true, allow_err, None, |_| {
                    err_calls += 1;
                });
            });
            (output, err_calls)
        };

        // Frame 1: close requested while !finished -> CancelClose veto; allow_error_host invokes closure.
        let (out1, err1) = run_detached(&mut state, true, true);
        assert_eq!(err1, 1);
        assert!(
            out1.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::CancelClose)
        );

        // Frame 2: multi_step flips false -> true -> one-shot InnerSize >= [480, 210]; allow_error_host=false skips closure.
        progress.set_multi_step(true);
        let (out2, err2) = run_detached(&mut state, false, false);
        assert_eq!(err2, 0);
        let has_expand_cmd = out2.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .iter()
            .any(|cmd| matches!(cmd, egui::ViewportCommand::InnerSize(sz) if sz.x >= 480.0 && sz.y >= 210.0));
        assert!(has_expand_cmd, "Expected one-shot InnerSize >= 480x210 on multi_step transition");

        // Frame 3: no repeated InnerSize.
        let (out3, _) = run_detached(&mut state, false, false);
        assert!(
            !out3.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .iter()
                .any(|cmd| matches!(cmd, egui::ViewportCommand::InnerSize(_))),
            "Must not resend InnerSize after one-shot transition"
        );

        // Frame 4: finish() -> close request is allowed without CancelClose.
        progress.finish();
        let (out4, _) = run_detached(&mut state, true, true);
        assert!(
            !out4.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::CancelClose)
        );
    }

    #[test]
    fn embedded_modal_drag_grip_updates_modal_size_and_expands_on_multi_step() {
        let progress = TaskProgress::noop();
        progress.set_status("Single step");
        progress.set_abortable(true, true);

        let mut state = ProgressDialogUiState::new(Arc::clone(&progress));
        let ctx = Context::default();

        let run = |state: &mut ProgressDialogUiState, events: Vec<egui::Event>| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(900.0, 700.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    show_progress_dialog(ctx, state, false, false, None, |_| {});
                },
            )
        };

        let _ = run(&mut state, Vec::new());
        let initial = state.modal_size.expect("modal_size initialized");
        assert!((initial.x - 480.0).abs() < 1.0);
        assert!((initial.y - 104.0).abs() < 1.0);

        progress.set_multi_step(true);
        let out_multi = run(&mut state, Vec::new());
        let expanded = state.modal_size.expect("modal_size expanded");
        assert!(expanded.y >= 210.0);

        let mut all = Vec::new();
        for item in &out_multi.shapes {
            collect_shapes(&item.shape, &mut all);
        }
        let modal_rect = all
            .into_iter()
            .find_map(|s| match s {
                egui::Shape::Rect(r)
                    if r.rect.width() >= 470.0
                        && r.rect.height() >= 200.0
                        && r.corner_radius == CornerRadius::same(8) =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("Missing embedded modal rect");

        let grip_pos = modal_rect.max - vec2(5.0, 5.0);
        let _ = run(
            &mut state,
            vec![
                egui::Event::PointerMoved(grip_pos),
                egui::Event::PointerButton {
                    pos: grip_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let _ = run(
            &mut state,
            vec![egui::Event::PointerMoved(grip_pos + vec2(80.0, 90.0))],
        );
        let _ = run(
            &mut state,
            vec![egui::Event::PointerButton {
                pos: grip_pos + vec2(80.0, 90.0),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );

        let resized = state.modal_size.expect("modal_size resized");
        assert!(resized.x > expanded.x + 50.0, "Expected width growth, got {resized:?}");
        assert!(resized.y > expanded.y + 50.0, "Expected height growth, got {resized:?}");
    }

    #[test]
    fn network_job_failed_dialog_formats_counts_handles_selection_copy_retry_abort_and_escape() {
        // 1. Exact requestCountLabel variants
        assert_eq!(
            format_request_count_label(4, 4, 3),
            "All 4 requests have failed after 3 attempts"
        );
        assert_eq!(
            format_request_count_label(4, 1, 3),
            "Out of 4 requests, 1 have failed after 3 attempts"
        );
        assert_eq!(
            format_request_count_label(4, 3, 3),
            "Out of 4 requests, only 1 succeeded after 3 attempts"
        );
        assert_eq!(
            format_request_count_label(4, 2, 3),
            "Out of 4 requests, only 2 succeeded after 3 attempts"
        );

        let progress = TaskProgress::noop();
        let failed = vec![
            FailedTransferInfo {
                url: "https://repo.example.com/a.jar".to_owned(),
                error: "HTTP 500".to_owned(),
            },
            FailedTransferInfo {
                url: "https://repo.example.com/b.jar".to_owned(),
                error: "Timeout".to_owned(),
            },
            FailedTransferInfo {
                url: "https://repo.example.com/c.jar".to_owned(),
                error: "HTTP 503".to_owned(),
            },
        ];

        let p_worker = Arc::clone(&progress);
        let f_clone = failed.clone();
        let h1 = std::thread::spawn(move || p_worker.prompt_retry("Libraries", 2, 4, f_clone));
        let deadline = Instant::now() + Duration::from_secs(2);
        while progress.snapshot().retry_prompt.is_none() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }

        let mut state = ProgressDialogUiState::new(Arc::clone(&progress));
        let ctx = Context::default();
        let run = |state: &mut ProgressDialogUiState, events: Vec<egui::Event>| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    show_progress_dialog(ctx, state, false, false, None, |_| {});
                },
            )
        };

        let _ = run(&mut state, Vec::new());
        let out = run(&mut state, Vec::new());
        assert!(has_text(&out, "Network error"));
        assert!(has_text(&out, "A network operation has failed: Libraries"));
        assert!(has_text(&out, "Out of 4 requests, only 1 succeeded after 2 attempts"));
        assert!(has_text(&out, "What would you like to do?"));
        assert_eq!(state.retry_selection, BTreeSet::from([0]));

        let copied = |output: &egui::FullOutput| -> Option<String> {
            output
                .platform_output
                .commands
                .iter()
                .rev()
                .find_map(|cmd| match cmd {
                    egui::OutputCommand::CopyText(text) => Some(text.clone()),
                    _ => None,
                })
        };

        // Copy URL copies default selected row 0 without closing.
        let copy_pos = find_text_rect(&out, "Copy URL").unwrap().center();
        let out_copy1 = run(&mut state, click_events(copy_pos, egui::Modifiers::NONE));
        assert_eq!(copied(&out_copy1).as_deref(), Some("https://repo.example.com/a.jar"));
        assert!(progress.snapshot().retry_prompt.is_some());

        // Shift-click row 2 selects 0..=2.
        let row2_pos = find_text_rect(&out, "https://repo.example.com/c.jar").unwrap().center();
        let _ = run(&mut state, click_events(row2_pos, egui::Modifiers::SHIFT));
        assert_eq!(state.retry_selection, BTreeSet::from([0, 1, 2]));

        // Ctrl-click row 1 toggles row 1 off -> {0, 2}.
        let row1_pos = find_text_rect(&out, "https://repo.example.com/b.jar").unwrap().center();
        let _ = run(&mut state, click_events(row1_pos, egui::Modifiers::CTRL));
        assert_eq!(state.retry_selection, BTreeSet::from([0, 2]));

        // Ctrl+C copies selected URLs joined by newline.
        let out_copy2 = run(&mut state, vec![key_event(egui::Key::C, egui::Modifiers::CTRL)]);
        assert_eq!(
            copied(&out_copy2).as_deref(),
            Some("https://repo.example.com/a.jar\nhttps://repo.example.com/c.jar")
        );

        // Retry resolves RetryDecision::Retry.
        let retry_pos = find_text_rect(&out, "Retry").unwrap().center();
        let _ = run(&mut state, click_events(retry_pos, egui::Modifiers::NONE));
        assert_eq!(h1.join().unwrap(), RetryDecision::Retry);
        assert!(progress.snapshot().retry_prompt.is_none());

        // Second prompt: Escape resolves RetryDecision::Abort without setting cancelled.
        let p_worker2 = Arc::clone(&progress);
        let h2 = std::thread::spawn(move || p_worker2.prompt_retry("Assets", 1, 1, failed));
        let deadline2 = Instant::now() + Duration::from_secs(2);
        while progress.snapshot().retry_prompt.is_none() {
            assert!(Instant::now() < deadline2);
            std::thread::sleep(Duration::from_millis(2));
        }
        let _ = run(&mut state, Vec::new());
        let _ = run(&mut state, Vec::new());
        let _ = run(&mut state, vec![key_event(egui::Key::Escape, egui::Modifiers::NONE)]);
        assert_eq!(h2.join().unwrap(), RetryDecision::Abort);
        assert!(!progress.is_cancelled());

        // Third prompt: clicking Abort resolves RetryDecision::Abort.
        let p_worker3 = Arc::clone(&progress);
        let h3 = std::thread::spawn(move || p_worker3.prompt_retry("Assets", 2, 1, Vec::new()));
        let deadline3 = Instant::now() + Duration::from_secs(2);
        while progress.snapshot().retry_prompt.is_none() {
            assert!(Instant::now() < deadline3);
            std::thread::sleep(Duration::from_millis(2));
        }
        let _ = run(&mut state, Vec::new());
        let out3 = run(&mut state, Vec::new());
        let abort_pos = find_text_rect(&out3, "Abort").unwrap().center();
        let _ = run(&mut state, click_events(abort_pos, egui::Modifiers::NONE));
        assert_eq!(h3.join().unwrap(), RetryDecision::Abort);
    }

    #[test]
    fn detached_mode_expands_for_retry_prompt_fits_buttons_and_restores_pre_retry_height() {
        let progress = TaskProgress::noop();
        progress.set_status("Downloading...");
        progress.set_abortable(true, true);

        let mut state = ProgressDialogUiState::new(Arc::clone(&progress));
        let ctx = Context::default();

        let run_detached =
            |state: &mut ProgressDialogUiState, size: Vec2, events: Vec<egui::Event>| {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, size)),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        show_progress_dialog(ctx, state, true, false, None, |_| {});
                    },
                )
            };

        let inner_sizes = |output: &egui::FullOutput| -> Vec<Vec2> {
            output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .iter()
                .filter_map(|cmd| match cmd {
                    egui::ViewportCommand::InnerSize(sz) => Some(*sz),
                    _ => None,
                })
                .collect()
        };

        // Frame 1: initialize at compact single-step 480x104.
        let out1 = run_detached(&mut state, vec2(480.0, 104.0), Vec::new());
        assert!(inner_sizes(&out1).is_empty());

        // Trigger retry prompt while detached window is at 480x104.
        let p_worker = Arc::clone(&progress);
        let h1 = std::thread::spawn(move || {
            p_worker.prompt_retry(
                "Libraries",
                1,
                2,
                vec![FailedTransferInfo {
                    url: "https://repo.example.com/lib.jar".to_owned(),
                    error: "HTTP 500".to_owned(),
                }],
            )
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while progress.snapshot().retry_prompt.is_none() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }

        // Frame 2: one-shot InnerSize expands viewport to at least 480x380.
        let out2 = run_detached(&mut state, vec2(480.0, 104.0), Vec::new());
        assert_eq!(inner_sizes(&out2), vec![vec2(480.0, 380.0)]);

        // Frame 3: at expanded 480x380 viewport, no repeated InnerSize and all buttons fit inside screen_rect.
        let expanded_rect = egui::Rect::from_min_size(Pos2::ZERO, vec2(480.0, 380.0));
        let out3 = run_detached(&mut state, vec2(480.0, 380.0), Vec::new());
        assert!(inner_sizes(&out3).is_empty(), "Must not resend InnerSize while retry stays open");
        let copy_rect = find_text_rect(&out3, "Copy URL").expect("Missing Copy URL button");
        let retry_rect = find_text_rect(&out3, "Retry").expect("Missing Retry button");
        let abort_rect = find_text_rect(&out3, "Abort").expect("Missing Abort button");
        assert!(expanded_rect.contains_rect(copy_rect), "Copy URL clipped: {copy_rect:?}");
        assert!(expanded_rect.contains_rect(retry_rect), "Retry clipped: {retry_rect:?}");
        assert!(expanded_rect.contains_rect(abort_rect), "Abort clipped: {abort_rect:?}");

        // Frame 4: clicking Retry resolves prompt.
        let _ = run_detached(
            &mut state,
            vec2(480.0, 380.0),
            click_events(retry_rect.center(), egui::Modifiers::NONE),
        );
        assert_eq!(h1.join().unwrap(), RetryDecision::Retry);
        assert!(progress.snapshot().retry_prompt.is_none());

        // Frame 5: once retry clears, pre-retry height (104.0) is restored.
        let out5 = run_detached(&mut state, vec2(480.0, 380.0), Vec::new());
        assert_eq!(inner_sizes(&out5), vec![vec2(480.0, 104.0)]);

        // Manual pre-retry size (560x260) is preserved across expand & restore.
        let p_worker2 = Arc::clone(&progress);
        let h2 = std::thread::spawn(move || p_worker2.prompt_retry("Assets", 1, 1, Vec::new()));
        let deadline2 = Instant::now() + Duration::from_secs(2);
        while progress.snapshot().retry_prompt.is_none() {
            assert!(Instant::now() < deadline2);
            std::thread::sleep(Duration::from_millis(2));
        }
        let out_manual_expand = run_detached(&mut state, vec2(560.0, 260.0), Vec::new());
        assert_eq!(inner_sizes(&out_manual_expand), vec![vec2(560.0, 380.0)]);
        let _ = run_detached(&mut state, vec2(560.0, 380.0), Vec::new());
        let _ = run_detached(
            &mut state,
            vec2(560.0, 380.0),
            vec![key_event(egui::Key::Escape, egui::Modifiers::NONE)],
        );
        assert_eq!(h2.join().unwrap(), RetryDecision::Abort);
        let out_manual_restore = run_detached(&mut state, vec2(560.0, 380.0), Vec::new());
        assert_eq!(inner_sizes(&out_manual_restore), vec![vec2(560.0, 260.0)]);

        // Already-tall manual size (560x420) emits no InnerSize on retry open or clear.
        let p_worker3 = Arc::clone(&progress);
        let h3 = std::thread::spawn(move || p_worker3.prompt_retry("Assets", 1, 1, Vec::new()));
        let deadline3 = Instant::now() + Duration::from_secs(2);
        while progress.snapshot().retry_prompt.is_none() {
            assert!(Instant::now() < deadline3);
            std::thread::sleep(Duration::from_millis(2));
        }
        let out_tall_open = run_detached(&mut state, vec2(560.0, 420.0), Vec::new());
        assert!(inner_sizes(&out_tall_open).is_empty());
        let _ = run_detached(&mut state, vec2(560.0, 420.0), Vec::new());
        let _ = run_detached(
            &mut state,
            vec2(560.0, 420.0),
            vec![key_event(egui::Key::Escape, egui::Modifiers::NONE)],
        );
        assert_eq!(h3.join().unwrap(), RetryDecision::Abort);
        let out_tall_clear = run_detached(&mut state, vec2(560.0, 420.0), Vec::new());
        assert!(inner_sizes(&out_tall_clear).is_empty());
    }

    #[test]
    fn embedded_network_job_failed_dialog_is_interactive_on_frame_1_after_progress_dialog() {
        let progress = TaskProgress::noop();
        progress.set_status("Downloading...");
        progress.set_abortable(true, true);

        let mut state = ProgressDialogUiState::new(Arc::clone(&progress));
        let ctx = Context::default();

        let run = |state: &mut ProgressDialogUiState, events: Vec<egui::Event>| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    show_progress_dialog(ctx, state, false, false, None, |_| {});
                },
            )
        };

        let find_text_color = |output: &egui::FullOutput, needle: &str| -> Option<Color32> {
            let mut all = Vec::new();
            for item in &output.shapes {
                collect_shapes(&item.shape, &mut all);
            }
            all.into_iter().find_map(|shape| match shape {
                egui::Shape::Text(text) if text.galley.job.text == needle => {
                    text.galley.job.sections.first().map(|s| s.format.color)
                }
                _ => None,
            })
        };

        let copied = |output: &egui::FullOutput| -> Option<String> {
            output
                .platform_output
                .commands
                .iter()
                .rev()
                .find_map(|cmd| match cmd {
                    egui::OutputCommand::CopyText(text) => Some(text.clone()),
                    _ => None,
                })
        };

        // Open ProgressDialog first so progress_layer is the previous frame's top_modal_layer.
        let _ = run(&mut state, Vec::new());
        let _ = run(&mut state, Vec::new());
        let progress_layer = egui::Modal::default_area(Id::new(PROGRESS_MODAL_ID)).layer();
        assert_eq!(ctx.memory(|m| m.top_modal_layer()), Some(progress_layer));

        // Trigger retry_prompt while ProgressDialog is already open.
        let p_worker = Arc::clone(&progress);
        let h1 = std::thread::spawn(move || {
            p_worker.prompt_retry(
                "Libraries",
                1,
                1,
                vec![FailedTransferInfo {
                    url: "https://repo.example.com/first.jar".to_owned(),
                    error: "HTTP 500".to_owned(),
                }],
            )
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while progress.snapshot().retry_prompt.is_none() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }

        // Frame 1 of NetworkJobFailedDialog: Ctrl+C works immediately and immediate repaint is scheduled.
        let out_frame1 = run(
            &mut state,
            vec![key_event(egui::Key::C, egui::Modifiers::CTRL)],
        );
        assert_eq!(
            copied(&out_frame1).as_deref(),
            Some("https://repo.example.com/first.jar"),
            "Ctrl+C must work on Frame 1 of NetworkJobFailedDialog"
        );
        assert_eq!(
            out_frame1.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
            Duration::ZERO,
            "Must request immediate repaint when !is_top_modal && !obscured"
        );

        // Frame 2 (immediately scheduled, no 100ms stall): Escape resolves RetryDecision::Abort.
        let out_frame2 = run(&mut state, Vec::new());
        assert!(has_text(&out_frame2, "Network error"));
        let _ = run(
            &mut state,
            vec![key_event(egui::Key::Escape, egui::Modifiers::NONE)],
        );
        assert_eq!(h1.join().unwrap(), RetryDecision::Abort);

        // Return to ProgressDialog alone so top_modal_layer is progress_layer again, while RETRY_MODAL_ID
        // already has cached AreaState (no sizing_pass on reopen, so Frame 1 visibly paints).
        let _ = run(&mut state, Vec::new());
        let _ = run(&mut state, Vec::new());
        assert_eq!(ctx.memory(|m| m.top_modal_layer()), Some(progress_layer));

        let p_worker2 = Arc::clone(&progress);
        let h2 = std::thread::spawn(move || {
            p_worker2.prompt_retry(
                "Assets",
                1,
                1,
                vec![FailedTransferInfo {
                    url: "https://repo.example.com/second.jar".to_owned(),
                    error: "HTTP 503".to_owned(),
                }],
            )
        });
        let deadline2 = Instant::now() + Duration::from_secs(2);
        while progress.snapshot().retry_prompt.is_none() {
            assert!(Instant::now() < deadline2);
            std::thread::sleep(Duration::from_millis(2));
        }

        // Frame 1 of reopened NetworkJobFailedDialog: visibly painted, enabled (not obscured), and Ctrl+C works.
        let out_reopen_f1 = run(
            &mut state,
            vec![key_event(egui::Key::C, egui::Modifiers::CTRL)],
        );
        assert!(has_text(&out_reopen_f1, "Network error"));
        assert_eq!(
            copied(&out_reopen_f1).as_deref(),
            Some("https://repo.example.com/second.jar"),
            "Ctrl+C must work on Frame 1 of reopened NetworkJobFailedDialog"
        );
        let reopen_f1_retry_color =
            find_text_color(&out_reopen_f1, "Retry").expect("Missing Retry text on Frame 1");

        // Compare against Frame 2 enabled Retry text color (advance time past fade_in only if needed —
        // both frames run at t=0.0, so first measure a baseline unobstructed enabled Retry color at t=0.0).
        let out_reopen_f2 = run(&mut state, Vec::new());
        let reopen_f2_retry_color =
            find_text_color(&out_reopen_f2, "Retry").expect("Missing Retry text on Frame 2");
        assert_eq!(
            reopen_f1_retry_color, reopen_f2_retry_color,
            "Frame 1 Retry button must render with enabled text color, not disabled"
        );

        let retry_pos = find_text_rect(&out_reopen_f2, "Retry").unwrap().center();
        let _ = run(&mut state, click_events(retry_pos, egui::Modifiers::NONE));
        assert_eq!(h2.join().unwrap(), RetryDecision::Retry);
    }
}
