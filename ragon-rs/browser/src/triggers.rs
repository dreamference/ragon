//! The mechanical triggers for submit, purchase, send, delete and grant (`BU17`, §§7.1, 7.3).
//!
//! The classifier reads only structural facts (a control's role and accessible name, a form's
//! action, a request's method, resource type and URL). It never reads page prose into a prompt.
//! Word matching is on whole tokens, so `postcode` is not `post`. Where several categories
//! match, purchase wins over delete, delete over grant, grant over send, and send over submit.

use crate::act_tools::{ActionTarget, PlannedAction};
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

/// Category named by words in a control's accessible name or a form action path.
pub fn classify_words(text: &str) -> Option<Category> {
    let lowered = text.to_lowercase();
    let toks = tokens(text);
    if has_word(&toks, &lowered, PURCHASE_WORDS) {
        return Some(Category::Purchase);
    }
    let cancel_account = toks.iter().any(|t| t == "cancel")
        && toks
            .iter()
            .any(|t| ACCOUNT_WORDS.iter().any(|word| t == word));
    if cancel_account || has_word(&toks, &lowered, DELETE_WORDS) {
        return Some(Category::Delete);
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
        return Some(Category::Grant);
    }
    if has_word(&toks, &lowered, SEND_WORDS) {
        return Some(Category::Send);
    }
    None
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
        "button" => {
            target.form_action.is_some() && matches!(input_type.as_deref(), None | Some("submit"))
        }
        _ => false,
    }
}

fn classify_target(target: &ActionTarget, submits: bool) -> Option<Category> {
    let mut found = classify_words(&target.accessible_name);
    if submits && let Some(action) = target.form_action.as_deref() {
        found = found.max(classify_words(&path_of(action)));
        if is_grant_endpoint(action) {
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
    let found = classify_action_on_controls(action);
    let activating = found.is_some()
        || matches!(action, PlannedAction::Click { target, .. } if is_clickable(target));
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

fn classify_action_on_controls(action: &PlannedAction) -> Option<Category> {
    match action {
        PlannedAction::Click { target, .. } => {
            if !is_clickable(target) {
                return None;
            }
            classify_target(target, is_submit_control(target))
        }
        PlannedAction::Type {
            submit: true,
            target,
            ..
        } => classify_target(target, true).or(Some(Category::Submit)),
        PlannedAction::Press {
            key,
            focused: Some(target),
        } => {
            let enter = matches!(key.as_str(), "Enter" | "NumpadEnter");
            let activate = enter || matches!(key.as_str(), "Space" | " ");
            let on_button = target.tag.eq_ignore_ascii_case("button")
                || matches!(target.role.to_ascii_lowercase().as_str(), "button" | "link");
            if enter && target.tag.eq_ignore_ascii_case("input") && target.form_action.is_some() {
                classify_target(target, true)
            } else if activate && on_button {
                classify_target(target, is_submit_control(target))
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
    }
}

/// The form fields (secret ones flagged for masking) an action's prompt may show.
pub fn action_fields(action: &PlannedAction) -> Vec<FormField> {
    match action {
        PlannedAction::Click { target, .. } | PlannedAction::Type { target, .. } => {
            target.form_fields.clone()
        }
        PlannedAction::Press {
            focused: Some(target),
            ..
        } => target.form_fields.clone(),
        _ => Vec::new(),
    }
}

/// The form's action URL and method for a planned action, resolved against `page_url`.
pub fn action_endpoint(action: &PlannedAction, page_url: &str) -> (String, String) {
    let target = match action {
        PlannedAction::Click { target, .. } | PlannedAction::Type { target, .. } => Some(target),
        PlannedAction::Press { focused, .. } => focused.as_ref(),
        _ => None,
    };
    let method = target
        .and_then(|t| t.form_method.clone())
        .unwrap_or_else(|| "GET".to_owned())
        .to_ascii_uppercase();
    let resolved = target
        .and_then(|t| t.form_action.as_deref())
        .and_then(|action| {
            Url::parse(page_url)
                .ok()
                .and_then(|base| base.join(action).ok())
        })
        .map(|u| u.to_string())
        .unwrap_or_else(|| page_url.to_owned());
    (method, resolved)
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
            form_action: action.map(str::to_owned),
            form_method: action.map(|_| "post".to_owned()),
            form_fields: Vec::new(),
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
}
