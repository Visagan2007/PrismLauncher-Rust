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

pub(super) fn combo_value(response: &Response, label: &str, value: &str) {
    response.ctx.accesskit_node_builder(response.id, |node| {
        node.set_label(label);
        node.set_value(value);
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

#[cfg(test)]
pub(super) fn verify_tree_update(
    consumer: &mut Option<accesskit_consumer::Tree>,
    update: egui::accesskit::TreeUpdate,
) {
    use accesskit_consumer::{Node, Tree, TreeChangeHandler};

    struct Changes;
    impl TreeChangeHandler for Changes {
        fn node_added(&mut self, _: &Node<'_>) {}
        fn node_updated(&mut self, _: &Node<'_>, _: &Node<'_>) {}
        fn focus_moved(&mut self, _: Option<&Node<'_>>, _: Option<&Node<'_>>) {}
        fn node_removed(&mut self, _: &Node<'_>) {}
    }

    // egui emits a complete tree each frame. Run the same change processing as
    // native adapters and verify the consumer retained every reachable node.
    let expected: std::collections::HashSet<_> =
        update.nodes.iter().map(|(id, _)| *id).collect();
    if let Some(tree) = consumer.as_mut() {
        tree.update_and_process_changes(update, &mut Changes);
    } else {
        *consumer = Some(Tree::new(update, true));
    }
    let tree = consumer.as_ref().unwrap();
    let mut pending = vec![tree.state().root()];
    let mut actual = std::collections::HashSet::new();
    while let Some(node) = pending.pop() {
        assert!(actual.insert(node.id()), "Node {:?} appears more than once", node.id());
        pending.extend(node.children());
    }
    assert_eq!(actual, expected);
}

#[cfg(test)]
#[test]
fn accesskit_preserves_nodes_moved_between_parents() {
    use egui::accesskit::{Node, NodeId, Role, Tree, TreeUpdate};

    let root = NodeId(1);
    let old_parent = NodeId(2);
    let new_parent = NodeId(3);
    let button = NodeId(4);
    let removed = NodeId(5);
    let group = |children: Vec<NodeId>| {
        let mut node = Node::new(Role::Group);
        node.set_children(children);
        node
    };
    let mut window = Node::new(Role::Window);
    window.set_children(vec![old_parent, new_parent]);
    let initial = TreeUpdate {
        nodes: vec![
            (root, window.clone()),
            (old_parent, group(vec![button, removed])),
            (new_parent, group(vec![])),
            (button, Node::new(Role::Button)),
            (removed, Node::new(Role::Button)),
        ],
        tree: Some(Tree::new(root)),
        focus: button,
    };

    for remove_old_parent in [false, true] {
        for reverse_order in [false, true] {
            let mut consumer = None;
            verify_tree_update(&mut consumer, initial.clone());
            let mut updated_window = window.clone();
            let mut updated_button = Node::new(Role::Button);
            updated_button.set_label("Moved");
            let mut nodes = vec![
                (new_parent, group(vec![button])),
                (button, updated_button),
            ];
            if remove_old_parent {
                updated_window.set_children(vec![new_parent]);
            } else {
                nodes.push((old_parent, group(vec![])));
            }
            nodes.push((root, updated_window));
            if reverse_order {
                nodes.reverse();
            }
            verify_tree_update(
                &mut consumer,
                TreeUpdate { nodes, tree: Some(Tree::new(root)), focus: button },
            );
            let state = consumer.as_ref().unwrap().state();
            let moved = state.node_by_id(button).unwrap();
            assert_eq!(moved.parent().unwrap().id(), new_parent);
            assert!(!state.has_node(removed));
        }
    }
}
