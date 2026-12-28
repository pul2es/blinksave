# Files from gpui-markdown-editor

Four files come from Blinkpage's changed copy of `gpui-markdown-editor` 0.3.0
(https://github.com/taulit/gpui-markdown-editor, commit `da63375`), under the
Apache License 2.0 (see `LICENSE-gpui-markdown-editor`). Blinkpage added them;
the original does not have them. As section 4(b) of the licence asks, this is
what was changed on the way into Blinksave:

| File | Change |
|---|---|
| `src/scale.rs` | Left out `px()`: the window has its own in `zoom.rs`. |
| `src/fading.rs` | Left out `come_in()`. |
| `src/gliding.rs` | None. |
| `src/lively.rs` | Left out `on_row()` and the tests. Constants are private, comments shorter. |
