//! Gradients a page paints by themselves (`q clip W n q … sh Q Q`), as Illustrator writes
//! every shaded wire and highlight: picked, moved, resized and removed like the shapes
//! they look like.
//!
//! Reported: in a datasheet's LED strip drawing the wires and the connector's shading could
//! not be selected, so a copy of the drawing came out without them.

mod harness;
use harness::{hand_built_pdf, serial, skip_without_pdfium, HandPage};

use pdf_core::document::pdfium_doc::PdfiumDocument;
use pdf_core::document::{Document, DocumentMut, DrawnKind, Point, Rect};

/// A blue square, two gradients each in a clip of its own, and two that share one clip.
const CONTENT: &str = "0 0 1 rg 20 20 30 30 re f \
    q 100 500 60 40 re W* n q BX /Sh0 sh EX Q Q \
    q 200 500 60 40 re W* n q 1 0 0 1 0 0 cm BX /Sh0 sh EX Q Q \
    q 300 500 60 40 re W n q /Sh0 sh Q q /Sh0 sh Q Q";

fn doc() -> PdfiumDocument {
    let bytes = hand_built_pdf(
        &[HandPage { content: CONTENT, resources: "<< /Shading << /Sh0 5 0 R >> >>", extra: "" }],
        &["<< /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 480 0 560] /Extend [true true] \
           /Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 0] /N 1 >> >>"],
    );
    PdfiumDocument::open_bytes(bytes, None).expect("open")
}

fn boxes(doc: &PdfiumDocument) -> Vec<(DrawnKind, Rect)> {
    doc.drawn_objects(0).expect("drawn").into_iter().map(|d| (d.kind, d.rect)).collect()
}

fn near(a: Rect, b: Rect) -> bool {
    [(a.left, b.left), (a.top, b.top), (a.right, b.right), (a.bottom, b.bottom)].iter().all(|(p, q)| (p - q).abs() < 0.1)
}

const FIRST: Rect = Rect { left: 100.0, top: 252.0, right: 160.0, bottom: 292.0 };

#[test]
fn a_gradient_is_listed_as_one_and_not_as_a_group() {
    let Some(()) = skip_without_pdfium() else { return };
    let _lock = serial();
    let was = boxes(&doc());
    let kinds: Vec<DrawnKind> = was.iter().map(|(kind, _)| *kind).collect();
    assert_eq!(kinds, [vec![DrawnKind::Shape], vec![DrawnKind::Shading; 4]].concat());
    assert!(near(was[1].1, FIRST), "its box is its clip's: {:?}", was[1].1);
}

/// Each edit reaches the one gradient, clip and all, and leaves everything else where it was.
#[test]
fn a_gradient_moves_and_resizes_with_its_clip() {
    let Some(()) = skip_without_pdfium() else { return };
    let _lock = serial();
    let was = boxes(&doc());
    let moved = Rect { left: 110.0, top: 259.0, right: 170.0, bottom: 299.0 };
    let doubled = Rect { left: 100.0, top: 252.0, right: 220.0, bottom: 332.0 };
    let by = Point { x: 10.0, y: 7.0 };
    let anchor = Point { x: 100.0, y: 252.0 };
    type Edit<'a> = &'a dyn Fn(&mut PdfiumDocument) -> pdf_core::error::Result<()>;
    let edits: [(&str, Rect, Edit); 4] = [
        ("move", moved, &|d| d.move_object_mut(0, 1, by)),
        ("move with others", moved, &|d| d.move_objects_mut(0, &[1], by)),
        ("resize", doubled, &|d| d.scale_object_mut(0, 1, anchor, 2.0, 2.0)),
        ("resize with others", doubled, &|d| d.scale_objects_mut(0, &[1], anchor, 2.0, 2.0)),
    ];
    for (name, want, edit) in edits {
        let mut doc = doc();
        edit(&mut doc).unwrap_or_else(|e| panic!("{name}: {e}"));
        let now = boxes(&doc);
        assert_eq!(now.len(), was.len(), "{name}");
        assert!(near(now[1].1, want), "{name}: {:?}", now[1].1);
        for at in [0, 2, 3, 4] {
            assert!(near(now[at].1, was[at].1), "{name} moved object {at}: {:?}", now[at].1);
        }
    }
}

#[test]
fn a_gradient_turns_and_fades() {
    let Some(()) = skip_without_pdfium() else { return };
    let _lock = serial();
    let mut turned = doc();
    turned.rotate_object_mut(0, 1, Point { x: 130.0, y: 272.0 }, 90.0).expect("turn");
    let want = Rect { left: 110.0, top: 242.0, right: 150.0, bottom: 302.0 };
    assert!(near(boxes(&turned)[1].1, want), "{:?}", boxes(&turned)[1].1);
    doc().set_opacity_mut(0, 1, 0.5).expect("fade");
}

#[test]
fn a_gradient_can_be_removed_alone_and_with_others() {
    let Some(()) = skip_without_pdfium() else { return };
    let _lock = serial();
    let was = boxes(&doc());
    let mut one = doc();
    one.remove_object_mut(0, 1).expect("remove");
    let mut many = doc();
    many.remove_objects_mut(0, &[0, 1, 3]).expect("remove many");
    for (doc, left) in [(one, vec![0, 2, 3, 4]), (many, vec![2, 4])] {
        let now = boxes(&doc);
        assert_eq!(now.len(), left.len());
        assert!(now.iter().zip(left).all(|((kind, rect), at)| *kind == was[at].0 && near(*rect, was[at].1)));
    }
}

/// Moving one would slide it about under a clip that stays for the other. Refused, and
/// nothing on the page changes; both together take their clip along.
#[test]
fn a_gradient_that_shares_its_clip_is_not_moved_without_it() {
    let Some(()) = skip_without_pdfium() else { return };
    let _lock = serial();
    let was = boxes(&doc());
    let mut alone = doc();
    assert!(alone.move_object_mut(0, 3, Point { x: 10.0, y: 0.0 }).is_err());
    assert_eq!(boxes(&alone), was);
    let mut both = doc();
    both.move_objects_mut(0, &[3, 4], Point { x: 10.0, y: 0.0 }).expect("both");
    assert!((boxes(&both)[3].1.left - 310.0).abs() < 0.1);
}
