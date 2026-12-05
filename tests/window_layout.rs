#![cfg(windows)]

use std::rc::Rc;

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, StandardListViewItem, VecModel};

slint::include_modules!();

struct LayoutPlatform(Rc<MinimalSoftwareWindow>);

impl Platform for LayoutPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

#[test]
fn bypass_scrollbars_do_not_cover_wrapped_text() {
    let adapter = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(LayoutPlatform(adapter.clone()))).unwrap();
    let ui = ProxyWindow::new().unwrap();
    ui.show().unwrap();
    adapter.set_size(LogicalSize::new(760.0, 640.0));

    let empty = ui.window().take_snapshot().unwrap();
    // Full-width glyphs make any text drawn in the scrollbar gutter easy to detect.
    let bypass = "█".repeat(180);
    ui.set_windows_bypass(bypass.as_str().into());
    ui.set_no_proxy(bypass.into());
    let filled = ui.window().take_snapshot().unwrap();
    let stride = filled.width() as usize * 4;

    for editor_left in [266, 497] {
        let first_text_row = filled
            .as_bytes()
            .chunks_exact(stride)
            .zip(empty.as_bytes().chunks_exact(stride))
            .position(|(filled, empty)| {
                filled[(editor_left + 12) * 4..(editor_left + 36) * 4]
                    != empty[(editor_left + 12) * 4..(editor_left + 36) * 4]
            })
            .expect("bypass text is visible");
        let gutter = editor_left + 219 - 12 - 14..editor_left + 219 - 12;
        let has_text_in_gutter = filled
            .as_bytes()
            .chunks_exact(stride)
            .skip(first_text_row)
            .take(35)
            .any(|row| gutter.clone().any(|x| row[x * 4] < 100));
        assert!(
            !has_text_in_gutter,
            "scrollbar gutter contains text at x={editor_left}"
        );

        ui.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new((editor_left + 30) as f32, (first_text_row + 10) as f32),
            delta_x: 0.0,
            delta_y: -12.0,
        });
        let scrolled = ui.window().take_snapshot().unwrap();
        let start = (first_text_row + 4) * stride + (editor_left + 12) * 4;
        assert_ne!(
            &filled.as_bytes()[start..start + 48],
            &scrolled.as_bytes()[start..start + 48],
            "long bypass text can still scroll at x={editor_left}"
        );
    }
}

#[test]
fn applying_both_keeps_the_form_in_place_during_notification() {
    let adapter = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(LayoutPlatform(adapter.clone()))).unwrap();
    let ui = ProxyWindow::new().unwrap();
    ui.show().unwrap();
    ui.set_ready(true);
    ui.set_profiles(Rc::new(VecModel::from(vec![StandardListViewItem::from("本机代理")])).into());
    ui.set_selected(0);
    ui.set_windows_bypass("*.example.test;<local>".into());
    ui.set_no_proxy("localhost,127.0.0.1".into());
    ui.set_system_status("手动代理已关闭".into());
    ui.set_environment_status("未设置 HTTP(S)_PROXY".into());

    let weak = ui.as_weak();
    ui.on_apply_profile(move |scope| {
        assert_eq!(scope, ApplyScope::Both);
        let ui = weak.unwrap();
        ui.set_system_status("本机代理".into());
        ui.set_environment_status("本机代理".into());
        ui.set_message("已应用到系统代理和环境变量。已打开的终端可能需要重启。".into());
        ui.set_notifying(true);
    });

    for scale_factor in [1.0, 1.25, 1.5, 2.0] {
        ui.window()
            .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
        for (width, height) in [(760.0, 640.0), (940.0, 680.0)] {
            adapter.set_size(LogicalSize::new(width, height));
            ui.set_message("".into());
            let before = footer_top(&ui);

            ui.invoke_apply_profile(ApplyScope::Both);
            let pending = footer_top(&ui);
            ui.set_notifying(false);
            let after = footer_top(&ui);

            assert_eq!(
                (pending, after),
                (before, before),
                "at {width}×{height}, scale {scale_factor}"
            );
        }
    }
}

fn footer_top(ui: &ProxyWindow) -> u32 {
    let pixels = ui.window().take_snapshot().unwrap();
    // The footer and form share a vertical layout, so a moving footer resizes the form.
    let x = pixels.width() as usize / 2;
    pixels
        .as_bytes()
        .chunks_exact(pixels.width() as usize * 4)
        .enumerate()
        .skip(pixels.height() as usize / 2)
        .find(|(_, row)| row[x * 4..x * 4 + 4] == [232, 238, 251, 255])
        .map(|(y, _)| y as u32)
        .expect("status footer is visible")
}
