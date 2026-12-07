//! The fixed lines of the KakaoTalk and WeChat adapters: every line exists in all three languages,
//! and the language follows the script of the message.

use ragon_chat::lines::{Lang, Line, detect, pick, render};

fn all(code: &str) -> Vec<Line<'_>> {
    vec![
        Line::ConsentKakao,
        Line::ConsentWeChat,
        Line::ConsentWeCom,
        Line::Working,
        Line::Approval { request: "Run `ls`?", code },
        Line::ApprovalRecorded,
        Line::NothingPending,
        Line::NotPaired,
        Line::Paused { until: "14:05" },
        Line::Airgapped,
        Line::VersionRefused,
        Line::Failed,
        Line::StillWorking,
        Line::WorkingTapAnswer,
        Line::More,
        Line::Paired,
        Line::WrongCode,
        Line::LabelMore,
        Line::LabelAnswer,
        Line::LabelApprove,
        Line::LabelDecline,
        Line::ImagesOnly,
        Line::TooLarge,
        Line::ImageFailed,
        Line::ImageNotSent,
        Line::TextOnly,
        Line::TooBig,
        Line::CantTake,
        Line::NotReceived,
        Line::NotSent,
        Line::MediaScope,
        Line::PickNumber { request: "Pick", code },
        Line::GroupUnknown,
        Line::NotNamed,
    ]
}

#[test]
fn language_follows_the_script() {
    assert_eq!(detect("hello there"), Lang::En);
    assert_eq!(detect(""), Lang::En);
    assert_eq!(detect("안녕하세요 Ragon"), Lang::Ko);
    assert_eq!(detect("你好,帮我看看"), Lang::Zh);
    assert_eq!(detect("hello 你好"), Lang::Zh);
    assert_eq!(detect("한국 韓國"), Lang::Ko, "Hangul wins over Han");
    assert_eq!(detect("こんにちは"), Lang::En, "kana is not a supported language");
}

#[test]
fn the_config_override_wins() {
    assert_eq!(pick("你好", Some(Lang::Ko)), Lang::Ko);
    assert_eq!(pick("你好", None), Lang::Zh);
}

#[test]
fn every_line_exists_in_three_languages_and_differs() {
    for line in all("4821") {
        let en = render(&line, Lang::En);
        let ko = render(&line, Lang::Ko);
        let zh = render(&line, Lang::Zh);
        assert!(!en.is_empty() && !ko.is_empty() && !zh.is_empty(), "{line:?}");
        assert!(en != ko && en != zh && ko != zh, "{line:?}");
        if !matches!(line, Line::Approval { .. }) {
            assert_eq!(detect(&ko), Lang::Ko, "{line:?}");
            assert_eq!(detect(&zh), Lang::Zh, "{line:?}");
        }
    }
}

#[test]
fn the_approval_prompt_carries_its_code_and_request() {
    for lang in [Lang::En, Lang::Ko, Lang::Zh] {
        let text = render(&Line::Approval { request: "Run `ls`?", code: "4821" }, lang);
        assert!(text.starts_with("Run `ls`?\n") && text.contains("4821"), "{lang:?}: {text}");
    }
    assert!(render(&Line::Approval { request: "x", code: "4821" }, Lang::En).contains("Reply YES or NO (code 4821)"));
}

#[test]
fn the_wechat_consent_names_the_clawbot_plugin() {
    assert!(render(&Line::ConsentWeChat, Lang::En).contains("Ragon presents itself to WeChat as the ClawBot plugin."));
    assert!(render(&Line::ConsentWeChat, Lang::Ko).contains("ClawBot"));
    assert!(render(&Line::ConsentWeChat, Lang::Zh).contains("ClawBot"));
}

#[test]
fn the_working_line_is_the_spec_text() {
    assert_eq!(render(&Line::Working, Lang::En), "working…");
}
