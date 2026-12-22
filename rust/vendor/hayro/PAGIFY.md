# Vendored `hayro`

A copy of `hayro` 0.9.0 with **one change**, pulled in through `[patch.crates-io]`
in `desktop/Cargo.toml`. Its example and lock file are left out.

`push_clip_rect` in `src/clip.rs` clips to the whole pixels a rectangle touches
(`whole_pixels`), as PDFium does. Upstream anti-aliases the clip's edges, so
pictures cut into strips, each clipped to its own box, let the page show through
as a thin line at every join. DIALux writes its renders that way (reported from
use, 2026-12-22). 0.10.0 still does it.

To move to a later version: copy it over this folder, make the change again, and
run `a_picture_in_clipped_strips_shows_no_lines_where_they_join` in
`desktop/crates/pagify_shell/src/preview.rs`.
