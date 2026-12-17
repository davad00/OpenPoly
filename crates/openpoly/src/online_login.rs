//! Poliigon account bar for the Online page: log in through the browser
//! (`log_in_with_website`: `/initiate/login`, then poll `/validate/login`
//! every 2 s for up to 5 min, like `poll_login_with_website_success`), show
//! the logged-in user and plan, log out. The token itself never reaches
//! the UI; `openpoly_online` keeps it in the OS credential store.
//!
//! Email/password login (`log_in`, `POST /login`) uses an email field and a
//! masked password field; the password is cleared after every attempt.
use crate::text_input::TextInput;
use gpui::{AppContext, Context, Entity, IntoElement, MouseButton, ParentElement, Render, Styled, Task, Window, div, prelude::*, px};
use openpoly_online::{AccountStatus, OnlineLibrary};
use std::sync::Arc;
use std::time::Duration;

use crate::rename_dialog::button;
use crate::theme;

const POLL_INTERVAL: Duration = Duration::from_secs(2);
const POLL_ATTEMPTS: u32 = 150;

/// Emitted when the login state changes, so the owner can refresh asset
/// details (watermark, default file options).
#[derive(Debug, Clone)]
pub enum OnlineLoginEvent {
    Changed(AccountStatus),
}

impl gpui::EventEmitter<OnlineLoginEvent> for OnlineLogin {}

pub struct OnlineLogin {
    online: Arc<dyn OnlineLibrary>,
    status: AccountStatus,
    waiting_for_browser: bool,
    busy: bool,
    error: Option<String>,
    task: Option<Task<()>>,
    email: Entity<TextInput>,
    password: Entity<TextInput>,
}

impl OnlineLogin {
    pub fn new(online: Arc<dyn OnlineLibrary>, cx: &mut Context<Self>) -> Self {
        let email = cx.new(|cx| TextInput::new("Email", cx));
        let password = cx.new(|cx| {
            let mut t = TextInput::new("Password", cx);
            t.set_masked(true, cx);
            t
        });
        let mut this = Self { status: online.account_status(), online, waiting_for_browser: false, busy: false, error: None, task: None, email, password };
        this.refresh(cx);
        this
    }

    pub fn status(&self) -> &AccountStatus {
        &self.status
    }

    fn set_status(&mut self, status: AccountStatus, cx: &mut Context<Self>) {
        self.status = status.clone();
        cx.emit(OnlineLoginEvent::Changed(status));
        cx.notify();
    }

    /// Re-reads the stored login (user name and plan come from `/me`).
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.status.logged_in {
            return;
        }
        let online = self.online.clone();
        self.task = Some(cx.spawn(async move |this, cx| {
            let status = cx.background_spawn(async move { online.refresh_account() }).await;
            let _ = this.update(cx, |this, cx| this.set_status(status, cx));
        }));
    }

    pub fn start_login(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        let online = self.online.clone();
        self.task = Some(cx.spawn(async move |this, cx| {
            let start = {
                let online = online.clone();
                cx.background_spawn(async move { online.start_website_login() }).await
            };
            let login = match start {
                Ok(login) => login,
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        this.busy = false;
                        this.error = Some(err.to_string());
                        cx.notify();
                    });
                    return;
                }
            };
            let url = login.login_url.clone();
            let _ = this.update(cx, |this, cx| {
                this.waiting_for_browser = true;
                cx.open_url(&url);
                cx.notify();
            });
            let mut result = Err("The browser login timed out. Try again.".to_string());
            for _ in 0..POLL_ATTEMPTS {
                cx.background_executor().timer(POLL_INTERVAL).await;
                let online = online.clone();
                let login = login.clone();
                match cx.background_spawn(async move { online.check_website_login(&login) }).await {
                    Ok(None) => continue,
                    Ok(Some(status)) => {
                        result = Ok(status);
                        break;
                    }
                    Err(err) => {
                        result = Err(err.to_string());
                        break;
                    }
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                this.waiting_for_browser = false;
                match result {
                    Ok(status) => this.set_status(status, cx),
                    Err(err) => {
                        this.error = Some(err);
                        cx.notify();
                    }
                }
            });
        }));
        cx.notify();
    }

    /// `log_in` with the typed email and password.
    pub fn login_with_password(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let email = self.email.read(cx).text();
        let password = self.password.read(cx).text();
        self.password.update(cx, |p, cx| p.set_text("", cx));
        if email.trim().is_empty() || password.is_empty() {
            self.error = Some("Enter your Poliigon email and password.".into());
            cx.notify();
            return;
        }
        self.busy = true;
        self.error = None;
        let online = self.online.clone();
        self.task = Some(cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { online.login(&email, &password) }).await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match r {
                    Ok(status) => this.set_status(status, cx),
                    Err(err) => {
                        this.error = Some(err.to_string());
                        cx.notify();
                    }
                }
            });
        }));
        cx.notify();
    }

    /// Dropping the polling task stops it.
    pub fn cancel_login(&mut self, cx: &mut Context<Self>) {
        self.task = None;
        self.busy = false;
        self.waiting_for_browser = false;
        cx.notify();
    }

    pub fn logout(&mut self, cx: &mut Context<Self>) {
        let online = self.online.clone();
        self.busy = true;
        self.task = Some(cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { online.logout() }).await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                if let Err(err) = r {
                    this.error = Some(err.to_string());
                }
                this.set_status(AccountStatus::default(), cx);
            });
        }));
        cx.notify();
    }
}

impl Render for OnlineLogin {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut row = div().flex().flex_row().items_center().gap(px(10.)).text_size(px(13.));
        if !self.online.is_enabled() {
            return row;
        }
        if self.status.logged_in {
            let who = self.status.user_name.clone().unwrap_or_else(|| "Poliigon account".into());
            let plan = self.status.subscription.clone().unwrap_or_default();
            row = row
                .child(div().text_color(theme::text()).child(format!("Logged in as {who}")))
                .child(div().text_color(theme::text_secondary()).child(plan))
                .child(button("Log out", false).on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.logout(cx))));
        } else if self.waiting_for_browser {
            row = row
                .child(div().text_color(theme::text_secondary()).child("Finish logging in in your browser…"))
                .child(button("Cancel", false).on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.cancel_login(cx))));
        } else {
            row = row
                .child(div().text_color(theme::text_secondary()).child("Log in to Poliigon to download assets"))
                .child(div().w(px(200.)).child(self.email.clone()))
                .child(div().w(px(160.)).child(self.password.clone()))
                .child(button(if self.busy { "Logging in…" } else { "Log in" }, true).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.login_with_password(cx)),
                ))
                .child(button("Log in with browser", false).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.start_login(cx)),
                ));
        }
        if let Some(err) = &self.error {
            row = row.child(div().text_color(theme::error_text()).child(err.clone()));
        }
        row
    }
}
