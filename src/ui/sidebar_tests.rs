use super::*;

#[test]
fn sidebar_fits_every_row_at_the_minimum_window_height_in_one_rhythm() {
    let ctx = egui::Context::default();
    design::theme(&ctx);
    ctx.enable_accesskit();
    // The status bar takes 26 points of the window's height.
    let screen = egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        crate::MIN_WINDOW_SIZE - egui::vec2(0.0, 26.0),
    );
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| {
            sidebar_panel(ui, |destination| (destination == Destination::Home, true));
        },
    );
    output.textures_delta.clear();
    let shapes = std::mem::take(&mut output.shapes);
    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
    let bounds = |label: &str, role: egui::accesskit::Role| {
        let (_, node) = tree
            .nodes
            .iter()
            .find(|(_, n)| n.label().or(n.value()) == Some(label) && n.role() == role)
            .unwrap_or_else(|| panic!("{label} missing"));
        let b = node.bounds().unwrap();
        egui::Rect::from_min_max(
            egui::pos2(b.x0 as f32, b.y0 as f32),
            egui::pos2(b.x1 as f32, b.y1 as f32),
        )
    };
    let row = |destination| bounds(sidebar_label(destination).0, egui::accesskit::Role::Button);
    let heading = |group| bounds(group, egui::accesskit::Role::Label);
    let rows: Vec<_> = NAV_GROUPS
        .iter()
        .flat_map(|(_, destinations)| destinations.iter())
        .chain(&NAV_FOOTER)
        .map(|destination| row(*destination))
        .collect();
    for pair in rows.windows(2) {
        assert!(pair[0].bottom() <= pair[1].top(), "{pair:?} overlap");
    }
    for rect in &rows {
        assert!(screen.contains_rect(*rect), "{rect:?} outside {screen:?}");
        assert_eq!(rect.height(), 32.0);
    }
    for destinations in NAV_GROUPS.iter().map(|(_, d)| *d).chain([&NAV_FOOTER[..]]) {
        for pair in destinations.windows(2) {
            let label = sidebar_label(pair[1]).0;
            assert_eq!(row(pair[1]).top() - row(pair[0]).top(), 36.0, "{label}");
        }
    }
    let mut above = bounds("Go to workspace", egui::accesskit::Role::Button).bottom();
    for (group, destinations) in NAV_GROUPS {
        let heading = heading(group);
        assert_eq!(heading.top() - above, 10.0, "before {group}");
        assert_eq!(
            row(destinations[0]).top() - heading.bottom(),
            10.0,
            "after {group}"
        );
        above = row(*destinations.last().unwrap()).bottom();
    }
    // Nothing in the brand block, the Preview badge included, passes the rows' right edge.
    let brand = bounds(
        "smol studio Preview, by smol machines",
        egui::accesskit::Role::Label,
    );
    for shape in &shapes {
        let rect = shape.shape.visual_bounding_rect();
        if rect.top() >= brand.top() && rect.bottom() <= brand.bottom() {
            assert!(
                rect.right() <= rows[0].right(),
                "{rect:?} past {:?}",
                rows[0]
            );
        }
    }
}
