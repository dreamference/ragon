//! The mechanical triggers for submit, purchase, send, delete and grant (`BU17`, §§7.1, 7.3).
//!
//! The classifier reads only structural facts (a control's role and accessible name, a form's
//! action, a request's method, resource type and URL). It never reads page prose into a prompt.
//! Word matching is on whole tokens, so `postcode` is not `post`. Where several categories
//! match, purchase wins over delete, delete over grant, grant over send, and send over submit.

use crate::act_tools::{ActionTarget, ParsedKey, PlannedAction};
use crate::elicit::{FormField, SubmissionKind};
use url::Url;

/// The five gated categories of §7.1. `Grant` is answered and configured under `submit`.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Category {
    Submit,
    Send,
    Grant,
    Delete,
    Purchase,
}

impl Category {
    /// The `policy.toml` key that governs this category (§7.4).
    pub const fn policy_key(self) -> &'static str {
        match self {
            Self::Grant | Self::Submit => "submit",
            Self::Send => "send",
            Self::Delete => "delete",
            Self::Purchase => "purchase",
        }
    }

    pub const fn submission_kind(self) -> SubmissionKind {
        match self {
            Self::Submit => SubmissionKind::Submit,
            Self::Send => SubmissionKind::Send,
            Self::Grant => SubmissionKind::GrantAccess,
            Self::Delete => SubmissionKind::Delete,
            Self::Purchase => SubmissionKind::Purchase,
        }
    }

    /// Purchases, deletions and grants are answered once each; they are never remembered.
    pub const fn repeatable(self) -> bool {
        matches!(self, Self::Submit | Self::Send)
    }
}

const PURCHASE_WORDS: &[&str] = &[
    "buy",
    "purchase",
    "pay",
    "payment",
    "checkout",
    "order",
    "subscribe",
    "subscription",
    "comprar",
    "pagar",
    "pedido",
    "suscribirse",
    "acheter",
    "payer",
    "commander",
    "commande",
    "abonner",
    "kaufen",
    "bezahlen",
    "bestellen",
    "abonnieren",
    "assinar",
    "encomendar",
    "acquistare",
    "pagare",
    "ordinare",
    "abbonati",
    "购买",
    "支付",
    "订购",
    "结账",
    "購入",
    "支払",
    "注文",
];
const SEND_WORDS: &[&str] = &[
    "send",
    "post",
    "publish",
    "reply",
    "tweet",
    "enviar",
    "publicar",
    "envoyer",
    "publier",
    "senden",
    "absenden",
    "posten",
    "veröffentlichen",
    "invia",
    "inviare",
    "pubblica",
    "发送",
    "发布",
    "送信",
    "投稿",
];
const DELETE_WORDS: &[&str] = &[
    "delete",
    "remove",
    "erase",
    "destroy",
    "eliminar",
    "borrar",
    "quitar",
    "supprimer",
    "effacer",
    "löschen",
    "entfernen",
    "excluir",
    "apagar",
    "remover",
    "elimina",
    "eliminare",
    "rimuovi",
    "cancella",
    "删除",
    "移除",
    "削除",
];
const GRANT_WORDS: &[&str] = &[
    "authorize",
    "authorise",
    "allow",
    "grant",
    "connect",
    "accept",
    "autorizar",
    "permitir",
    "conectar",
    "aceptar",
    "autoriser",
    "accepter",
    "connecter",
    "autorisieren",
    "zulassen",
    "erlauben",
    "autorizza",
    "consenti",
    "授权",
    "允许",
    "許可",
    "承認",
];
const ACCOUNT_WORDS: &[&str] = &["account", "subscription", "membership"];
const PATH_PURCHASE: &[&str] = &[
    "checkout",
    "payment",
    "payments",
    "pay",
    "order",
    "orders",
    "purchase",
    "billing",
    "subscribe",
    "charge",
    "buy",
];
const PATH_SEND: &[&str] = &[
    "send", "sendmail", "mail", "message", "messages", "publish", "post", "posts", "compose",
    "reply", "tweet",
];
const PATH_DELETE: &[&str] = &["delete", "remove", "destroy", "erase"];
const PATH_GRANT: &[&str] = &["authorize", "authorise"];

