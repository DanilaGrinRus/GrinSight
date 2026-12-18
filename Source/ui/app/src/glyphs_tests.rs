//! 0.5.3 (D7): signs outside the letters (box drawing «╙╓», a heart, a smile)
//! typed with Alt and the number pad get into a message and are drawn.

use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};
use slint::platform::{Key, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, PhysicalSize, SharedString};

slint::slint! {
    #[edition = "1.19"]
    import "../fonts/InterGrinSight-Regular.ttf";
    import "../fonts/Inter-Regular.otf";
    import "../fonts/WalletCJK.otf";
    import "../fonts/DejaVuSansMono.ttf";
    import { Settings } from "../ui/theme.slint";
    export component GlyphProbe inherits Window {
        in property <string> family;
        in property <string> shown;
        in-out property <string> typed;
        width: 400px;
        height: 120px;
        background: #ffffff;
        default-font-family: root.family;
        out property <length> text-width: sample.preferred-width;
        sample := Text { x: 0px; y: 0px; width: 400px; height: 60px; text: root.shown; color: #000000; font-size: 30px; }
        field := TextInput { x: 0px; y: 60px; width: 400px; height: 60px; text <=> root.typed; color: #000000; font-size: 30px; }
        public function focus-field() { field.focus(); }
        out property <string> app-family: Settings.font-family;
    }
}

fn ink(window: &MinimalSoftwareWindow, rows: std::ops::Range<usize>) -> usize {
    let (width, height) = (400usize, 120usize);
    let mut frame = vec![PremultipliedRgbaColor::default(); width * height];
    window.request_redraw();
    window.draw_if_needed(|renderer| { renderer.render(&mut frame, width); });
    frame[rows.start * width..rows.end * width].iter().filter(|p| p.red < 128 && p.alpha > 0).count()
}

#[test]
fn signs_typed_with_alt_are_kept_and_drawn() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process("glyphs_tests::signs_typed_with_alt_are_kept_and_drawn")? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let probe = GlyphProbe::new()?;
    window.set_size(PhysicalSize::new(400, 120));
    probe.show()?;
    assert_eq!(probe.get_app_family().as_str(), "Inter GrinSight");
    probe.set_family(probe.get_app_family());
    let width_of = |text: &str| {
        probe.set_shown(text.into());
        probe.get_text_width()
    };
    let zeros = width_of("0.000000000");
    assert!(zeros > 0.0);
    for amount in ["1.111111111", "9.876543210", "8.888888888"] {
        assert!((width_of(amount) - zeros).abs() < 1.0, "unstable amount width for {amount}");
    }
    assert!(width_of("iii") < width_of("WWW"), "letters must remain proportional");
    let mut report = Vec::new();
    let mut fine = true;
    for family in [probe.get_app_family().to_string(), "Inter".into(), "Segoe UI".into(), "Wallet CJK".into()] {
        probe.set_family(family.as_str().into());
        for sign in ["╙╓", "═╬", "☺♥", "→"] {
            probe.set_shown(sign.into());
            probe.set_typed("".into());
            let drawn = ink(&window, 0..60);
            report.push(format!("{family}/{sign}: {drawn}"));
            if drawn == 0 && family != "Segoe UI" { fine = false; }
        }
    }
    // Alt held, then the sign, as Windows gives it after Alt and the number pad
    probe.set_family(probe.get_app_family());
    probe.invoke_focus_field();
    let alt = SharedString::from(Key::Alt);
    window.window().dispatch_event(WindowEvent::KeyPressed { text: alt.clone() });
    window.window().dispatch_event(WindowEvent::KeyPressed { text: "╙".into() });
    window.window().dispatch_event(WindowEvent::KeyReleased { text: "╙".into() });
    window.window().dispatch_event(WindowEvent::KeyReleased { text: alt });
    window.window().dispatch_event(WindowEvent::KeyPressed { text: "╓".into() });
    window.window().dispatch_event(WindowEvent::KeyReleased { text: "╓".into() });
    let typed_ink = ink(&window, 60..120);
    report.push(format!("typed {:?}: {typed_ink}", probe.get_typed().as_str()));
    if probe.get_typed().as_str() != "╙╓" || typed_ink == 0 { fine = false; }
    assert!(fine, "{}", report.join("; "));
    Ok(())
}
