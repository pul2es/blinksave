# Changes to gpui-pre-windows 0.3.12

This is the crate [gpui-pre-windows](https://crates.io/crates/gpui-pre-windows) 0.3.12 (Zed's `gpui_windows`, Apache 2.0), used in its place through `[patch.crates-io]` in the `Cargo.toml` of the workspace.

| File | Change |
|---|---|
| `src/direct_write.rs` | Draws color glyphs that are pictures in the font (PNG and JPEG, from the tables CBDT and sbix). Upstream draws only those made of layers, so with such an emoji font emoji were blank. |
| `src/direct_write.rs` | Draws Arabic and Hebrew from right to left. DirectWrite hands over runs in the order of the text, each with the point where reading begins; upstream put all of them from left to right, so such words read backwards. Now the glyphs of a run read from right to left are mirrored in it, and the runs are put in the order in which they are seen (`push_run`, `order_runs_as_seen`). A line whose first letter is Arabic, Hebrew or the like is laid out from right to left as a whole, but stays at the left of its box (`starts_right_to_left`). Lines without such letters go the same way as before. |
| `src/direct_write.rs`, tests | `letters_lie_as_they_are_seen` is new. Three Hebrew texts are out of `tabs_preserve_native_advances_and_cursor`, which expected the wrong order. |
| `src/window.rs` | The window takes no part in a drag of files that the app has begun itself (`is_own_drag`): it refuses them, and GPUI hears nothing of it. Upstream would take them back in as files from outside. The drag itself is in `crates/app/src/platform/drag_out`. |
| `src/platform.rs`, `src/own_drag.rs` (new) | While such a drag waits for the button to come up or for Escape, `run_foreground_task` leaves the mouse and the keyboard in the queue (`keep_input_for_drag`). Upstream handles all input itself once tasks have run for 10 ms, so the drag would not hear of it. `handle_message` lets the app handle a message like the main loop does, keys included. Should the drain ever get `WM_QUIT`, it posts it again for the main loop; on Windows 11 a peek with `PM_QS_INPUT` does not return it, so this is only a guard. |
| `Cargo.toml` | The feature `Win32_Graphics_Direct2D_Common` of `windows`, for the picture of a glyph. |

Not solved: in a text of several rows that is read from right to left, the rows come in the wrong order, and in text fields the caret and the selection stand in the wrong place in such text. Both are decided in `gpui-pre` itself.

Test only with `cargo test direct_write`: a test of upstream, `test_clipboard`, writes to the real clipboard.

When `gpui-pre` moves to another version, take the new crate and apply the changes again, or drop this copy if upstream does both.
