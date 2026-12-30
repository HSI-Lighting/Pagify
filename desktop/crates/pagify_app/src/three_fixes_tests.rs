//! Three things reported from use on 2026-12-30: a pasted number clumping once applied, drawn
//! shapes that could not be resized, and the font list in a window of its own.
use super::*;
use egui_kittest::kittest::Queryable;
use crate::ui_tests::{click, drag, harness};

/// Where a drawn shape is, as its box on the page: left, top, right, bottom.
fn box_of(h: &egui_kittest::Harness<'_, PagifyApp>) -> [f32; 4] {
    let b = h.state().markup_selection_bounds(0).expect("a drawn shape selected");
    [b.left, b.top, b.right, b.bottom]
}

fn close(was: [f32; 4], wanted: [f32; 4]) {
    assert!(was.iter().zip(wanted).all(|(a, b)| (a - b).abs() < 1.5), "{was:?} is not {wanted:?}");
}

/// A drawn rectangle at 100,300 to 200,360, filled or not, with nothing selected.
fn with_rectangle(filled: bool) -> egui_kittest::Harness<'static, PagifyApp> {
    let mut h = harness("two-column.pdf");
    let height = view_height(h.state(), 0);
    let layer = h.state_mut().tab_mut().markup.page(0, height);
    let corners = [(100.0, 300.0), (200.0, 300.0), (200.0, 360.0), (100.0, 360.0)];
    let space = layer.space();
    let vertices = corners.map(|(x, y)| cad_kernel::PolyVertex { pos: space.to_kernel(AppPoint { x, y }), bulge: 0.0 });
    let index = layer.add(cad_kernel::Geom::Polyline(cad_kernel::Polyline { vertices: vertices.into(), closed: true, widths: Vec::new() }));
    layer.set_filled(index, filled);
    h.run_steps(3);
    h
}

fn on(h: &egui_kittest::Harness<'_, PagifyApp>, x: f64, y: f64) -> egui::Pos2 {
    h.state().tab().view_state.last_view.expect("drawn").to_screen(AppPoint { x, y })
}

/// **Reported from use: a drawn shape could not be changed in size.** By its handles, with nothing
/// in hand and with Edit Object, and taken back as one step.
#[test]
fn a_drawn_shape_is_resized_by_its_handles() {
    for tool in ["", "editobject"] {
        let mut h = with_rectangle(false);
        if !tool.is_empty() {
            h.state_mut().submit(tool);
            h.run_steps(3);
        }
        let edge = on(&h, 130.0, 300.0);
        click(&mut h, edge);
        h.run_steps(3);
        close(box_of(&h), [100.0, 300.0, 200.0, 360.0]);

        let (from, to) = (on(&h, 200.0, 360.0), on(&h, 260.0, 400.0));
        drag(&mut h, from, to);
        h.run_steps(3);
        close(box_of(&h), [100.0, 300.0, 260.0, 400.0]);

        let (from, to) = (on(&h, 100.0, 350.0), on(&h, 80.0, 380.0));
        drag(&mut h, from, to);
        h.run_steps(3);
        close(box_of(&h), [80.0, 300.0, 260.0, 400.0]);

        h.state_mut().submit("undo");
        h.state_mut().submit("undo");
        h.run_steps(2);
        h.state_mut().submit("all");
        close(box_of(&h), [100.0, 300.0, 200.0, 360.0]);
    }
}

/// A solid block is picked by its middle, and stays solid when it is made bigger.
#[test]
fn a_filled_shape_is_picked_inside_and_keeps_its_fill() {
    let mut h = with_rectangle(true);
    let middle = on(&h, 150.0, 330.0);
    click(&mut h, middle);
    h.run_steps(3);
    h.state_mut().finish_markup_resize(0, Handle::BottomRight, (50.0, 30.0), false);
    close(box_of(&h), [100.0, 300.0, 250.0, 390.0]);
    assert!(h.state().tab().markup.existing(0).unwrap().is_filled(0));
}

/// A straight line is changed by its ends: a level one has no height to pull on.
#[test]
fn a_drawn_line_is_changed_by_its_ends_and_its_length() {
    let mut app = PagifyApp::new(Some(&crate::ui_tests::fixture("two-column.pdf")));
    app.submit("l 100,100 200,100");
    app.submit("all");
    let ends = app.markup_handles(0);
    assert_eq!(ends.len(), 2);
    app.finish_markup_resize(0, ends[1], (20.0, -40.0), false);
    let (_, line) = app.picked_line(0).unwrap();
    assert!((line.a.x - 100.0).abs() < 1e-3 && (line.a.y - 100.0).abs() < 1e-3, "{line:?}");
    assert!((line.b.x - 220.0).abs() < 1e-3 && (line.b.y - 140.0).abs() < 1e-3, "{line:?}");
    app.size_markup(0, (50.0, 0.0), true);
    let (_, line) = app.picked_line(0).unwrap();
    assert!(((line.b - line.a).len() - 50.0).abs() < 1e-3, "{line:?}");
}

