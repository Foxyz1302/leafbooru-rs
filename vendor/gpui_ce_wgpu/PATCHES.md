# gpui_ce_wgpu patches

Based on gpui_ce_wgpu 0.3.0 (crates.io).

1. **Non-blocking present mode on Android.** The surface config defaulted to
   FIFO. Android now prefers Mailbox, then Immediate, before falling back to
   FIFO. (On the test phone Mailbox is offered and selected; the UI stayed at
   ~34 fps, so present mode was not the limiter — see docs/14.)
2. **Diagnostic log** of the offered/chosen present mode on Android.
3. **MSAA experiment**: `path_sample_count` is forced to 1 on Android (4x MSAA
   over a 3.3 MP surface is a large fill-rate cost). Measured no change; keep
   for mobile budget unless edges look bad.

All are cfg-gated to Android; desktop behavior is unchanged. Re-check on
upgrade and remove if upstream gains the same options.

4. **Texture surfaces on Android.** `surfaces.rs` selected
   `surfaces/unsupported.rs` for Android; the `linux/freebsd` texture path
   (downcast a `wgpu::Texture` and sample RGBA) is exactly what software video
   needs. Added `target_os = "android"` to the same cfg gates as Linux.
