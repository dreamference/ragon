//! The sign-in step (specs/DREAMFERENCE_AUTH.md §8): the screen Codex's onboarding shows while its
//! sign-in widget is at the picker, drawn here and reached through patch `0038`.
//!
//! The picker uses numbered lines, arrows or the number, and Enter. Lines 1 and 2
//! open this module's forms (sign in, create an account on the primary); lines 3 and 4 hand back to
//! Codex's device-code flow and key entry. Company sign-in uses the same device-code flow. A password grant goes to the node's gate, which forwards
//! it to the primary; its tokens are written with `codex_login::save_auth` and every registered
//! auth manager reloads them, after which Codex's onboarding continues with its next step.
//!
//! [`Screen`] is pure (keys in, a [`Step`] out); the hooks the patch calls ([`key`], [`paste`],
//! [`typing`], [`render`], [`register`]) hold one screen in a static, since the launcher, the TUI
//! and its embedded app-server share one process.

use std::path::{Path, PathBuf};

use super::strings::{self, Key};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use anyhow::Context as _;

use base64::Engine as _;
use codex_login::{AuthDotJson, AuthManager};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Widget, Wrap};

/// What the hooks return to Codex's widget: the key is not ours.
pub const NOT_MINE: u8 = 0;
/// The key was handled here.
pub const HANDLED: u8 = 1;
/// Line 3 was chosen: Codex's device-code flow.
pub const DEVICE_CODE: u8 = 2;
/// Line 4 was chosen: Codex's API-key entry.
pub const API_KEY: u8 = 3;
/// The user is signed in and has read the result: the step is complete.
pub const DONE: u8 = 4;

/// The client id a password grant names; the gate accepts any.
pub const CLIENT_ID: &str = "ragon";

const WRONG: &str = "Wrong username or password.";
const TAKEN: &str = "That username is taken.";
const BAD_NAME: &str = "Usernames are 1-32 letters, digits, '.', '_' or '-'.";

/// The node the launcher resolved, as [`super::start`] found it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Node {
    /// The gate's base URL.
    pub gate: String,
    /// The node's display name.
    pub node_name: String,
    /// The primary's display name (the node's own on a primary).
    pub primary_name: String,
    /// The id of the primary the grant is sent to; empty when the node did not say.
    pub primary_id: String,
    /// The pinned CA of an HTTPS gate.
    pub ca: Option<PathBuf>,
    /// Codex's home, where the tokens are written.
    pub codex_home: PathBuf,
    /// The home was used before accounts existed: the upgrade note is shown (§8.1).
    pub upgrade: bool,
    /// The node has no account yet and the launcher runs on it: the screen opens at the create
    /// form for its first account (§8.6).
    pub first: bool,
    /// Start a terminal client directly in the username and password form.
    pub client_password_first: bool,
    /// The accounts service does not allow making a password account here.
    pub hide_create_account: bool,
    /// The accounts service has an active company provider.
    pub company: bool,
}

/// What a grant asks of the primary.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grant {
    /// The username, as typed less surrounding blanks.
    pub username: String,
    /// The password exactly as typed: never trimmed, possibly empty.
    pub password: String,
    /// Create the account first.
    pub create: bool,
    /// The new password of a must-change sign-in.
    pub new_password: Option<String>,
}

/// Which form is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// Username, Password.
    SignIn,
    /// Username, Password, Confirm password.
    Create,
    /// New, Confirm, for the sign-in that was refused until the password changes.
    Change(Grant),
}

/// A form: its kind, its fields and the focused one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Form {
    /// Which form.
    pub kind: Kind,
    /// The typed values, in the order the labels list them.
    pub fields: Vec<String>,
    /// The focused field.
    pub focus: usize,
}

/// What the screen shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum View {
    /// The upgrade note (§8.1).
    Note,
    /// The four lines.
    Pick,
    /// A form being filled in.
    Form(Form),
    /// "Continue without a password?" for the create form.
    AskEmpty(Form),
    /// The grant is on its way.
    Working(Form),
    /// The accounts server could not be reached; "r" sends again.
    Offline(Form),
    /// Signed in; Enter continues.
    Welcome {
        /// Who signed in.
        user: String,
        /// The account just created is the primary's first, and so its admin.
        admin: bool,
    },
    /// Handed back to Codex.
    Done(String),
}

/// What a key asks of the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Not this screen's key: Codex handles it.
    Pass,
    /// Handled; draw again.
    Redraw,
    /// Codex's device-code flow.
    DeviceCode,
    /// Codex's API-key entry.
    ApiKey,
    /// The step is complete.
    Done,
    /// Send this grant; the view is already [`View::Working`].
    Send(Grant),
}

