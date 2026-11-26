use gpui_kit::component::input::{AnyInputState, Input, InputState};
use gpui_kit::*;

struct Holder {
    field: Entity<InputState>,
}

impl Render for Holder {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        Input::new(&self.field)
    }
}

fn main() {
    let mut app = gpui_kit::TestApp::new();
    app.update(|cx| gpui_kit::init(cx));
    let mut window = app.open_window(|window, cx| Holder {
        field: cx.new(|cx| InputState::new(window, cx).placeholder("tag").masked(true)),
    });
    window.update(|holder, window, cx| {
        let focus = holder.field.read(cx).focus_handle(cx).clone();
        focus.focus(window, cx);
    });
    window.simulate_input("synthetic-tag");
    let value = window.read(|holder, cx| holder.field.read(cx).value().to_string());
    let geometry = window.read(|holder, cx| holder.field.read(cx).text_bounds().is_some());
    let display = window.read(|holder, cx| {
        AnyInputState::Input(holder.field.clone())
            .value(cx)
            .to_string()
    });
    println!("TYPED={value}");
    println!("DISPLAY_VALUE={display}");
    println!("CARET_GEOMETRY={geometry}");
}
