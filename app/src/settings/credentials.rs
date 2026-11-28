//! Account fields, Gelbooru paste parsing, and the sign-in/out worker.

use std::sync::mpsc::{self, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent};
use gpui_kit::component::{Disableable, Theme};
use leafbooru_core::net_source::SourceCredentials;

use crate::model::SourceChoice;

use super::{section_heading, text_field, SettingsEvent, SettingsView, SAVE_DEBOUNCE};

const AUTH_POLL_INTERVAL: Duration = Duration::from_millis(50);

impl SettingsView {
    pub(super) fn credential_subscriptions(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe_in(
            &self.paste,
            window,
            |this, _state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.on_paste_changed(window, cx);
                }
            },
        ));
        for input in [
            &self.gelbooru_user,
            &self.gelbooru_key,
            &self.sankaku_user,
            &self.sankaku_key,
        ] {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                |this, _state, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.schedule_account_save(window, cx);
                    }
                },
            ));
        }
        subscriptions
    }

    fn account_values(&self, cx: &App) -> (String, String) {
        match self.choice {
            SourceChoice::Gelbooru => (
                self.gelbooru_user.read(cx).value().to_string(),
                self.gelbooru_key.read(cx).value().to_string(),
            ),
            SourceChoice::Sankaku => (
                self.sankaku_user.read(cx).value().to_string(),
                self.sankaku_key.read(cx).value().to_string(),
            ),
            SourceChoice::Fixture => (String::new(), String::new()),
        }
    }

    fn set_account_fields(
        &self,
        choice: SourceChoice,
        user: &str,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (user_input, key_input) = match choice {
            SourceChoice::Gelbooru => (&self.gelbooru_user, &self.gelbooru_key),
            SourceChoice::Sankaku => (&self.sankaku_user, &self.sankaku_key),
            SourceChoice::Fixture => return,
        };
        user_input.update(cx, |state, cx| state.set_value(user, window, cx));
        key_input.update(cx, |state, cx| state.set_value(key, window, cx));
    }

    /// Write the visible fields for the current source into the stored account
    /// without touching live credentials.
    pub(super) fn capture_account(&self, cx: &App) {
        let Some(kind) = self.choice.kind() else {
            return;
        };
        let (user, key) = self.account_values(cx);
        {
            let mut settings = self
                .model
                .settings
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let account = settings.account_mut(kind.id());
            account.user = user;
            account.key = key;
        }
        self.model.persist_settings();
    }

    fn on_paste_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.choice != SourceChoice::Gelbooru {
            return;
        }
        let text = self.paste.read(cx).value().trim().to_owned();
        if text.is_empty() {
            // Keep a successful parse confirmation if the box was cleared.
            if self.paste_hint.as_ref().is_some_and(|(_, ok)| !ok) {
                self.paste_hint = None;
            }
            cx.notify();
            return;
        }
        match SourceCredentials::from_gelbooru_paste(&text) {
            Some(credentials) => {
                self.gelbooru_user.update(cx, |state, cx| {
                    state.set_value(credentials.user.clone(), window, cx)
                });
                self.gelbooru_key.update(cx, |state, cx| {
                    state.set_value(credentials.key.clone(), window, cx)
                });
                self.paste_hint = Some((
                    format!("Parsed user_id {} and API key", credentials.user),
                    true,
                ));
                // Store the parsed pair. This deliberately does not sign in.
                self.model
                    .set_account(SourceChoice::Gelbooru, credentials.user, credentials.key);
                self.paste
                    .update(cx, |state, cx| state.set_value("", window, cx));
                self.auth_error = None;
                cx.notify();
            }
            None => {
                let mentions_fields = text.contains("api_key") || text.contains("user_id");
                self.paste_hint = mentions_fields.then(|| {
                    (
                        "Could not read both user_id and api_key from that text".to_owned(),
                        false,
                    )
                });
                cx.notify();
            }
        }
    }

    fn sign_in(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.signing_in || self.choice.kind().is_none() {
            return;
        }
        let (user, key) = self.account_values(cx);
        if user.trim().is_empty() || key.trim().is_empty() {
            self.auth_error = Some(if self.choice == SourceChoice::Gelbooru {
                "Enter a user ID and API key".to_owned()
            } else {
                "Enter a username and password".to_owned()
            });
            cx.notify();
            return;
        }

        // Persist the visible fields first; authenticate reads them from the
        // shared credentials this writes.
        self.model.set_account(self.choice, user, key);
        self.auth_error = None;
        self.signing_in = true;

        let model = Arc::clone(&self.model);
        let (tx, rx) = mpsc::channel();
        self.auth_rx = Some(rx);
        std::thread::spawn(move || {
            // `authenticate` is blocking and never logs credential values.
            let _ = tx.send(model.authenticate());
        });

        // Poll until the worker answers. 50 ms keeps the "Signing in…" state
        // responsive without spinning the foreground.
        self.auth_task = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(AUTH_POLL_INTERVAL).await;
                let done = this
                    .update_in(cx, |this, _, cx| this.poll_auth(cx))
                    .unwrap_or(true);
                if done {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn poll_auth(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(rx) = self.auth_rx.take() else {
            self.signing_in = false;
            return true;
        };
        match rx.try_recv() {
            Ok(Ok(())) => {
                self.signing_in = false;
                self.auth_error = None;
                self.capture_account(cx);
                self.model.persist_settings();
                cx.emit(SettingsEvent::SignedIn);
                cx.notify();
                true
            }
            Ok(Err(err)) => {
                // Never leave a half-started session looking authenticated.
                self.model.deauthenticate();
                self.signing_in = false;
                self.auth_error = Some(err);
                cx.notify();
                true
            }
            Err(TryRecvError::Empty) => {
                self.auth_rx = Some(rx);
                // Keep the status line animating.
                cx.notify();
                false
            }
            Err(TryRecvError::Disconnected) => {
                self.signing_in = false;
                self.auth_error = Some("Sign-in worker stopped".to_owned());
                cx.notify();
                true
            }
        }
    }

    fn sign_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.choice.kind().is_none() {
            return;
        }
        // Cancel the foreground poll; a late success from the worker is
        // cleared below after it resolves.
        self.auth_task = None;
        self.signing_in = false;
        self.auth_error = None;
        let pending = self.auth_rx.take();

        self.model.deauthenticate();
        self.model.clear_account(self.choice);

        self.set_account_fields(self.choice, "", "", window, cx);
        if self.choice == SourceChoice::Gelbooru {
            self.paste
                .update(cx, |state, cx| state.set_value("", window, cx));
            self.paste_hint = None;
        }
        // If a request was airborne it still completes and may mark the
        // session logged in; wait for it on a detached thread and clear it.
        if let Some(rx) = pending {
            let model = Arc::clone(&self.model);
            std::thread::spawn(move || {
                let _ = rx.recv();
                model.deauthenticate();
            });
        }
        cx.notify();
    }

    fn schedule_account_save(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.account_save_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(SAVE_DEBOUNCE).await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.capture_account(cx);
                cx.notify();
            });
        }));
    }

    fn actions_row(
        &self,
        theme: &Theme,
        mobile: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let busy = self.signing_in;
        let (status, status_color) = if busy {
            ("Signing in…".to_owned(), theme.primary)
        } else if let Some(err) = &self.auth_error {
            (err.clone(), theme.danger)
        } else if self.model.is_authenticated() {
            ("Signed in".to_owned(), theme.success)
        } else {
            ("Not signed in".to_owned(), theme.muted_foreground)
        };

        let sign_in = Button::new("settings-sign-in")
            .label(if busy { "Signing in…" } else { "Sign in" })
            .primary()
            .loading(busy)
            .min_h(px(40.))
            .disabled(busy)
            .on_click(cx.listener(|this, _, window, cx| this.sign_in(window, cx)));

        let sign_out = Button::new("settings-sign-out")
            .label("Sign out")
            .secondary()
            .min_h(px(40.))
            .disabled(busy)
            .on_click(cx.listener(|this, _, window, cx| this.sign_out(window, cx)));

        div()
            .flex()
            .gap_2()
            .items_center()
            .flex_wrap()
            .when(mobile, |row| row.flex_col().items_stretch())
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .text_sm()
                    .text_color(status_color)
                    .child(status),
            )
            .child(sign_in.when(mobile, |button| button.w_full()))
            .child(sign_out.when(mobile, |button| button.w_full()))
    }

    pub(super) fn account_section(
        &self,
        theme: &Theme,
        mobile: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut section = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(section_heading("ACCOUNT", theme.muted_foreground));

        match self.choice {
            SourceChoice::Fixture => {
                section = section.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("Fixtures are generated offline; no account is needed."),
                );
            }
            SourceChoice::Gelbooru => {
                let hint = self.paste_hint.as_ref().map(|(text, success)| {
                    let color = if *success {
                        theme.success
                    } else {
                        theme.muted_foreground
                    };
                    div().text_xs().text_color(color).child(text.clone())
                });
                let fields = div()
                    .flex()
                    .gap_3()
                    .when(mobile, |row| row.flex_col())
                    .child(text_field(
                        "User ID",
                        &self.gelbooru_user,
                        theme.muted_foreground,
                    ))
                    .child(text_field(
                        "API key",
                        &self.gelbooru_key,
                        theme.muted_foreground,
                    ));

                section = section
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("Paste API link"),
                            )
                            .child(Input::new(&self.paste).w_full().min_h(px(40.)))
                            .children(hint),
                    )
                    .child(fields)
                    .child(self.actions_row(theme, mobile, cx));
            }
            SourceChoice::Sankaku => {
                let fields = div()
                    .flex()
                    .gap_3()
                    .when(mobile, |row| row.flex_col())
                    .child(text_field(
                        "Username or email",
                        &self.sankaku_user,
                        theme.muted_foreground,
                    ))
                    .child(text_field(
                        "Password",
                        &self.sankaku_key,
                        theme.muted_foreground,
                    ));

                section = section
                    .child(fields)
                    .child(self.actions_row(theme, mobile, cx));
            }
        }
        section
    }
}