/// How a grant ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Signed in; `admin` when the account was just created as the primary's admin.
    Signed {
        /// The account's role is admin and it was created by this grant.
        admin: bool,
    },
    /// Wrong username or password.
    Wrong,
    /// The username exists.
    Taken,
    /// The password must change first.
    MustChange,
    /// The accounts server is down or the gate unreachable.
    Unreachable,
    /// Anything else, with the text to show.
    Failed(String),
}

/// The tokens of a successful grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tokens {
    /// The id token (a JWT).
    pub id_token: String,
    /// The access token.
    pub access_token: String,
    /// The refresh token.
    pub refresh_token: String,
}

/// The sign-in screen's state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Screen {
    /// The node's display name.
    pub node_name: String,
    /// The primary's display name.
    pub primary_name: String,
    /// The current view.
    pub view: View,
    /// The highlighted line of the picker, zero-based.
    pub highlight: usize,
    /// The error under the form or the picker.
    pub error: Option<String>,
    /// The node was in use before accounts existed.
    pub upgrade: bool,
    /// The node has no account yet: the create form is for its first (§8.6).
    pub first: bool,
    client_password_first: bool,
    hide_create_account: bool,
    company: bool,
    sign_in_form: Option<Form>,
}

/// `[A-Za-z0-9._-]{1,32}`, the store's rule.
pub fn valid_username(name: &str) -> bool {
    (1..=32).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// The body of a password grant (accounts_oauth.py `password_grant`).
pub fn grant_body(grant: &Grant, machine: &str) -> serde_json::Value {
    let mut body = serde_json::json!({
        "grant_type": "password",
        "client_id": CLIENT_ID,
        "username": grant.username,
        "password": grant.password,
        "machine": machine,
    });
    if grant.create {
        body["create"] = serde_json::Value::Bool(true);
    }
    if let Some(new) = &grant.new_password {
        body["new_password"] = serde_json::Value::String(new.clone());
    }
    body
}

/// Reads the token endpoint's answer: the tokens, or how the grant failed.
pub fn classify(status: u16, body: &str) -> Result<Tokens, Outcome> {
    let json: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let text = |key: &str| json.get(key).and_then(serde_json::Value::as_str).map(str::to_string);
    if (200..300).contains(&status) {
        return match (text("id_token"), text("access_token"), text("refresh_token")) {
            (Some(id_token), Some(access_token), Some(refresh_token)) => Ok(Tokens { id_token, access_token, refresh_token }),
            _ => Err(Outcome::Failed(strings::t(Key::NoTokens).to_string())),
        };
    }
    if matches!(status, 502..=504) {
        return Err(Outcome::Unreachable);
    }
    let description = text("error_description").unwrap_or_default();
    Err(match text("error").as_deref() {
        Some("invalid_grant") => Outcome::Wrong,
        Some("password_change_required") => Outcome::MustChange,
        Some("accounts_unavailable") => Outcome::Unreachable,
        Some("invalid_request") if description.ends_with("already exists.") => Outcome::Taken,
        _ if !description.is_empty() => Outcome::Failed(description),
        _ => Outcome::Failed(strings::fmt(Key::ServerAnswered, &[&status.to_string()])),
    })
}

/// The claims of a JWT, unverified (the gate signed it; this only reads it for display).
pub fn claims(jwt: &str) -> serde_json::Value {
    let payload = jwt.split('.').nth(1).unwrap_or_default();
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// The account's role, from the id token's auth claim.
pub fn role(id_token: &str) -> String {
    claims(id_token)["https://api.openai.com/auth"]["chatgpt_plan_type"].as_str().unwrap_or_default().to_string()
}

/// `auth.json`'s entry for the tokens, as Codex's own browser login writes it.
pub fn auth_entry(tokens: &Tokens) -> anyhow::Result<AuthDotJson> {
    Ok(serde_json::from_value(super::token_entry(&tokens.id_token, &tokens.access_token, &tokens.refresh_token))?)
}

/// Whether a password may go to this gate: HTTPS, or plain HTTP to this machine.
pub fn may_send(gate: &str) -> bool {
    if gate.starts_with("https://") {
        return true;
    }
    gate.starts_with("http://") && matches!(super::node_label(gate).as_str(), "127.0.0.1" | "localhost" | "::1")
}

/// A home in use before accounts: it has sessions or history.
pub fn used_before(codex_home: &Path) -> bool {
    codex_home.join("history.jsonl").exists() || std::fs::read_dir(codex_home.join("sessions")).is_ok_and(|mut dir| dir.next().is_some())
}

impl Form {
    fn new(kind: Kind) -> Self {
        let count = if matches!(kind, Kind::Create) { 3 } else { 2 };
        Self { kind, fields: vec![String::new(); count], focus: 0 }
    }

    /// The field labels.
    pub fn labels(&self) -> Vec<&'static str> {
        match self.kind {
            Kind::SignIn => vec![strings::t(Key::FieldUsername), strings::t(Key::FieldPassword)],
            Kind::Create => vec![strings::t(Key::FieldUsername), strings::t(Key::FieldPassword), strings::t(Key::FieldConfirmPassword)],
            Kind::Change(_) => vec![strings::t(Key::FieldNewPassword), strings::t(Key::FieldConfirm)],
        }
    }

    fn masked(&self, field: usize) -> bool {
        !matches!(self.kind, Kind::SignIn | Kind::Create) || field > 0
    }

    /// Who the form signs in.
    pub fn user(&self) -> String {
        match &self.kind {
            Kind::Change(grant) => grant.username.clone(),
            _ => self.fields[0].trim().to_string(),
        }
    }

    fn clear_passwords(&mut self) {
        let change = matches!(self.kind, Kind::Change(_));
        for (index, field) in self.fields.iter_mut().enumerate() {
            if change || index > 0 {
                field.clear();
            }
        }
        self.focus = if change { 0 } else { 1 };
    }
}

impl Screen {
    /// A screen for the node: at the create form for a node's first account, at the note on an
    /// upgrade, at the picker otherwise.
    pub fn new(node: &Node) -> Self {
        Self {
            node_name: node.node_name.clone(),
            primary_name: node.primary_name.clone(),
            view: if node.first {
                View::Form(Form::new(Kind::Create))
            } else if node.client_password_first {
                View::Form(Form::new(Kind::SignIn))
            } else if node.upgrade {
                View::Note
            } else {
                View::Pick
            },
            highlight: if node.first { 1 } else { 0 },
            error: None,
            upgrade: node.upgrade,
            first: node.first,
            client_password_first: node.client_password_first,
            hide_create_account: node.hide_create_account,
            company: node.company,
            sign_in_form: None,
        }
    }

    /// The text being typed is a form's: printable keys are text, not Codex's quit or select keys.
    pub fn typing(&self) -> bool {
        matches!(self.view, View::Form(_))
    }

    /// Handles one key press.
    pub fn key(&mut self, key: KeyEvent) -> Step {
        if key.modifiers == KeyModifiers::CONTROL
            && key.code == KeyCode::Char('u')
            && let View::Form(form) = &mut self.view
        {
            form.fields[form.focus].clear();
            return Step::Redraw;
        }
        if key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
            return Step::Pass;
        }
        let code = key.code;
        match std::mem::replace(&mut self.view, View::Pick) {
            View::Note => {
                self.view = if code == KeyCode::Enter { View::Pick } else { View::Note };
                Step::Redraw
            }
            View::Pick => self.pick_key(code),
            View::Form(form) => self.form_key(form, code),
            View::AskEmpty(form) => match code {
                KeyCode::Char('y' | 'Y') | KeyCode::Enter => self.send(form),
                KeyCode::Char('n' | 'N') | KeyCode::Esc => {
                    self.view = View::Form(form);
                    Step::Redraw
                }
                _ => {
                    self.view = View::AskEmpty(form);
                    Step::Redraw
                }
            },
            View::Working(form) => {
                self.view = View::Working(form);
                Step::Redraw
            }
            View::Offline(form) => match code {
                KeyCode::Char('r' | 'R') | KeyCode::Enter => self.send(form),
                KeyCode::Esc => {
                    self.error = None;
                    self.view = View::Form(form);
                    Step::Redraw
                }
                _ => {
                    self.view = View::Offline(form);
                    Step::Redraw
                }
            },
            View::Welcome { user, admin } => {
                if code == KeyCode::Enter {
                    self.view = View::Done(user);
                    Step::Done
                } else {
                    self.view = View::Welcome { user, admin };
                    Step::Redraw
                }
            }
            View::Done(user) => {
                self.view = View::Done(user);
                Step::Pass
            }
        }
    }

    fn picker_offers(&self, line: usize) -> bool {
        match line {
            1 => !self.hide_create_account,
            4 => self.company,
            _ => true,
        }
    }

    fn sign_in_form(&mut self) -> View {
        View::Form(self.sign_in_form.take().unwrap_or_else(|| Form::new(Kind::SignIn)))
    }

    fn pick_key(&mut self, code: KeyCode) -> Step {
        let chosen = match code {
            KeyCode::Esc if self.client_password_first => {
                self.view = self.sign_in_form();
                return Step::Redraw;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if let Some(line) = (0..self.highlight).rev().find(|line| self.picker_offers(*line)) {
                    self.highlight = line;
                }
                None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if let Some(line) = (self.highlight + 1..5).find(|line| self.picker_offers(*line)) {
                    self.highlight = line;
                }
                None
            }
            KeyCode::Char('1' | 'y') => Some(0),
            KeyCode::Char('2' | 'n') => Some(1),
            KeyCode::Char('3') => Some(2),
            KeyCode::Char('4') => Some(3),
            KeyCode::Char('5') => Some(4),
            KeyCode::Enter => Some(self.highlight),
            _ => None,
        };
        let Some(line) = chosen.filter(|line| self.picker_offers(*line)) else {
            return Step::Redraw;
        };
        self.highlight = line;
        self.error = None;
        match line {
            0 => self.view = self.sign_in_form(),
            1 => self.view = View::Form(Form::new(Kind::Create)),
            2 | 4 => return Step::DeviceCode,
            _ => return Step::ApiKey,
        }
        Step::Redraw
    }

    fn form_key(&mut self, mut form: Form, code: KeyCode) -> Step {
        let last = form.fields.len() - 1;
        match code {
            KeyCode::Esc => {
                self.error = None;
                if self.client_password_first && matches!(form.kind, Kind::SignIn) {
                    form.clear_passwords();
                    self.sign_in_form = Some(form);
                    self.highlight = 0;
                }
                return Step::Redraw;
            }
            KeyCode::Char(c) => form.fields[form.focus].push(c),
            KeyCode::Backspace => {
                form.fields[form.focus].pop();
            }
            KeyCode::Tab | KeyCode::Down => form.focus = (form.focus + 1).min(last),
            KeyCode::BackTab | KeyCode::Up => form.focus = form.focus.saturating_sub(1),
            KeyCode::Enter if form.focus < last => form.focus += 1,
            KeyCode::Enter => return self.submit(form),
            _ => {}
        }
        self.view = View::Form(form);
        Step::Redraw
    }

    fn submit(&mut self, mut form: Form) -> Step {
        let user = form.user();
        let error = match &form.kind {
            Kind::SignIn | Kind::Create if !valid_username(&user) => Some((BAD_NAME, 0)),
            Kind::Create if form.fields[1] != form.fields[2] => Some((strings::t(Key::PasswordMismatch), 1)),
            Kind::Change(_) if form.fields[0] != form.fields[1] => Some((strings::t(Key::PasswordMismatch), 0)),
            _ => None,
        };
        if let Some((text, focus)) = error {
            self.error = Some(text.to_string());
            form.focus = focus;
            self.view = View::Form(form);
            return Step::Redraw;
        }
        if matches!(form.kind, Kind::Create) && form.fields[1].is_empty() {
            self.view = View::AskEmpty(form);
            return Step::Redraw;
        }
        self.send(form)
    }

    fn send(&mut self, form: Form) -> Step {
        let grant = match &form.kind {
            Kind::SignIn | Kind::Create => Grant {
                username: form.user(),
                password: form.fields[1].clone(),
                create: matches!(form.kind, Kind::Create),
                new_password: None,
            },
            Kind::Change(grant) => Grant { new_password: Some(form.fields[0].clone()), ..grant.clone() },
        };
        self.error = None;
        self.view = View::Working(form);
        Step::Send(grant)
    }

    /// Takes a pasted text into the focused field; a name of several lines is refused.
    pub fn paste(&mut self, text: &str) -> bool {
        let View::Form(form) = &mut self.view else { return false };
        let text = text.trim_end_matches(['\r', '\n']);
        if !form.masked(form.focus) && text.contains(['\r', '\n']) {
            self.error = Some(BAD_NAME.to_string());
            return true;
        }
        form.fields[form.focus].push_str(text);
        true
    }

    /// Applies a grant's outcome to the form it came from.
    pub fn apply(&mut self, grant: &Grant, outcome: Outcome) {
        let mut form = match std::mem::replace(&mut self.view, View::Pick) {
            View::Working(form) | View::Offline(form) | View::Form(form) | View::AskEmpty(form) => form,
            other => {
                self.view = other;
                return;
            }
        };
        self.error = None;
        self.view = match outcome {
            Outcome::Signed { admin } => View::Welcome { user: grant.username.clone(), admin },
            Outcome::MustChange => View::Form(Form::new(Kind::Change(Grant { new_password: None, ..grant.clone() }))),
            Outcome::Unreachable => {
                self.error = Some(format!(
                    "{} cannot reach its accounts server {}. Try again or ask the node's admin.",
                    self.node_name, self.primary_name
                ));
                View::Offline(form)
            }
            Outcome::Wrong | Outcome::Taken | Outcome::Failed(_) => {
                self.error = Some(match outcome {
                    Outcome::Wrong => WRONG.to_string(),
                    Outcome::Taken => TAKEN.to_string(),
                    Outcome::Failed(text) => text,
                    _ => unreachable!(),
                });
                match &form.kind {
                    Kind::Create if self.error.as_deref() == Some(TAKEN) => form.focus = 0,
                    _ => form.clear_passwords(),
                }
                View::Form(form)
            }
        };
    }

    /// The lines the screen draws where there is room for them.
    pub fn lines(&self) -> Vec<Line<'static>> {
        self.lines_in(usize::MAX)
    }

    /// The lines for a terminal of `width` columns: a field takes one row and shows its end.
    fn lines_in(&self, width: usize) -> Vec<Line<'static>> {
        let mut lines: Vec<Line<'static>> = Vec::new();
        let mut title = format!("  Sign in to {}", self.node_name);
        if self.primary_name != self.node_name {
            title.push_str(&format!(" (accounts kept by {})", self.primary_name));
        }
        match &self.view {
            View::Note => {
                lines.push(Line::from(format!(
                    "  Ragon now has accounts. Sign in or create one on {}; your repositories and settings are unchanged. {}",
                    self.node_name,
                    strings::t(Key::PhonesPairAgain)
                )));
                lines.push("".into());
                lines.push(press("to continue"));
            }
            View::Pick => {
                lines.push(title.into());
                lines.push("".into());
                let items = [
                    (strings::fmt(Key::SignInTitle, &[&self.primary_name]), strings::t(Key::SignInHint).to_string()),
                    (strings::fmt(Key::CreateTitle, &[&self.primary_name]), strings::t(Key::CreateHint).to_string()),
                    (strings::t(Key::DeviceTitle).to_string(), strings::t(Key::DeviceHint).to_string()),
                    (strings::t(Key::ApiKeyTitle).to_string(), strings::t(Key::ApiKeyHint).to_string()),
                    (strings::t(Key::CompanySignIn).to_string(), strings::t(Key::DeviceHint).to_string()),
                ];
                for (index, (text, description)) in items.into_iter().enumerate() {
                    if !self.picker_offers(index) {
                        continue;
                    }
                    if index == self.highlight {
                        lines.push(Line::from(vec![format!("> {}. ", index + 1).cyan().dim(), text.cyan()]));
                        lines.push(Line::from(format!("     {description}")).fg(Color::Cyan).add_modifier(Modifier::DIM));
                    } else {
                        lines.push(format!("  {}. {text}", index + 1).into());
                        lines.push(Line::from(format!("     {description}")).style(Style::default().add_modifier(Modifier::DIM)));
                    }
                    if !self.client_password_first && !self.company {
                        lines.push("".into());
                    }
                }
                lines.push(press("to continue"));
                if self.client_password_first {
                    lines.push(format!("  {}", strings::t(Key::BackToPassword)).dim().into());
                }
            }
            View::Form(form) | View::AskEmpty(form) | View::Working(form) | View::Offline(form) => {
                if self.first && matches!(form.kind, Kind::Create) {
                    lines.push(format!("  {} {}", strings::fmt(Key::FirstAccount, &[&self.primary_name]), strings::t(Key::PhonesPairAgain)).into());
                    lines.push("".into());
                }
                lines.push(match &form.kind {
                    Kind::SignIn => title.into(),
                    Kind::Create => format!("  Create an account on {}", self.primary_name).into(),
                    Kind::Change(grant) => format!("  Set a new password for {}", grant.username).into(),
                });
                lines.push("".into());
                for (index, label) in form.labels().iter().enumerate() {
                    let value = &form.fields[index];
                    let shown = if form.masked(index) { "•".repeat(value.chars().count()) } else { value.clone() };
                    let focused = index == form.focus && matches!(self.view, View::Form(_));
                    let caret = if focused { "> " } else { "  " };
                    let label = format!("{caret}{label}: ");
                    let shown = end_of(shown, width.saturating_sub(Line::raw(&label).width() + 1));
                    let line = Line::from(vec![label.into(), shown.into(), if focused { "█".dim() } else { "".into() }]);
                    lines.push(if focused { line.cyan() } else { line });
                }
                lines.push("".into());
                match self.view {
                    View::AskEmpty(_) => lines.push("  Continue without a password? (y/n)".into()),
                    View::Working(_) => lines.push(format!("  {}", strings::t(Key::SigningIn)).dim().into()),
                    View::Offline(_) => {
                        let after_escape = if self.client_password_first { " to edit your credentials" } else { " to go back" };
                        lines.push(Line::from(vec!["  Press ".dim(), "r".into(), " to try again, ".dim(), "Esc".into(), after_escape.dim()]));
                    }
                    _ => {
                        let mut help = vec!["  Press ".dim(), "Enter".into(), " to continue, ".dim(), "Tab".into()];
                        let other_ways = self.client_password_first && matches!(form.kind, Kind::SignIn);
                        if other_ways {
                            help.push(" for the next field".dim());
                        } else {
                            help.extend([" for the next field, ".dim(), "Esc".into(), " to go back".dim()]);
                        }
                        lines.push(Line::from(help));
                        if other_ways {
                            lines.push(format!("  {}", strings::t(Key::OtherSignInWays)).dim().into());
                        }
                    }
                }
            }
            View::Welcome { user, admin } => {
                lines.push(format!("✓ {}", strings::fmt(Key::SignedIn, &[&self.primary_name, user])).green().into());
                lines.push("".into());
                if *admin {
                    let mut text = format!(
                        "  You are the first user of {} and its admin. Others can create accounts at the login screen; /users manages them.",
                        self.primary_name
                    );
                    if self.upgrade || self.first {
                        text.push(' ');
                        text.push_str(strings::t(Key::PhonesPairAgain));
                    }
                    lines.push(text.into());
                    lines.push("".into());
                }
                lines.push(press("to continue"));
            }
            View::Done(user) => lines.push(format!("✓ {}", strings::fmt(Key::SignedIn, &[&self.primary_name, user])).green().into()),
        }
        if let Some(error) = &self.error {
            lines.push("".into());
            lines.push(format!("  {error}").red().into());
        }
        lines
    }
}

