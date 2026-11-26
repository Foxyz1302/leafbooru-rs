#![recursion_limit = "2048"]

use std::rc::Rc;

use gpui_kit::assets::Assets;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{WindowExt, v_virtual_list};
use gpui_kit::component::VirtualListScrollHandle;
use gpui_kit::base::StyledExt;
use gpui_kit::*;

struct Probe {
    name: Entity<InputState>,
    password: Entity<InputState>,
    echoed: SharedString,
    scroll: VirtualListScrollHandle,
    item_sizes: Rc<Vec<Size<Pixels>>>,
}

impl Probe {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Type a tag here"));
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Password")
                .masked(true)
        });
        cx.subscribe(
            &name,
            |this, _state, _event: &InputEvent, cx| {
                let value = this.name.read(cx).value();
                this.echoed = format!("typed: {value}").into();
                cx.notify();
            },
        )
        .detach();
        let mut item_sizes = Vec::new();
        for i in 0..120 {
            let height = 36.0 + (i % 7) as f32 * 9.0;
            item_sizes.push(size(px(560.0), px(height)));
        }
        Self {
            name,
            password,
            echoed: "typed:".into(),
            scroll: VirtualListScrollHandle::new(),
            item_sizes: Rc::new(item_sizes),
        }
    }

    fn open_dialog(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.open_dialog(cx, |dialog, _, _| {
            dialog.title("Settings").child(
                div()
                    .v_flex()
                    .gap_2()
                    .child("Offline synthetic fixture settings")
                    .child("Source: Fixtures"),
            )
        });
    }
}

impl Render for Probe {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let items = self.item_sizes.clone();
        div()
            .id("probe-root")
            .v_flex()
            .size_full()
            .bg(rgb(0x181818))
            .text_color(rgb(0xeeeeee))
            .p_4()
            .gap_3()
            .child(div().text_xl().child("gpui-kit probe"))
            .child(Input::new(&self.name))
            .child(Input::new(&self.password))
            .child(self.echoed.clone())
            .child(
                div()
                    .id("probe-button")
                    .w(px(180.0))
                    .child(
                        Button::new("open-dialog")
                            .primary()
                            .label("Settings")
                            .on_click(cx.listener(Self::open_dialog)),
                    ),
            )
            .child(
                div()
                    .id("probe-row")
                    .w(px(560.0))
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(0x333333))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(0x4f6f8f)))
                    .on_click(cx.listener(|_, _, _, cx| cx.notify()))
                    .child("Clickable row with hover + pointer cursor"),
            )
            .child(
                div()
                    .v_flex()
                    .w(px(600.0))
                    .h(px(260.0))
                    .border_1()
                    .border_color(rgb(0x555555))
                    .child(
                        v_virtual_list(
                            cx.entity(),
                            "probe-list",
                            items,
                            move |_, range, _, _| {
                                range
                                    .map(|index| {
                                        div()
                                            .id(index)
                                            .px_3()
                                            .py_1()
                                            .border_b_1()
                                            .border_color(rgb(0x333333))
                                            .child(format!("synthetic item {index}"))
                                    })
                                    .collect::<Vec<_>>()
                            },
                        )
                        .track_scroll(&self.scroll)
                        .size_full(),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Holder {
        field: Entity<InputState>,
    }

    impl Render for Holder {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            Input::new(&self.field)
        }
    }

    #[test]
    fn typed_text_reaches_the_input() {
        let mut app = gpui_kit::TestApp::new();
        let mut window = app.open_window(|window, cx| Holder {
            field: cx.new(|cx| InputState::new(window, cx).masked(true)),
        });
        window.update(|holder, window, cx| {
            let focus = holder.field.read(cx).focus_handle().clone();
            window.focus(&focus, cx);
        });
        window.simulate_input("synthetic-tag");
        let value = window.read(|holder, cx| holder.field.read(cx).value().to_string());
        assert_eq!(value, "synthetic-tag");
        let geometry = window.read(|holder, cx| holder.field.read(cx).text_bounds());
        assert!(geometry.is_some());
    }
}

fn main() {
    #[cfg(target_os = "linux")]
    let app = gpui_kit::platform::linux(WindowingModes::X11).with_assets(Assets);
    #[cfg(not(target_os = "linux"))]
    let app = gpui_kit::application().with_assets(Assets);
    app.run(move |cx| {
        gpui_kit::init(cx);
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Probe::new(window, cx))
        })
        .expect("open window");
    });
}
