//! The fixed lines of the KakaoTalk and WeChat adapters: every line exists in all three languages,
//! and the language follows the script of the message.

use ragon_chat::lines::{Lang, Line, detect, pick, render};

fn all(code: &str) -> Vec<Line<'_>> {
    vec![
        Line::ConsentKakao,
        Line::ConsentKakaoShared,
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
        Line::TextOnly,
        Line::GroupsUnsupported,
        Line::VendorReadsKakao,
        Line::VendorReadsWeChat,
        Line::TooBig,
        Line::CantTake,
        Line::NotReceived,
        Line::NotSent,
        Line::MediaScope,
        Line::PickNumber { request: "Pick", code },
        Line::GroupUnknown,
        Line::NotNamed,
        Line::ImagesOnly,
        Line::TooLarge,
        Line::ImageFailed,
        Line::ImageNotSent,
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

#[test]
fn private_relay_consent_identifies_only_the_vendor_as_a_reader() {
    for (lang, expected) in [
        (Lang::En, "KakaoTalk reads every message you and Ragon exchange. Your own relay box forwards encrypted traffic. TLS ends on your node. Type yes to continue."),
        (Lang::Ko, "카카오톡은 Ragon과 주고받는 모든 메시지를 읽을 수 있습니다. 개인 중계 서버는 암호화된 트래픽만 전달하며 TLS 연결은 노드에서 종료됩니다. 계속하려면 yes를 입력하세요."),
        (Lang::Zh, "KakaoTalk 可以读取您与 Ragon 往来的所有消息。您自己的中继仅转发加密流量，TLS 连接在您的节点上终止。要继续，请输入 yes。"),
    ] {
        assert_eq!(render(&Line::ConsentKakao, lang), expected);
    }
}

#[test]
fn shared_relay_consent_discloses_plaintext_retention_and_the_private_alternative() {
    let disclosure = "The shared relay run by the Ragon project reads your KakaoTalk messages and the answers while it passes them on. It stores none of them. Use your own relay box to keep them from it.";
    for (lang, reader, retention, private) in [
        (Lang::En, disclosure, "stores none", "your own relay box"),
        (Lang::Ko, "내용을 읽습니다", "저장하지 않습니다", "개인 중계 서버"),
        (Lang::Zh, "读取您的 KakaoTalk 消息和答复", "不存储", "使用自己的中继"),
    ] {
        let shared = render(&Line::ConsentKakaoShared, lang);
        assert!(shared.contains(reader) && shared.contains(retention) && shared.contains(private) && shared.contains("yes"));
    }
}
