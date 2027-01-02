//! Fixed translations of CHAT SW-14.

use crate::WaitCode;

struct Lines {
    after_update: &'static str,
    after_reset: &'static str,
    ended: &'static str,
    back: &'static str,
    generic: &'static str,
}

const ENGLISH: Lines = Lines {
    after_update: "I cannot answer yet: after an update, you need to sign in to Ragon again on the computer this bridge runs on.",
    after_reset: "I cannot answer yet: your password was reset, so sign in to Ragon on the computer this bridge runs on with the password from your administrator.",
    ended: "I cannot answer yet: your sign-in has ended, so sign in to Ragon again on the computer this bridge runs on. If your password does not work, ask your administrator.",
    back: "I can answer again. Please send your question once more.",
    generic: "I cannot answer at the moment.",
};

const PORTUGUESE: Lines = Lines {
    after_update: "Ainda não posso responder: depois de uma atualização, precisa de iniciar sessão novamente no Ragon no computador onde esta ponte está a funcionar.",
    after_reset: "Ainda não posso responder: a sua palavra-passe foi redefinida. Inicie sessão no Ragon no computador onde esta ponte está a funcionar com a palavra-passe que o seu administrador lhe deu.",
    ended: "Ainda não posso responder: a sua sessão terminou. Inicie sessão novamente no Ragon no computador onde esta ponte está a funcionar. Se a sua palavra-passe não funcionar, fale com o seu administrador.",
    back: "Já posso responder novamente. Por favor, envie a sua pergunta mais uma vez.",
    generic: "De momento, não posso responder.",
};

const SPANISH: Lines = Lines {
    after_update: "Aún no puedo responder: tras una actualización, debes volver a iniciar sesión en Ragon en el equipo donde se ejecuta este puente.",
    after_reset: "Aún no puedo responder: se ha restablecido tu contraseña. Inicia sesión en Ragon en el equipo donde se ejecuta este puente con la contraseña que te dio tu administrador.",
    ended: "Aún no puedo responder: tu sesión ha terminado. Vuelve a iniciar sesión en Ragon en el equipo donde se ejecuta este puente. Si tu contraseña no funciona, consulta a tu administrador.",
    back: "Ya puedo responder de nuevo. Por favor, vuelve a enviar tu pregunta.",
    generic: "No puedo responder en este momento.",
};

const GERMAN: Lines = Lines {
    after_update: "Ich kann noch nicht antworten: Nach einem Update musst du dich auf dem Computer, auf dem diese Bridge läuft, erneut bei Ragon anmelden.",
    after_reset: "Ich kann noch nicht antworten: Dein Passwort wurde zurückgesetzt. Melde dich auf dem Computer, auf dem diese Bridge läuft, mit dem Passwort, das dir deine Administration gegeben hat, bei Ragon an.",
    ended: "Ich kann noch nicht antworten: Deine Sitzung ist beendet. Melde dich auf dem Computer, auf dem diese Bridge läuft, erneut bei Ragon an. Wenn dein Passwort nicht funktioniert, wende dich an deine Administration.",
    back: "Ich kann wieder antworten. Bitte sende deine Frage noch einmal.",
    generic: "Ich kann gerade nicht antworten.",
};

const FRENCH: Lines = Lines {
    after_update: "Je ne peux pas encore répondre : après une mise à jour, vous devez vous reconnecter à Ragon sur l’ordinateur où fonctionne cette passerelle.",
    after_reset: "Je ne peux pas encore répondre : votre mot de passe a été réinitialisé. Connectez-vous à Ragon sur l’ordinateur où fonctionne cette passerelle avec le mot de passe fourni par votre administrateur.",
    ended: "Je ne peux pas encore répondre : votre session a pris fin. Reconnectez-vous à Ragon sur l’ordinateur où fonctionne cette passerelle. Si votre mot de passe ne fonctionne pas, contactez votre administrateur.",
    back: "Je peux de nouveau répondre. Veuillez renvoyer votre question.",
    generic: "Je ne peux pas répondre pour le moment.",
};

const KOREAN: Lines = Lines {
    after_update: "아직 답변할 수 없습니다. 업데이트 후에는 이 브리지가 실행 중인 컴퓨터에서 Ragon에 다시 로그인해야 합니다.",
    after_reset: "아직 답변할 수 없습니다. 비밀번호가 재설정되었습니다. 이 브리지가 실행 중인 컴퓨터에서 관리자가 알려 준 비밀번호로 Ragon에 로그인해 주세요.",
    ended: "아직 답변할 수 없습니다. 세션이 종료되었습니다. 이 브리지가 실행 중인 컴퓨터에서 Ragon에 다시 로그인해 주세요. 비밀번호가 작동하지 않으면 관리자에게 문의해 주세요.",
    back: "이제 다시 답변할 수 있습니다. 질문을 한 번 더 보내 주세요.",
    generic: "지금은 답변할 수 없습니다.",
};