/// The end of `text` that fits into `width` columns, after a mark when something is left out.
fn end_of(text: String, width: usize) -> String {
    if Line::raw(&text).width() <= width {
        return text;
    }
    let mut left = width.saturating_sub(1);
    let start = text
        .char_indices()
        .rev()
        .take_while(|(at, c)| {
            let columns = Line::raw(&text[*at..*at + c.len_utf8()]).width();
            let fits = columns <= left;
            left = left.saturating_sub(columns);
            fits
        })
        .last()
        .map_or(text.len(), |(at, _)| at);
    format!("…{}", &text[start..])
}

/// How many rows of a form stay above a short `area`, so that its last line, the error, is in view
/// and the focused field too.
fn rows_above(lines: &[Line<'static>], area: Rect) -> u16 {
    let tall = Rect::new(0, 0, area.width, area.height.saturating_add(100));
    let mut whole = Buffer::empty(tall);
    Paragraph::new(lines.to_vec()).wrap(Wrap { trim: false }).render(tall, &mut whole);
    let used = |row: &u16| (0..tall.width).any(|column| whole[(column, *row)].symbol() != " ");
    let rows = (0..tall.height).rev().find(used).map_or(0, |last| last + 1);
    let above = rows.saturating_sub(area.height);
    let focused = (0..rows).find(|row| whole[(0, *row)].symbol() == ">");
    focused.map_or(above, |row| above.min(row))
}

fn press(what: &str) -> Line<'static> {
    Line::from(vec!["  Press ".dim(), "Enter".into(), format!(" {what}").dim()])
}

