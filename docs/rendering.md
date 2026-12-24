# Window rendering

Dark uses a solid #121212 surface by default. In Liquid Glass mode the Win32 window requests [Desktop Acrylic](https://learn.microsoft.com/en-us/windows/win32/api/dwmapi/ne-dwmapi-dwm_systembackdrop_type) on supported Windows 11 builds. DWM owns the backdrop. A dark, premultiplied surface over it keeps brighter foreground pixels solid. The top-level window has no opacity animation. A native text field has its own opaque drawing surface. The fallback is solid charcoal when composition or transparency is unavailable, high contrast is active, or the slider is zero.

The renderer reuses its DIB and fonts. List clipping includes partial rows. Wheel easing uses elapsed time and the [Windows wheel setting](https://learn.microsoft.com/en-us/windows/win32/inputdev/wm-mousewheel). Fractional movement is retained between precision events. Only the menu rectangle is saved for blending while opening and closing. The UI thread waits for messages after motion finishes.

## Alternatives considered

[DirectComposition](https://learn.microsoft.com/en-us/windows/win32/directcomp/directcomposition-portal) supports independent layer animation. [Direct2D](https://learn.microsoft.com/en-us/windows/win32/direct2d/direct2d-overview) offers accelerated drawing and text integration. Either would require additional device or surface lifetime management for this renderer. Neither was benchmarked here.

[window-vibrancy](https://github.com/tauri-apps/window-vibrancy) provides Rust wrappers under MIT or Apache-2.0. Its maintainers document resizing issues for some Windows versions and effects. Existing windows-sys DWM bindings cover the selected effect. No new crate or custom refraction pass was required.