/// A circle pulled out of round is an oval, which the page's stored shapes can hold.
#[test]
fn a_drawn_circle_pulled_sideways_is_an_oval_and_can_be_stored() {
    let mut app = PagifyApp::new(Some(&crate::ui_tests::fixture("two-column.pdf")));
    let height = view_height(&app, 0);
    app.tab_mut().markup.page(0, height).add(cad_kernel::Geom::Circle(cad_kernel::Circle {
        center: cad_kernel::Vec2::new(200.0, 200.0),
        radius: 50.0,
    }));
    app.submit("all");
    app.size_markup(0, (160.0, 100.0), true);
    let b = app.markup_selection_bounds(0).unwrap();
    assert!((b.right - b.left - 160.0).abs() < 0.5 && (b.bottom - b.top - 100.0).abs() < 0.5, "{b:?}");
    let (_, lost) = pagify_shell::commit::to_blob(app.tab().markup.existing(0).unwrap());
    assert!(lost.is_empty(), "{lost:?}");
}

/// **Reported from use: the panel opened too narrow for the font's name, and the list of fonts was
/// a window at the other end of the screen.** The name fits, and the list hangs from the box.
#[test]
fn the_font_list_drops_down_from_a_font_box_wide_enough_for_the_name() {
    let mut h = harness("two-column.pdf");
    h.state_mut().faces_state.system_fonts = Some(Vec::new());
    h.state_mut().begin_text_box(0, AppPoint { x: 60.0, y: 300.0 }, AppPoint { x: 260.0, y: 360.0 }).expect("a box");
    let name = "TimesNewRomanPS-BoldItalicMT";
    let change = pagify_shell::rich_text::CharChange { face: Some(name.into()), ..Default::default() };
    h.state_mut().tab_mut().edit.new_text_box.as_mut().unwrap().rich.set_char(0..0, &change);
    h.run_steps(5);

    let font = h.get_by_label(&format!("Font {name}")).rect();
    let text = h.ctx.fonts_mut(|f| f.layout_no_wrap(name.into(), egui::FontId::proportional(12.5), egui::Color32::BLACK).size().x);
    assert!(text <= font.width() - 28.0, "{name} is {text} wide, and its box {}", font.width());

    click(&mut h, font.center());
    h.run_steps(3);
    assert!(h.state().faces_state.font_picker_open, "the click that opened the list also shut it");
    let id = h.state().panel_id("font-picker").with(0usize);
    let list = h.ctx.read_response(id).expect("the list is drawn").rect;
    assert!((list.left() - font.left()).abs() < 2.0 && (0.0..12.0).contains(&(list.top() - font.bottom())), "{list:?} does not hang from {font:?}");

    // Escape shuts the list and leaves the words being written alone.
    h.input_mut().events.push(egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() });
    h.run_steps(2);
    assert!(!h.state().faces_state.font_picker_open && h.state().tab().edit.new_text_box.is_some());

    // So does a click anywhere else, or a second one on the box.
    for at in [font.center(), font.center() + egui::vec2(0.0, -60.0)] {
        click(&mut h, font.center());
        h.run_steps(2);
        assert!(h.state().faces_state.font_picker_open);
        click(&mut h, at);
        h.run_steps(2);
        assert!(!h.state().faces_state.font_picker_open, "a click at {at:?} left the list open");
    }
}

/// The Comment tab's shapes too: a rectangle by its corner, an arrow by its head.
#[test]
fn a_shape_comment_is_resized_by_its_handles() {
    use pdf_core::document::{Annotation, Color, CommentKind, Point};
    let red = Color { r: 214, g: 48, b: 49, a: 255 };
    let at = |x, y| Point { x, y };
    let mut h = harness("two-column.pdf");
    let shapes = [
        Annotation::shape(CommentKind::Rectangle, &[at(100.0, 300.0), at(200.0, 360.0)], red, 2.0).unwrap(),
        Annotation::shape(CommentKind::Arrow, &[at(100.0, 450.0), at(200.0, 450.0)], red, 2.0).unwrap(),
    ];
    h.state_mut().add_marks(0, shapes.to_vec()).expect("added");
    h.run_steps(4);
    let drawn = |h: &egui_kittest::Harness<'_, PagifyApp>, kind: CommentKind| {
        let marks = h.state().tab().doc.as_ref().unwrap().session.annotations(0).unwrap();
        marks.into_iter().map(|m| m.annotation).find(|m| matches!(m, Annotation::Comment { what, .. } if *what == kind)).expect("the shape")
    };

    let (edge, corner, to) = (on(&h, 130.0, 300.0), on(&h, 200.0, 360.0), on(&h, 260.0, 400.0));
    click(&mut h, edge);
    h.run_steps(3);
    drag(&mut h, corner, to);
    h.run_steps(3);
    let Annotation::Comment { rect: r, .. } = drawn(&h, CommentKind::Rectangle) else { unreachable!() };
    close([r.left, r.top, r.right, r.bottom], [99.0, 299.0, 261.0, 401.0]);

    let (line, head, to) = (on(&h, 150.0, 450.0), on(&h, 200.0, 450.0), on(&h, 240.0, 500.0));
    click(&mut h, line);
    h.run_steps(3);
    drag(&mut h, head, to);
    h.run_steps(3);
    let Annotation::Comment { points, .. } = drawn(&h, CommentKind::Arrow) else { unreachable!() };
    close([points[0].x, points[0].y, points[1].x, points[1].y], [100.0, 450.0, 240.0, 500.0]);

    h.state_mut().submit("undo");
    h.state_mut().submit("undo");
    let Annotation::Comment { rect: r, .. } = drawn(&h, CommentKind::Rectangle) else { unreachable!() };
    close([r.left, r.top, r.right, r.bottom], [99.0, 299.0, 201.0, 361.0]);
}