// ----- the hooks patch 0038 calls

static NODE: OnceLock<Node> = OnceLock::new();
static SCREEN: Mutex<Option<Screen>> = Mutex::new(None);
static MANAGERS: Mutex<Vec<Weak<AuthManager>>> = Mutex::new(Vec::new());

/// Records the node [`super::start`] resolved; the screen draws nothing without one.
pub fn set_node(node: Node) {
    let _ = NODE.set(node);
}

/// Registers an auth manager to reload after a sign-in (the embedded app-server's).
pub fn register(manager: &Arc<AuthManager>) {
    if let Ok(mut managers) = MANAGERS.lock() {
        managers.retain(|weak| weak.strong_count() > 0);
        managers.push(Arc::downgrade(manager));
    }
}

fn with<R>(f: impl FnOnce(&mut Screen) -> R) -> Option<R> {
    let node = NODE.get()?;
    let mut screen = SCREEN.lock().ok()?;
    Some(f(screen.get_or_insert_with(|| Screen::new(node))))
}

/// A key at Codex's picker (`picking`); returns one of the codes above.
pub fn key(picking: bool, key: KeyEvent, frame: impl Fn() + Send + 'static) -> u8 {
    if !picking {
        return NOT_MINE;
    }
    match with(|screen| screen.key(key)) {
        None | Some(Step::Pass) => NOT_MINE,
        Some(Step::Redraw) => HANDLED,
        Some(Step::DeviceCode) => DEVICE_CODE,
        Some(Step::ApiKey) => API_KEY,
        Some(Step::Done) => DONE,
        Some(Step::Send(grant)) => {
            let node = NODE.get().cloned().unwrap_or_default();
            std::thread::spawn(move || {
                let outcome = sign_in(&node, &grant);
                with(|screen| screen.apply(&grant, outcome));
                frame();
            });
            HANDLED
        }
    }
}