const CHINESE: Lines = Lines {
    after_update: "我暂时无法回答：更新后，你需要在运行此桥接程序的电脑上重新登录 Ragon。",
    after_reset: "我暂时无法回答：你的密码已重置，请在运行此桥接程序的电脑上使用管理员提供的密码登录 Ragon。",
    ended: "我暂时无法回答：你的登录会话已结束，请在运行此桥接程序的电脑上重新登录 Ragon。如果密码无法使用，请联系管理员。",
    back: "我现在可以回答了。请再发送一次你的问题。",
    generic: "我暂时无法回答。",
};

fn language(locale: &str) -> &str {
    locale
        .trim()
        .split(['-', '_', '.', '@'])
        .next()
        .unwrap_or_default()
}

fn locale_lines(locale: &str) -> Option<&'static Lines> {
    let language = language(locale);
    [
        ("en", &ENGLISH),
        ("pt", &PORTUGUESE),
        ("es", &SPANISH),
        ("de", &GERMAN),
        ("fr", &FRENCH),
        ("ko", &KOREAN),
        ("zh", &CHINESE),
    ]
    .into_iter()
    .find_map(|(code, lines)| language.eq_ignore_ascii_case(code).then_some(lines))
}

fn script_lines(text: &str, messenger_locale: Option<&str>) -> Option<&'static Lines> {
    let mut han = false;
    let mut japanese =
        messenger_locale.is_some_and(|locale| language(locale).eq_ignore_ascii_case("ja"));
    for character in text.chars() {
        match character {
            // Hangul syllables, jamo, compatibility jamo and halfwidth letters.
            '\u{1100}'..='\u{11ff}'
            | '\u{3131}'..='\u{318e}'
            | '\u{a960}'..='\u{a97c}'
            | '\u{ac00}'..='\u{d7a3}'
            | '\u{d7b0}'..='\u{d7fb}'
            | '\u{ffa0}'..='\u{ffdc}' => {
                return Some(&KOREAN);
            }
            // Kana distinguishes Japanese text that also contains Han.
            '\u{3041}'..='\u{3096}' | '\u{30a1}'..='\u{30fa}' | '\u{ff66}'..='\u{ff9d}' => {
                japanese = true;
            }
            // Han ideographs (including supplementary and compatibility characters).
            '\u{3400}'..='\u{4dbf}'
            | '\u{4e00}'..='\u{9fff}'
            | '\u{f900}'..='\u{fad9}'
            | '\u{20000}'..='\u{2a6df}'
            | '\u{2a700}'..='\u{2ee5f}'
            | '\u{2f800}'..='\u{2fa1d}'
            | '\u{30000}'..='\u{33479}' => han = true,
            _ => {}
        }
    }
    (han && !japanese).then_some(&CHINESE)
}

fn selected_lines(
    message: &str,
    messenger_locale: Option<&str>,
    node_locale: Option<&str>,
) -> &'static Lines {
    script_lines(message, messenger_locale)
        .or_else(|| messenger_locale.and_then(locale_lines))
        .or_else(|| node_locale.and_then(locale_lines))
        .unwrap_or(&ENGLISH)
}

/// Generic text for an allowed group question or a bridge without an account-bound key.
pub fn generic_line(
    message: &str,
    messenger_locale: Option<&str>,
    node_locale: Option<&str>,
) -> &'static str {
    selected_lines(message, messenger_locale, node_locale).generic
}

/// Choose by script, the messenger's locale, the node's locale, then English.
pub fn wait_line(
    code: WaitCode,
    message: &str,
    messenger_locale: Option<&str>,
    node_locale: Option<&str>,
) -> &'static str {
    let lines = selected_lines(message, messenger_locale, node_locale);
    match code {
        WaitCode::SignInAfterUpdate => lines.after_update,
        WaitCode::SignInAfterReset => lines.after_reset,
        WaitCode::SignInEnded => lines.ended,
    }
}

/// Recovery uses the node's locale or English, with no remembered message language.
pub fn back_line(node_locale: Option<&str>) -> &'static str {
    node_locale.and_then(locale_lines).unwrap_or(&ENGLISH).back
}