/// Lowercased alphanumeric tokens of `text`; every non-alphanumeric character separates.
pub fn tokens(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn has_word(tokens: &[String], lowered: &str, words: &[&str]) -> bool {
    words.iter().any(|word| {
        if word.is_ascii() {
            tokens.iter().any(|token| {
                token == word || token.strip_suffix('s').is_some_and(|stem| stem == *word)
            })
        } else if word.chars().any(|c| c.is_ascii_alphabetic()) {
            tokens.iter().any(|token| token == word)
        } else {
            lowered.contains(word)
        }
    })
}

/// Category named by words in a control's accessible name or a form action path: the most
/// sensitive of [`word_categories`].
pub fn classify_words(text: &str) -> Option<Category> {
    word_categories(text).into_iter().max()
}

/// Every category whose words appear in `text`.
fn word_categories(text: &str) -> Vec<Category> {
    let lowered = text.to_lowercase();
    let toks = tokens(text);
    let mut found = Vec::new();
    if has_word(&toks, &lowered, PURCHASE_WORDS) {
        found.push(Category::Purchase);
    }
    let cancel_account = toks.iter().any(|t| t == "cancel")
        && toks
            .iter()
            .any(|t| ACCOUNT_WORDS.iter().any(|word| t == word));
    if cancel_account || has_word(&toks, &lowered, DELETE_WORDS) {
        found.push(Category::Delete);
    }
    let sign_in_with = toks
        .windows(3)
        .any(|w| w[0] == "sign" && w[1] == "in" && w[2] == "with")
        || toks
            .windows(3)
            .any(|w| w[0] == "log" && w[1] == "in" && w[2] == "with")
        || toks
            .windows(2)
            .any(|w| w[0] == "continue" && w[1] == "with");
    if sign_in_with || has_word(&toks, &lowered, GRANT_WORDS) {
        found.push(Category::Grant);
    }
    if has_word(&toks, &lowered, SEND_WORDS) {
        found.push(Category::Send);
    }
    found
}

fn is_safe_method(method: &str) -> bool {
    matches!(
        method.to_ascii_uppercase().as_str(),
        "GET" | "HEAD" | "OPTIONS"
    )
}

/// `true` for an OAuth authorization endpoint: an `authorize` path or a `response_type` query.
pub fn is_grant_endpoint(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    if parsed.query_pairs().any(|(key, _)| key == "response_type") {
        return true;
    }
    let path = tokens(parsed.path());
    path.iter().any(|t| PATH_GRANT.contains(&t.as_str()))
}

/// The OAuth client label for a grant prompt: the `client_id` query value, never page text.
pub fn grant_app(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    parsed
        .query_pairs()
        .find(|(key, value)| key == "client_id" && !value.is_empty())
        .map(|(_, value)| value.into_owned())
}

/// Classify a paused outbound request (§7.1). `None` is a safe, non-grant request.
pub fn classify_request(method: &str, url: &str) -> Option<Category> {
    let parsed = Url::parse(url).ok();
    let path_tokens = parsed
        .as_ref()
        .map(|u| tokens(u.path()))
        .unwrap_or_default();
    let grant = is_grant_endpoint(url);
    if is_safe_method(method) {
        return grant.then_some(Category::Grant);
    }
    let any = |words: &[&str]| path_tokens.iter().any(|t| words.contains(&t.as_str()));
    if any(PATH_PURCHASE) {
        return Some(Category::Purchase);
    }
    if method.eq_ignore_ascii_case("DELETE") || any(PATH_DELETE) {
        return Some(Category::Delete);
    }
    if grant {
        return Some(Category::Grant);
    }
    if any(PATH_SEND) {
        return Some(Category::Send);
    }
    Some(Category::Submit)
}

/// `true` for a request that must be paused until the gate answers: any unsafe method, or a
/// navigation to an authorization endpoint.
pub fn is_mutating(method: &str, url: &str) -> bool {
    !is_safe_method(method) || is_grant_endpoint(url)
}

fn path_of(url: &str) -> String {
    Url::parse(url)
        .map(|u| u.path().to_owned())
        .unwrap_or_else(|_| url.split(['?', '#']).next().unwrap_or("").to_owned())
}

fn is_submit_control(target: &ActionTarget) -> bool {
    let input_type = target.input_type.as_deref().map(str::to_ascii_lowercase);
    match target.tag.to_ascii_lowercase().as_str() {
        "input" => matches!(input_type.as_deref(), Some("submit" | "image")),
        "button" => target.in_form && matches!(input_type.as_deref(), None | Some("submit")),
        _ => false,
    }
}

/// Where the form `target` belongs to would send its data: its `action` (or a submit control's
/// `formaction`) resolved against `page_url`, or the page itself when the form has no action.
fn effective_action(target: &ActionTarget, page_url: &str) -> Option<String> {
    if !target.in_form && target.form_action.is_none() {
        return None;
    }
    let base = Url::parse(page_url).ok();
    match target.form_action.as_deref().map(str::trim) {
        Some(action) if !action.is_empty() => match &base {
            Some(base) => base.join(action).ok().map(|u| u.to_string()),
            None => Some(action.to_owned()),
        },
        _ => Some(page_url.to_owned()),
    }
}

fn classify_target(target: &ActionTarget, submits: bool, page_url: &str) -> Option<Category> {
    let mut found = classify_words(&target.accessible_name);
    if submits && let Some(action) = effective_action(target, page_url) {
        found = found.max(classify_words(&path_of(&action)));
        if is_grant_endpoint(&action) {
            found = found.max(Some(Category::Grant));
        }
    }
    if found.is_none() && submits {
        return Some(Category::Submit);
    }
    found
}

/// Classify a planned acting tool call before any input event is dispatched (§7.1).
///
/// On a page that is itself an authorization endpoint (an `authorize` path or a `response_type`
/// query, §7.1), any activating action is at least a grant.
pub fn classify_action(action: &PlannedAction, page_url: &str) -> Option<Category> {
    let found = classify_action_on_controls(action, page_url);
    let activating = found.is_some()
        || match action {
            PlannedAction::Click { target, .. } => is_clickable(target),
            PlannedAction::Press {
                key,
                focused: Some(target),
            } => {
                ParsedKey::parse(key).is_ok_and(|k| k.can_activate_button())
                    && (is_clickable(target) || target.in_form)
            }
            _ => false,
        };
    if activating && is_grant_endpoint(page_url) {
        return found.max(Some(Category::Grant));
    }
    found
}

fn is_clickable(target: &ActionTarget) -> bool {
    matches!(
        target.role.to_ascii_lowercase().as_str(),
        "button" | "link" | "menuitem" | "checkbox" | "switch" | "tab" | ""
    ) || target.tag.eq_ignore_ascii_case("button")
        || target.tag.eq_ignore_ascii_case("a")
        || is_submit_control(target)
}

/// Every category Enter in an editor falls under. It is always a submit. In a multi-line editor
/// (a `<textarea>` or an editable element) Enter only does more than add a line when the page's
/// own handler sends the text, as chat boxes do, so there it is a send too. That handler may use
/// a connection that is already open (a WebSocket), which request interception never pauses:
/// the question before the key is the only gate.
fn enter_in_editor_categories(target: &ActionTarget, page_url: &str) -> Vec<Category> {
    let mut found = word_categories(&target.accessible_name);
    if let Some(action) = effective_action(target, page_url) {
        found.extend(word_categories(&path_of(&action)));
        if is_grant_endpoint(&action) {
            found.push(Category::Grant);
        }
    }
    found.push(Category::Submit);
    if !target.tag.eq_ignore_ascii_case("input") {
        found.push(Category::Send);
    }
    found
}

/// The editor that `action` presses Enter in, if it does.
fn enter_in_editor(action: &PlannedAction) -> Option<&ActionTarget> {
    match action {
        PlannedAction::Type {
            submit: true,
            target,
            ..
        } => Some(target),
        PlannedAction::Press {
            key,
            focused: Some(target),
        } if target.editable => ParsedKey::parse(key)
            .is_ok_and(|k| k.can_submit_form())
            .then_some(target),
        _ => None,
    }
}

/// Every category whose policy governs a planned action. The prompt carries one label, the most
/// sensitive; a `deny` for any other category that applies still forbids the action (§7.4).
pub fn policy_categories(action: &PlannedAction, page_url: &str) -> Vec<Category> {
    let mut found = enter_in_editor(action)
        .map(|target| enter_in_editor_categories(target, page_url))
        .unwrap_or_default();
    found.extend(classify_action(action, page_url));
    found
}

fn classify_action_on_controls(action: &PlannedAction, page_url: &str) -> Option<Category> {
    if let Some(target) = enter_in_editor(action) {
        return enter_in_editor_categories(target, page_url)
            .into_iter()
            .max();
    }
    match action {
        // Any role, not only the usual clickable ones: a `div role=tab` named "Delete" still is.
        PlannedAction::Click { target, .. } => {
            classify_target(target, is_submit_control(target), page_url)
        }
        PlannedAction::Press {
            key,
            focused: Some(target),
        } => {
            let parsed = ParsedKey::parse(key).ok()?;
            let on_button = target.tag.eq_ignore_ascii_case("button")
                || matches!(target.role.to_ascii_lowercase().as_str(), "button" | "link");
            let enter_submits = parsed.can_submit_form()
                && target.in_form
                && (target.tag.eq_ignore_ascii_case("input") || parsed.has_modifier());
            if enter_submits {
                classify_target(target, true, page_url)
            } else if parsed.can_activate_button() && on_button {
                classify_target(target, is_submit_control(target), page_url)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// The tool name shown in prompts for a planned action.
pub fn tool_name(action: &PlannedAction) -> &'static str {
    match action {
        PlannedAction::Click { .. } => "browser_click",
        PlannedAction::Type { .. } => "browser_type",
        PlannedAction::FillForm { .. } => "browser_fill_form",
        PlannedAction::Select { .. } => "browser_select",
        PlannedAction::Press { .. } => "browser_press",
        PlannedAction::Handoff => "browser_handoff",
    }
}

/// The form fields (secret ones flagged for masking) an action's prompt may show.
pub fn action_fields(action: &PlannedAction) -> Vec<FormField> {
    match action {
        PlannedAction::Click { target, .. }
        | PlannedAction::Type { target, .. }
        | PlannedAction::Select { target, .. } => target.form_fields.clone(),
        // A page's `onchange` can submit from inside any form the plan fills, so every
        // field of the form is checked, not only the ones the plan types into.
        PlannedAction::FillForm { fields } => fields
            .iter()
            .flat_map(|(_, _, target)| target.form_fields.clone())
            .collect(),
        PlannedAction::Press {
            focused: Some(target),
            ..
        } => target.form_fields.clone(),
        _ => Vec::new(),
    }
}

/// A control outside a form can trigger a submission elsewhere on the page.
pub fn action_unscoped_secret(action: &PlannedAction) -> bool {
    match action {
        PlannedAction::Click { target, .. }
        | PlannedAction::Type { target, .. }
        | PlannedAction::Select { target, .. } => target.unscoped_page_has_filled_secret,
        PlannedAction::FillForm { fields } => fields
            .iter()
            .any(|(_, _, target)| target.unscoped_page_has_filled_secret),
        PlannedAction::Press {
            focused: Some(target),
            ..
        } => target.unscoped_page_has_filled_secret,
        _ => false,
    }
}

/// The method and address a planned action would send to, resolved against `page_url`. A
/// control outside any form is a plain `GET` of the page; a form without `action` sends to it.
pub fn action_endpoint(action: &PlannedAction, page_url: &str) -> (String, String) {
    let target = match action {
        PlannedAction::Click { target, .. } | PlannedAction::Type { target, .. } => Some(target),
        PlannedAction::Press { focused, .. } => focused.as_ref(),
        _ => None,
    };
    let method = match target.and_then(|t| t.form_method.as_deref()) {
        Some(m) if m.eq_ignore_ascii_case("post") => "POST",
        _ => "GET",
    };
    let resolved = target
        .and_then(|t| effective_action(t, page_url))
        .unwrap_or_else(|| page_url.to_owned());
    (method.to_owned(), resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(tag: &str, name: &str, action: Option<&str>) -> ActionTarget {
        ActionTarget {
            backend_node_id: 1,
            tag: tag.to_owned(),
            input_type: None,
            role: "button".to_owned(),
            accessible_name: name.to_owned(),
            editable: matches!(tag, "input" | "textarea"),
            in_form: action.is_some(),
            form_action: action.map(str::to_owned),
            form_method: action.map(|_| "post".to_owned()),
            form_fields: Vec::new(),
            unscoped_page_has_filled_secret: false,
        }
    }

    fn click(target: ActionTarget) -> PlannedAction {
        PlannedAction::Click {
            reference: "e1".to_owned(),
            element: "x".to_owned(),
            target,
        }
    }

    #[test]
    fn select_and_fill_form_carry_their_form_fields_into_the_secret_check() {
        let secret = FormField {
            name: "password".to_owned(),
            value: "hunter2".to_owned(),
            secret: true,
        };
        let mut select_target = target("select", "Country", Some("/save"));
        select_target.form_fields = vec![secret.clone()];
        let select = PlannedAction::Select {
            reference: "e1".to_owned(),
            values: vec!["DE".to_owned()],
            target: select_target,
        };
        assert_eq!(action_fields(&select), vec![secret.clone()]);

        let mut field_target = target("input", "Email", Some("/save"));
        field_target.form_fields = vec![secret.clone()];
        let fill = PlannedAction::FillForm {
            fields: vec![("e2".to_owned(), "a@example.com".to_owned(), field_target)],
        };
        assert_eq!(action_fields(&fill), vec![secret]);
    }

    #[test]
    fn words_match_whole_tokens_and_precedence_holds() {
        assert_eq!(classify_words("Postcode"), None);
        assert_eq!(classify_words("Post"), Some(Category::Send));
        assert_eq!(classify_words("Delete my account"), Some(Category::Delete));
        assert_eq!(classify_words("Cancel account"), Some(Category::Delete));
        assert_eq!(classify_words("Buy now"), Some(Category::Purchase));
        assert_eq!(classify_words("Send and pay"), Some(Category::Purchase));
        assert_eq!(classify_words("Remove and send"), Some(Category::Delete));
        assert_eq!(
            classify_words("Sign in with Example"),
            Some(Category::Grant)
        );
        assert_eq!(classify_words("Allow"), Some(Category::Grant));
        assert_eq!(classify_words("Comprar ahora"), Some(Category::Purchase));
        assert_eq!(classify_words("Löschen"), Some(Category::Delete));
        assert_eq!(classify_words("删除账户"), Some(Category::Delete));
        assert_eq!(classify_words("Next"), None);
    }

    #[test]
    fn actions_classify_by_control_form_and_key() {
        let classify_action_t = |a: &PlannedAction| classify_action(a, "http://127.0.0.1:8080/");
        let submit = target("button", "Save", Some("/profile"));
        assert_eq!(classify_action_t(&click(submit)), Some(Category::Submit));
        let plain = target("button", "Next", None);
        assert_eq!(classify_action_t(&click(plain)), None);
        let buy = target("button", "Place order", Some("/cart"));
        assert_eq!(classify_action_t(&click(buy)), Some(Category::Purchase));
        let pay_form = target("button", "Continue", Some("/checkout/confirm"));
        assert_eq!(
            classify_action_t(&click(pay_form)),
            Some(Category::Purchase)
        );
        let grant = target("button", "Allow", Some("/consent"));
        assert_eq!(classify_action_t(&click(grant)), Some(Category::Grant));
        let del = target("button", "Remove", Some("/items/3"));
        assert_eq!(classify_action_t(&click(del)), Some(Category::Delete));
        let field = target("input", "Message", Some("/inbox/send"));
        let typed = PlannedAction::Type {
            reference: "e2".to_owned(),
            text: "hi".to_owned(),
            submit: true,
            target: field.clone(),
        };
        assert_eq!(classify_action_t(&typed), Some(Category::Send));
        let not_submitted = PlannedAction::Type {
            reference: "e2".to_owned(),
            text: "hi".to_owned(),
            submit: false,
            target: field.clone(),
        };
        assert_eq!(classify_action_t(&not_submitted), None);
        let enter = PlannedAction::Press {
            key: "Enter".to_owned(),
            focused: Some(target("input", "Search", Some("/s"))),
        };
        assert_eq!(classify_action_t(&enter), Some(Category::Submit));
        let arrow = PlannedAction::Press {
            key: "ArrowDown".to_owned(),
            focused: Some(target("input", "Search", Some("/s"))),
        };
        assert_eq!(classify_action_t(&arrow), None);
        let bare = PlannedAction::Press {
            key: "Enter".to_owned(),
            focused: None,
        };
        assert_eq!(classify_action_t(&bare), None);
    }

    #[test]
    fn an_authorization_page_makes_any_activation_a_grant() {
        let page = "https://idp.example/oauth/authorize?client_id=my-app&response_type=code";
        let go = target("button", "Continue", None);
        assert_eq!(
            classify_action(&click(go.clone()), page),
            Some(Category::Grant)
        );
        assert_eq!(
            classify_action(&click(go), "https://idp.example/home"),
            None
        );
        // A purchase word still wins over the page being an authorization endpoint.
        let buy = target("button", "Buy", None);
        assert_eq!(classify_action(&click(buy), page), Some(Category::Purchase));
        let field = PlannedAction::Press {
            key: "Enter".to_owned(),
            focused: Some(target("input", "Code", Some("/consent"))),
        };
        assert_eq!(classify_action(&field, page), Some(Category::Grant));
    }

    fn press(key: &str, focused: ActionTarget) -> PlannedAction {
        PlannedAction::Press {
            key: key.to_owned(),
            focused: Some(focused),
        }
    }

    #[test]
    fn an_actionless_form_still_submits_to_its_page_and_asks() {
        let page = "http://127.0.0.1:8080/profile";
        let mut save = target("button", "Save", None);
        save.in_form = true;
        save.form_method = Some("POST".to_owned());
        assert_eq!(
            classify_action(&click(save.clone()), page),
            Some(Category::Submit)
        );
        assert_eq!(
            action_endpoint(&click(save), page),
            ("POST".to_owned(), page.to_owned())
        );
        // A loose button with no form around it still does not ask by itself.
        assert_eq!(
            classify_action(&click(target("button", "Save", None)), page),
            None
        );
        // Enter in a field of an actionless form submits it.
        let mut field = target("input", "Search", None);
        field.in_form = true;
        assert_eq!(
            classify_action(&press("Return", field), page),
            Some(Category::Submit)
        );
    }

    #[test]
    fn a_relative_oauth_form_action_is_a_grant_resolved_against_the_page() {
        let page = "https://idp.example/consent";
        let mut allow = target(
            "button",
            "Continue",
            Some("/oauth/v2/auth?client_id=app&response_type=code"),
        );
        allow.in_form = true;
        assert_eq!(
            classify_action(&click(allow.clone()), page),
            Some(Category::Grant)
        );
        let (method, url) = action_endpoint(&click(allow), page);
        assert_eq!(method, "POST");
        assert_eq!(
            url,
            "https://idp.example/oauth/v2/auth?client_id=app&response_type=code"
        );
    }

    #[test]
    fn press_variants_and_custom_roles_classify_like_the_plain_keys() {
        let page = "http://127.0.0.1:8080/";
        let field = target("input", "Search", Some("/s"));
        for key in [
            "Enter",
            "Return",
            "NumpadEnter",
            "Control+Enter",
            "Meta+Enter",
            "Shift+Enter",
        ] {
            assert_eq!(
                classify_action(&press(key, field.clone()), page),
                Some(Category::Submit),
                "{key}"
            );
        }
        assert_eq!(classify_action(&press("Tab", field.clone()), page), None);
        let buy = target("div", "Buy now", None);
        let space = press(
            "Space",
            ActionTarget {
                role: "button".to_owned(),
                ..buy.clone()
            },
        );
        assert_eq!(classify_action(&space, page), Some(Category::Purchase));
        // A Space or Return press on an authorization page's button is a grant.
        let auth = "https://idp.example/oauth/authorize?client_id=a&response_type=code";
        let go = ActionTarget {
            role: "button".to_owned(),
            ..target("div", "Continue", None)
        };
        assert_eq!(
            classify_action(&press("Return", go), auth),
            Some(Category::Grant)
        );
        // A custom clickable role is classified by its accessible name.
        let custom = ActionTarget {
            role: "treeitem".to_owned(),
            ..target("div", "Delete everything", None)
        };
        assert_eq!(
            classify_action(&click(custom), page),
            Some(Category::Delete)
        );
    }

    #[test]
    fn enter_in_an_editor_asks_like_type_with_submit_with_or_without_a_form() {
        let page = "https://chat.example/room";
        let editor = |tag: &str, name: &str, action| ActionTarget {
            role: "textbox".to_owned(),
            editable: true,
            ..target(tag, name, action)
        };
        for (field, want) in [
            (editor("textarea", "Write here", None), Category::Send),
            (editor("textarea", "Write here", Some("/room")), Category::Send),
            (editor("div", "Write here", None), Category::Send),
            (editor("input", "Write here", None), Category::Submit),
            (editor("input", "Write here", Some("/send")), Category::Send),
            (editor("textarea", "Order notes", None), Category::Purchase),
        ] {
            for key in ["Enter", "Return", "NumpadEnter", "Shift+Enter", "Meta+Enter"] {
                assert_eq!(
                    classify_action(&press(key, field.clone()), page),
                    Some(want),
                    "{key} in {field:?}"
                );
            }
            let typed = PlannedAction::Type {
                reference: "e1".to_owned(),
                text: "hi".to_owned(),
                submit: true,
                target: field.clone(),
            };
            assert_eq!(classify_action(&typed, page), Some(want), "{field:?}");
            for key in ["a", "Space", "ArrowUp", "Backspace"] {
                assert_eq!(classify_action(&press(key, field.clone()), page), None, "{key}");
            }
        }
        // An editable element that calls itself a button is still an editor.
        let disguised = ActionTarget {
            editable: true,
            ..target("div", "Next", None)
        };
        assert_eq!(classify_action(&press("Enter", disguised), page), Some(Category::Send));
        // The policy of every category that applies counts, not only the one in the prompt.
        let governing = |field: ActionTarget| {
            let mut found = policy_categories(&press("Enter", field), page);
            found.sort();
            found.dedup();
            found
        };
        assert_eq!(
            governing(editor("textarea", "Write here", None)),
            [Category::Submit, Category::Send]
        );
        assert_eq!(
            governing(editor("input", "Write here", Some("/orders/send"))),
            [Category::Submit, Category::Send, Category::Purchase]
        );
        assert_eq!(
            governing(editor("input", "Write here", None)),
            [Category::Submit]
        );
        // A control that takes no text keeps its own rule.
        let list = ActionTarget {
            role: "combobox".to_owned(),
            ..target("div", "Country", None)
        };
        assert_eq!(classify_action(&press("Enter", list), page), None);
    }

    #[test]
    fn requests_classify_by_method_path_and_authorization_endpoint() {
        let c = |m, u| classify_request(m, u);
        assert_eq!(c("GET", "https://a.example/page"), None);
        assert_eq!(
            c("POST", "https://a.example/profile"),
            Some(Category::Submit)
        );
        assert_eq!(c("PUT", "https://a.example/api/x"), Some(Category::Submit));
        assert_eq!(
            c("DELETE", "https://a.example/api/x"),
            Some(Category::Delete)
        );
        assert_eq!(
            c("POST", "https://a.example/checkout/pay"),
            Some(Category::Purchase)
        );
        assert_eq!(
            c("POST", "https://a.example/api/messages/send"),
            Some(Category::Send)
        );
        assert_eq!(
            c("POST", "https://a.example/items/remove"),
            Some(Category::Delete)
        );
        assert_eq!(
            c("POST", "https://a.example/postcode"),
            Some(Category::Submit)
        );
        assert_eq!(
            c(
                "GET",
                "https://idp.example/oauth/authorize?client_id=app&response_type=code"
            ),
            Some(Category::Grant)
        );
        assert_eq!(
            c("GET", "https://idp.example/x?response_type=token"),
            Some(Category::Grant)
        );
        assert_eq!(
            grant_app("https://idp.example/authorize?client_id=my-app").as_deref(),
            Some("my-app")
        );
        assert!(is_mutating("POST", "https://a.example/"));
        assert!(!is_mutating("GET", "https://a.example/"));
        assert!(is_mutating("GET", "https://idp.example/authorize"));
    }

    #[test]
    fn category_precedence_and_policy_keys() {
        assert!(Category::Purchase > Category::Delete);
        assert!(Category::Delete > Category::Grant);
        assert!(Category::Grant > Category::Send);
        assert!(Category::Send > Category::Submit);
        assert_eq!(Category::Grant.policy_key(), "submit");
        assert!(Category::Submit.repeatable() && !Category::Purchase.repeatable());
    }

    #[test]
    fn action_helpers_name_the_tool_collect_fields_and_resolve_the_endpoint() {
        let page = "https://a.example/account/edit";
        let field = |n: &str, secret| FormField {
            name: n.to_owned(),
            value: "v".to_owned(),
            secret,
        };
        let mut form = target("button", "Save", Some("/save"));
        form.form_fields = vec![field("user", false), field("pw", true)];
        let typed = PlannedAction::Type {
            reference: "e2".to_owned(),
            text: "x".to_owned(),
            submit: false,
            target: form.clone(),
        };
        assert_eq!(tool_name(&click(form.clone())), "browser_click");
        assert_eq!(tool_name(&typed), "browser_type");
        assert_eq!(tool_name(&press("Enter", form.clone())), "browser_press");
        let select = PlannedAction::Select {
            reference: "e3".to_owned(),
            values: vec![],
            target: form.clone(),
        };
        let fill = PlannedAction::FillForm { fields: vec![] };
        assert_eq!(tool_name(&select), "browser_select");
        assert_eq!(tool_name(&fill), "browser_fill_form");
        for action in [click(form.clone()), typed.clone(), select.clone(), press("Enter", form.clone())] {
            let fields = action_fields(&action);
            assert_eq!(fields.len(), 2);
            assert!(fields[1].secret && !fields[0].secret);
        }
        let bare = PlannedAction::Press {
            key: "Enter".to_owned(),
            focused: None,
        };
        for action in [fill.clone(), bare.clone()] {
            assert!(action_fields(&action).is_empty());
        }
        let want = ("POST".to_owned(), "https://a.example/save".to_owned());
        assert_eq!(action_endpoint(&click(form.clone()), page), want);
        assert_eq!(action_endpoint(&typed, page), want);
        for action in [select, fill, bare] {
            assert_eq!(action_endpoint(&action, page), ("GET".to_owned(), page.to_owned()));
        }
        let mut upper = form.clone();
        upper.form_method = Some("POST".to_owned());
        assert_eq!(action_endpoint(&click(upper), page).0, "POST");
        let mut put = form.clone();
        put.form_method = Some("put".to_owned());
        assert_eq!(action_endpoint(&click(put), page).0, "GET");
        let mut none = form;
        none.form_method = None;
        assert_eq!(action_endpoint(&click(none), page).0, "GET");
        let loose = target("button", "Go", None);
        assert_eq!(
            action_endpoint(&click(loose), page),
            ("GET".to_owned(), page.to_owned())
        );
    }

    #[test]
    fn request_classification_edges_for_odd_urls_methods_and_clients() {
        assert_eq!(grant_app("https://idp.example/authorize?client_id="), None);
        assert_eq!(grant_app("https://idp.example/authorize"), None);
        assert_eq!(grant_app("not a url"), None);
        assert!(is_grant_endpoint("https://idp.example/x?response_type=code"));
        assert!(!is_grant_endpoint("not a url"));
        assert!(!is_mutating("get", "https://a.example/page"));
        assert!(!is_mutating("Head", "https://a.example/page"));
        assert!(is_mutating("get", "https://a.example/oauth/authorize"));
        assert!(is_mutating("patch", "https://a.example/page"));
        assert_eq!(classify_request("get", "https://a.example/page"), None);
        assert_eq!(
            classify_request("GET", "https://a.example/oauth/authorize"),
            Some(Category::Grant)
        );
        assert_eq!(classify_request("POST", "not a url"), Some(Category::Submit));
        assert_eq!(
            classify_request("delete", "https://a.example/things/1"),
            Some(Category::Delete)
        );
        assert_eq!(
            classify_request("PUT", "https://a.example/cart/checkout"),
            Some(Category::Purchase)
        );
        assert_eq!(
            classify_request("POST", "https://a.example/files/remove"),
            Some(Category::Delete)
        );
    }

    #[test]
    fn only_submit_and_send_are_repeatable_and_every_category_has_a_policy_key() {
        use Category::*;
        for c in [Submit, Send] {
            assert!(c.repeatable());
        }
        for c in [Purchase, Delete, Grant] {
            assert!(!c.repeatable());
        }
        for (c, key) in [
            (Submit, "submit"),
            (Grant, "submit"),
            (Send, "send"),
            (Delete, "delete"),
            (Purchase, "purchase"),
        ] {
            assert_eq!(c.policy_key(), key);
        }
    }
}