/// A paste at Codex's picker; true when a form took it.
pub fn paste(text: &str) -> bool {
    with(|screen| screen.paste(text)).unwrap_or(false)
}

/// A form has the focus.
pub fn typing() -> bool {
    with(|screen| screen.typing()).unwrap_or(false)
}

/// Draws the screen at Codex's picker (`picking`) or after a sign-in (`signed`); false leaves
/// the area to Codex.
pub fn render(picking: bool, signed: bool, area: Rect, buf: &mut Buffer) -> bool {
    if !(picking || signed) {
        return false;
    }
    let Some((lines, form)) = with(|screen| {
        if signed && !matches!(screen.view, View::Done(_)) {
            (vec![format!("✓ {}", strings::fmt(Key::SignedInOnly, &[&screen.primary_name])).green().into()], false)
        } else {
            let form = matches!(screen.view, View::Form(_) | View::AskEmpty(_) | View::Working(_) | View::Offline(_));
            (screen.lines_in(area.width.into()), form)
        }
    }) else {
        return false;
    };
    let above = if form && !area.is_empty() { rows_above(&lines, area) } else { 0 };
    Paragraph::new(lines).wrap(Wrap { trim: false }).scroll((above, 0)).render(area, buf);
    true
}

fn machine() -> String {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .or_else(|| std::env::var("HOSTNAME").ok())
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .map(|name| name.trim().to_string())
        .unwrap_or_default()
}

