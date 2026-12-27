use std::borrow::Cow;
use crate::ui::localization::tr;
use super::*;

impl Launcher {
    pub(super) fn editor_notes_tab(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        notes: &mut NotesDraft,
        width: f32,
        height: f32,
    ) {
        if let Some(error) = &notes.load_error {
            ui.colored_label(ui.visuals().error_fg_color, error);
            if ui.button(tr("Retry loading notes")).clicked() {
                *notes = NotesDraft::load(&self.store, instance);
            }
            return;
        }

        let (base_bg, _) = Self::prism_base_colors(ui.visuals());
        let border = ui.visuals().widgets.noninteractive.bg_stroke;

        // Upstream NotesPage is a single full-bleed framed QTextEdit occupying 100% of page content
        // with zero Save buttons; changes auto-save on leave/close via `apply()`.
        // egui only needs an owned buffer when it edits the draft.
        let mut text = Cow::Borrowed(notes.text.as_str());
        let resp = egui::Frame::new()
            .fill(base_bg)
            .stroke(border)
            .corner_radius(0.0)
            .inner_margin(Margin::same(4))
            .show(ui, |ui| {
                ui.set_width((width - 10.0).max(100.0));
                ui.set_min_height((height - 10.0).max(80.0));
                ui.set_max_height((height - 10.0).max(80.0));
                egui::ScrollArea::vertical()
                    .id_salt(("instance_notes_scroll", &instance.id))
                    .auto_shrink([false, false])
                    .max_height((height - 10.0).max(80.0))
                    .show(ui, |ui| {
                        ui.add_sized(
                            vec2((width - 16.0).max(100.0), (height - 16.0).max(80.0)),
                            egui::TextEdit::multiline(&mut text)
                                .frame(false)
                                .lock_focus(false)
                                .desired_width((width - 16.0).max(100.0)),
                        )
                    })
                    .inner
            })
            .inner;

        if let Cow::Owned(edited) = text {
            notes.text = Arc::new(edited);
        }
        resp.ctx.accesskit_node_builder(resp.id, |node| node.set_label(tr("Notes")));
        if resp.lost_focus() && notes.dirty() {
            let _ = self.save_notes(instance, notes);
        }
    }
}
