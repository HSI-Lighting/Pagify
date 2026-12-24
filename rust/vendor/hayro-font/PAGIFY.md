# Vendored `hayro-font`

A copy of `hayro-font` 0.5.0 with **one change**, pulled in through `[patch.crates-io]`
in `desktop/Cargo.toml`.

A font the file names but does not hold is asked of the font resolver by name first
(`FallbackFontQuery::only_itself`, in `StandardKind` and `Type0Font`). Upstream
only ever draws it with a standard font, so AutoCAD's Arial Narrow, Century Gothic
and the rest came out as squeezed Helvetica and PDFium had to draw the page again,
which on a drawing takes it 8 to 25 seconds (2026-12-24).

To move to a later version: copy it over this folder, make the change again, and run
`a_font_this_computer_has_is_no_difference` in
`desktop/crates/pagify_shell/src/preview.rs`.