/// Sends the grant and, on success, writes the tokens and reloads every registered auth manager.
pub fn sign_in(node: &Node, grant: &Grant) -> Outcome {
    if !may_send(&node.gate) {
        return Outcome::Failed(strings::fmt(Key::PlainHttp, &[&node.node_name]));
    }
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
        return Outcome::Failed(strings::t(Key::CouldNotStart).to_string());
    };
    runtime.block_on(async {
        let Some(peer) = super::prove::session(&node.codex_home, &node.gate) else { return Outcome::Unreachable };
        if !peer.info().accounts || super::prove::environment_key().ok() != Some(None) { return Outcome::Unreachable }
        let bound = peer.binding();
        // Who is known to be somebody else is told so before anything is granted, as at a prompt.
        let stored = peer.entry(&node.codex_home);
        let name = stored.as_ref().and_then(|entry| entry.pointer("/tokens/id_token")?.as_str()).map(claims);
        let name = name.as_ref().and_then(|claims| claims["preferred_username"].as_str());
        if stored.is_some_and(|entry| entry.pointer("/tokens/access_token").is_none()) || name.is_some_and(|name| !name.eq_ignore_ascii_case(&grant.username)) {
            return Outcome::Failed(strings::fmt(Key::OtherAccount, &[&bound.primary_name]));
        }
        let Ok(request) = peer.request(reqwest::Method::POST, "/oauth/token") else { return Outcome::Unreachable };
        let Ok(response) = request.json(&grant_body(grant, &machine())).send().await else { return Outcome::Unreachable };
        let status = response.status().as_u16();
        let body = response.text().await.unwrap_or_default();
        let tokens = match classify(status, &body) {
            Ok(tokens) => tokens,
            Err(outcome) => return outcome,
        };
        match peer.save(&node.codex_home, Some(&bound), &super::token_entry(&tokens.id_token, &tokens.access_token, &tokens.refresh_token), false).await {
            Ok(true) => {}
            Ok(false) => return Outcome::Failed(strings::fmt(Key::OtherAccount, &[&bound.primary_name])),
            Err(error) => return Outcome::Failed(strings::fmt(Key::CouldNotSave, &[&error.to_string()])),
        }
        reload().await;
        Outcome::Signed { admin: grant.create && role(&tokens.id_token) == "admin" }
    })
}

