use eframe::egui::{self, Context, Id, Response, Sense, StrokeKind, Ui};
use egui::accesskit::{Action, HasPopup, Live, Role};

pub(super) fn container(ctx: &Context, id: Id, role: Role, name: &str) {
    ctx.accesskit_node_builder(id, |node| {
        node.set_role(role);
        node.set_label(name);
    });
}

pub(super) fn selectable(response: &Response, role: Role, label: &str, selected: bool) {
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            response.enabled(),
            selected,
            label,
        )
    });
    response.ctx.accesskit_node_builder(response.id, |node| {
        node.set_role(role);
        node.clear_toggled();
        node.set_selected(selected);
    });
}

pub(super) fn paint_focus(ui: &Ui, response: &Response) {
    if response.enabled() && response.has_focus() {
        ui.painter().rect_stroke(
            response.rect.shrink(1.0),
            0.0,
            ui.visuals().selection.stroke,
            StrokeKind::Inside,
        );
    }
}

pub(super) fn status(response: &Response, text: &str, live: bool) {
    response.ctx.accesskit_node_builder(response.id, |node| {
        node.set_role(Role::Status);
        node.clear_value();
        node.set_label(text);
        if live {
            node.set_live(Live::Polite);
        }
    });
}

pub(super) fn popup_trigger(response: &Response, label: &str, expanded: bool) {
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), label)
    });
    response.ctx.accesskit_node_builder(response.id, |node| {
        node.set_has_popup(HasPopup::Menu);
        node.set_expanded(expanded);
    });
}

pub(super) fn menu_item(
    ui: &mut Ui,
    width: f32,
    height: f32,
    enabled: bool,
    label: &str,
) -> (egui::Rect, Response) {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(width, height),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            enabled && response.enabled(),
            label,
        )
    });
    response
        .ctx
        .accesskit_node_builder(response.id, |node| node.set_role(Role::MenuItem));
    (rect, response)
}

pub(super) fn has_action(response: &Response, action: Action) -> bool {
    response.enabled()
        && response
            .ctx
            .input(|input| input.has_accesskit_action_request(response.id, action))
}