/// Writes the tokens where Codex keeps them (the file store, the launcher's default), as the entry
/// of the primary the grant was sent to: what a token says of its primary is not proven. Codex's own
/// writer, which would replace all of an old one-entry file, serves a node that named no primary.
pub fn save(codex_home: &Path, primary_id: &str, tokens: &Tokens) -> anyhow::Result<()> {
    let node = NODE.get().context("Start a session at the primary before signing in.")?;
    let peer = super::prove::session(codex_home, &node.gate).context("The primary has not been confirmed.")?;
    anyhow::ensure!(peer.info().primary_id == primary_id, "The selected primary changed.");
    let bound = peer.binding();
    peer.install(codex_home, Some(&bound), &super::token_entry(&tokens.id_token, &tokens.access_token, &tokens.refresh_token), false)
}

/// Asks every registered auth manager to read the stored sign-in again.
pub async fn reload() {
    let managers: Vec<Arc<AuthManager>> =
        MANAGERS.lock().map(|managers| managers.iter().filter_map(Weak::upgrade).collect()).unwrap_or_default();
    for manager in managers {
        manager.reload().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client() -> Screen {
        Screen::new(&Node {
            node_name: "Primary".into(),
            primary_name: "Primary".into(),
            client_password_first: true,
            ..Node::default()
        })
    }

    fn key(screen: &mut Screen, code: KeyCode) -> Step {
        screen.key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn draw(screen: &Screen, width: u16, height: u16) -> Vec<String> {
        let area = Rect::new(0, 0, width, height);
        let mut buf = Buffer::empty(area);
        let lines = screen.lines_in(width.into());
        let above = rows_above(&lines, area);
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((above, 0))
            .render(area, &mut buf);
        (0..height)
            .map(|row| (0..width).map(|col| buf[(col, row)].symbol()).collect())
            .collect()
    }

    #[test]
    fn client_opens_the_password_form_with_other_ways_below() {
        let screen = client();
        assert!(screen.typing());
        let rows = draw(&screen, 80, 14);
        let password = rows.iter().position(|row| row.contains("Password:")).unwrap();
        let other = rows
            .iter()
            .position(|row| row.trim() == "Esc: other ways to sign in")
            .unwrap();
        assert!(password < other);
    }

    #[test]
    fn client_escape_opens_the_picker_and_returns_without_the_password() {
        let mut screen = client();
        assert!(screen.paste("typed-user"));
        key(&mut screen, KeyCode::Tab);
        assert!(screen.paste("typed-password"));
        key(&mut screen, KeyCode::Esc);
        assert!(matches!(screen.view, View::Pick));
        let picker = draw(&screen, 80, 18).join("\n");
        assert!(picker.contains("Sign in with a device code"));
        assert!(picker.contains("Provide your own API key"));
        assert!(picker.contains("Create an account on Primary"));

        key(&mut screen, KeyCode::Esc);
        let View::Form(form) = &screen.view else { panic!("expected the password form") };
        assert_eq!(form.kind, Kind::SignIn);
        assert_eq!(form.fields, ["typed-user", ""]);
    }

    #[test]
    fn picker_offers_company_and_hides_creation_when_the_primary_says_so() {
        let mut screen = Screen::new(&Node {
            company: true,
            hide_create_account: true,
            ..Node::default()
        });
        let picker = draw(&screen, 80, 18).join("\n");
        assert!(picker.contains("Sign in with company account"));
        assert!(!picker.contains("Create an account"));
        key(&mut screen, KeyCode::Char('2'));
        assert!(matches!(screen.view, View::Pick));
        key(&mut screen, KeyCode::Down);
        assert_eq!(screen.highlight, 2);
        assert!(matches!(key(&mut screen, KeyCode::Char('5')), Step::DeviceCode));
    }

    #[test]
    fn legacy_clients_start_at_the_picker_without_a_password_shortcut() {
        let mut screen = Screen::new(&Node::default());
        let picker = draw(&screen, 80, 18).join("\n");
        assert!(picker.contains("Sign in with a device code"));
        assert!(!picker.contains("Sign in with company account"));
        key(&mut screen, KeyCode::Esc);
        assert!(matches!(screen.view, View::Pick));
    }

    #[test]
    fn narrow_client_form_keeps_the_escape_hint_visible() {
        let screen = client();
        let rows = draw(&screen, 28, 8);
        assert!(rows.iter().any(|row| row.contains("Username:")));
        assert!(rows.iter().any(|row| row.contains("Password:")));
        assert!(rows.iter().any(|row| row.trim() == "Esc: other ways to sign in"));
    }
}
