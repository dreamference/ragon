//! Fixed lines of the KakaoTalk and WeChat adapters in English, Korean and Simplified Chinese
//! (specs/DREAMFERENCE_RAGON_MESSENGERS_KAKAO_WECHAT.md, KW-9). The language comes from the script
//! of the user's message: Hangul is Korean, Han is Simplified Chinese, anything else English. The
//! user's config override arrives with the first adapter, so `Config` is not touched here.

/// A language the fixed lines exist in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    Ko,
    Zh,
}

/// SR-3 disclosure shared by the opt-in prompt, relay status and documentation.
pub const KAKAO_SHARED_DISCLOSURE: &str = "The shared relay run by the Ragon project reads your KakaoTalk messages and the answers while it passes them on. It stores none of them. Use your own relay box to keep them from it.";

/// Every fixed line an adapter says on its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line<'a> {
    /// KakaoTalk through the user's private pass-through relay.
    ConsentKakao,
    /// KakaoTalk through the opt-in project relay, which terminates TLS.
    ConsentKakaoShared,
    /// The setup consent for personal WeChat through ClawBot (iLink).
    ConsentWeChat,
    /// The setup consent for WeCom.
    ConsentWeCom,
    /// Shown while a turn runs.
    Working,
    /// An approval request with its short code.
    Approval { request: &'a str, code: &'a str },
    /// The approval was recorded.
    ApprovalRecorded,
    /// Nothing is waiting for an answer.
    NothingPending,
    /// The sender is not paired.
    NotPaired,
    /// The bridge is paused until the given time text.
    Paused { until: &'a str },
    /// `/airgapped on` paused the bridge.
    Airgapped,
    /// The vendor refused this client version.
    VersionRefused,
    /// Anything else that went wrong.
    Failed,
    /// The adapter takes text only (kept for adapters without media).
    TextOnly,
    /// An item is over the 20 MB limit (KW-1): not taken, not sent.
    TooBig,
    /// A kind the vendor's media path does not deliver (a video, a voice message, a sticker).
    CantTake,
    /// An item could not be fetched from, or decrypted from, the vendor.
    NotReceived,
    /// A file or image could not be sent through the vendor's media path.
    NotSent,
    /// What the vendor's media path takes, said at setup and under `/help` (KW-1).
    MediaScope,
    /// An approval with more than two options: pick one by number.
    PickNumber { request: &'a str, code: &'a str },
    /// The callback window is closing and the answer is not ready: fetch it with Answer.
    StillWorking,
    /// No callback is available: the answer waits on the node until the user taps Answer.
    WorkingTapAnswer,
    /// Ends the third output of a page when more follows.
    More,
    /// Pairing succeeded.
    Paired,
    /// The pairing code was wrong or already used.
    WrongCode,
    /// The accounts server did not judge the code (it did not answer, or it refused this node).
    CodeNotChecked,
    /// A quick-reply label: show the next page.
    LabelMore,
    /// A quick-reply label: fetch the stored answer.
    LabelAnswer,
    /// A quick-reply label: approve the request.
    LabelApprove,
    LabelApproveOnce,
    /// A quick-reply label: decline the request.
    LabelDecline,
    /// KakaoTalk takes and sends images only (KW8).
    ImagesOnly,
    /// An image over the 20 MB limit.
    TooLarge,
    /// An image the user sent could not be fetched (a host that is not allowed, a bad file).
    ImageFailed,
    /// An image the agent made could not be sent.
    ImageNotSent,
    /// A group the owner has not allowed (said once, then silence).
    GroupUnknown,
    /// A group member the owner has not named tagged the bot: only named members start tasks and approve.
    NotNamed,
    /// The standing warning on a bridge's status page (KW-8): the vendor reads every message.
    VendorReadsKakao,
    /// As above, for WeChat.
    VendorReadsWeChat,
    /// This messenger does not deliver group chats to the bot: one-to-one chats only (KW-5).
    GroupsUnsupported,
}

/// The language of a message by its script: Hangul wins over Han, so a Korean sentence with a
/// Han word stays Korean; no Hangul and some Han is Simplified Chinese; otherwise English.
pub fn detect(text: &str) -> Lang {
    let mut han = false;
    for c in text.chars() {
        match c {
            '\u{AC00}'..='\u{D7AF}' | '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}' => {
                return Lang::Ko;
            }
            '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}' => han = true,
            _ => {}
        }
    }
    if han { Lang::Zh } else { Lang::En }
}

/// The language for a reply: the config override when set, else the message's script.
pub fn pick(message: &str, config_override: Option<Lang>) -> Lang {
    config_override.unwrap_or_else(|| detect(message))
}

/// The text of a fixed line in a language.
pub fn render(line: &Line<'_>, lang: Lang) -> String {
    use Lang::{En, Ko, Zh};
    match (line, lang) {
        (Line::ConsentKakao, En) => "KakaoTalk reads every message you and Ragon exchange. Your own relay box forwards encrypted traffic. TLS ends on your node. Type yes to continue.".into(),
        (Line::ConsentKakao, Ko) => "카카오톡은 Ragon과 주고받는 모든 메시지를 읽을 수 있습니다. 개인 중계 서버는 암호화된 트래픽만 전달하며 TLS 연결은 노드에서 종료됩니다. 계속하려면 yes를 입력하세요.".into(),
        (Line::ConsentKakao, Zh) => "KakaoTalk 可以读取您与 Ragon 往来的所有消息。您自己的中继仅转发加密流量，TLS 连接在您的节点上终止。要继续，请输入 yes。".into(),
        (Line::ConsentKakaoShared, En) => format!("KakaoTalk reads every message you and Ragon exchange. {KAKAO_SHARED_DISCLOSURE} Type yes to continue."),
        (Line::ConsentKakaoShared, Ko) => "카카오톡은 Ragon과 주고받는 모든 메시지를 읽을 수 있습니다. Ragon 프로젝트가 운영하는 공유 중계 서버는 카카오톡 메시지와 답변을 전달하는 동안 그 내용을 읽습니다. 메시지와 답변은 저장하지 않습니다. 공유 중계 서버가 읽지 못하게 하려면 개인 중계 서버를 사용하세요. 계속하려면 yes를 입력하세요.".into(),
        (Line::ConsentKakaoShared, Zh) => "KakaoTalk 可以读取您与 Ragon 往来的所有消息。Ragon 项目运营的共享中继在转发时读取您的 KakaoTalk 消息和答复。它不存储这些内容。使用自己的中继可以避免让共享中继读取它们。要继续，请输入 yes。".into(),
        (Line::ConsentWeChat, En) => "Ragon presents itself to WeChat as the ClawBot plugin. Tencent reads every message you and Ragon exchange, and can stop this at any time. Type yes to continue.".into(),
        (Line::ConsentWeChat, Ko) => "Ragon은 WeChat에 ClawBot 플러그인으로 자신을 표시합니다. 텐센트는 당신과 Ragon이 주고받는 모든 메시지를 읽을 수 있으며 언제든지 이를 중단할 수 있습니다. 계속하려면 yes 를 입력하세요.".into(),
        (Line::ConsentWeChat, Zh) => "Ragon 会以 ClawBot 插件的身份向微信表明自己。腾讯会读取您与 Ragon 往来的所有消息,并可随时停止此功能。要继续,请输入 yes。".into(),
        (Line::ConsentWeCom, En) => "Tencent reads every message members of your organisation exchange with this bot. Type yes to continue.".into(),
        (Line::ConsentWeCom, Ko) => "텐센트는 조직 구성원이 이 봇과 주고받는 모든 메시지를 읽을 수 있습니다. 계속하려면 yes 를 입력하세요.".into(),
        (Line::ConsentWeCom, Zh) => "腾讯会读取贵组织成员与此机器人往来的所有消息。要继续,请输入 yes。".into(),
        (Line::Working, En) => "working…".into(),
        (Line::Working, Ko) => "작업 중…".into(),
        (Line::Working, Zh) => "处理中…".into(),
        (Line::Approval { request, code }, En) => format!("{request}\nReply YES or NO (code {code})"),
        (Line::Approval { request, code }, Ko) => format!("{request}\n예 또는 아니오로 답하세요 (YES 또는 NO, 코드 {code})"),
        (Line::Approval { request, code }, Zh) => format!("{request}\n请回复 是 或 否 (YES 或 NO,代码 {code})"),
        (Line::ApprovalRecorded, En) => "Recorded.".into(),
        (Line::ApprovalRecorded, Ko) => "기록했습니다.".into(),
        (Line::ApprovalRecorded, Zh) => "已记录。".into(),
        (Line::NothingPending, En) => "Nothing is waiting for your answer.".into(),
        (Line::NothingPending, Ko) => "답변을 기다리는 항목이 없습니다.".into(),
        (Line::NothingPending, Zh) => "没有等待您回复的事项。".into(),
        (Line::NotPaired, En) => "This chat is not paired with a Ragon user.".into(),
        (Line::NotPaired, Ko) => "이 대화는 Ragon 사용자와 연결되어 있지 않습니다.".into(),
        (Line::NotPaired, Zh) => "此对话尚未与 Ragon 用户配对。".into(),
        (Line::Paused { until }, En) => format!("This bridge is paused until {until}."),
        (Line::Paused { until }, Ko) => format!("이 연결은 {until}까지 일시 중지되었습니다."),
        (Line::Paused { until }, Zh) => format!("此连接已暂停,直到 {until}。"),
        (Line::Airgapped, En) => "Air-gapped mode is on, so this bridge is paused.".into(),
        (Line::Airgapped, Ko) => "에어갭 모드가 켜져 있어 이 연결은 일시 중지되었습니다.".into(),
        (Line::Airgapped, Zh) => "已开启隔离模式,此连接已暂停。".into(),
        (Line::VersionRefused, En) => "The messenger refused this client version; update Ragon.".into(),
        (Line::VersionRefused, Ko) => "메신저가 이 클라이언트 버전을 거부했습니다. Ragon을 업데이트하세요.".into(),
        (Line::VersionRefused, Zh) => "该通讯服务拒绝了此客户端版本,请更新 Ragon。".into(),
        (Line::Failed, En) => "Something went wrong; please try again.".into(),
        (Line::Failed, Ko) => "문제가 발생했습니다. 다시 시도해 주세요.".into(),
        (Line::Failed, Zh) => "出错了,请重试。".into(),
        (Line::TextOnly, En) => "Only text messages work in this chat for now.".into(),
        (Line::TextOnly, Ko) => "지금은 이 대화에서 텍스트 메시지만 사용할 수 있습니다.".into(),
        (Line::TextOnly, Zh) => "目前此对话只支持文字消息。".into(),
        (Line::TooBig, En) => "That is over the 20 MB limit, so it was not taken or sent; send something smaller.".into(),
        (Line::TooBig, Ko) => "20MB 제한을 넘어서 받거나 보내지 않았습니다. 더 작은 파일을 보내 주세요.".into(),
        (Line::TooBig, Zh) => "超过 20 MB 上限,因此未接收或发送。请发送更小的文件。".into(),
        (Line::CantTake, En) => "I can't take that kind here (video, voice or sticker); send text, an image or a file.".into(),
        (Line::CantTake, Ko) => "이 대화에서는 동영상, 음성, 스티커를 받을 수 없습니다. 텍스트, 이미지 또는 파일을 보내 주세요.".into(),
        (Line::CantTake, Zh) => "此对话无法接收视频、语音或表情。请发送文字、图片或文件。".into(),
        (Line::NotReceived, En) => "I couldn't receive that attachment; send it again.".into(),
        (Line::NotReceived, Ko) => "첨부 파일을 받지 못했습니다. 다시 보내 주세요.".into(),
        (Line::NotReceived, Zh) => "未能接收该附件,请重新发送。".into(),
        (Line::NotSent, En) => "I couldn't send that file here; open it in the app.".into(),
        (Line::NotSent, Ko) => "파일을 보내지 못했습니다. 앱에서 열어 주세요.".into(),
        (Line::NotSent, Zh) => "未能发送该文件,请在应用中打开。".into(),
        (Line::MediaScope, En) => "Images and files up to 20 MB work both ways. Videos, voice messages and stickers are not taken here, and progress is one \"working…\" line, not a live edit.".into(),
        (Line::MediaScope, Ko) => "20MB까지의 이미지와 파일을 주고받을 수 있습니다. 동영상, 음성 메시지, 스티커는 받지 않으며, 진행 상황은 실시간 수정 대신 \"작업 중…\" 한 줄로 알려 드립니다.".into(),
        (Line::MediaScope, Zh) => "支持双向收发最大 20 MB 的图片和文件。不接收视频、语音和表情;进度只显示一条“处理中…”,不会实时编辑。".into(),
        (Line::PickNumber { request, code }, En) => format!("{request}\nReply with the number of your choice (code {code})"),
        (Line::PickNumber { request, code }, Ko) => format!("{request}\n선택한 번호로 답하세요 (코드 {code})"),
        (Line::GroupUnknown, En) => "This group is not allowed yet. The owner can allow it with `ragon chat wecom group allow`.".into(),
        (Line::GroupUnknown, Ko) => "이 그룹은 아직 허용되지 않았습니다. 소유자가 `ragon chat wecom group allow` 로 허용할 수 있습니다.".into(),
        (Line::GroupUnknown, Zh) => "此群尚未获准。所有者可用 `ragon chat wecom group allow` 允许。".into(),
        (Line::NotNamed, En) => "Only members the owner has named can start tasks or answer approvals here.".into(),
        (Line::NotNamed, Ko) => "소유자가 지정한 구성원만 여기서 작업을 시작하거나 승인에 답할 수 있습니다.".into(),
        (Line::NotNamed, Zh) => "只有所有者指定的成员才能在此发起任务或回复审批。".into(),
        (Line::PickNumber { request, code }, Zh) => format!("{request}\n请回复所选项的编号 (代码 {code})"),
        (Line::StillWorking, En) => "Still working. Tap Answer in a while.".into(),
        (Line::StillWorking, Ko) => "아직 작업 중입니다. 잠시 후 '답변'을 눌러 주세요.".into(),
        (Line::StillWorking, Zh) => "仍在处理中。请稍后点击“答案”。".into(),
        (Line::WorkingTapAnswer, En) => "Working on it. Tap Answer in a minute.".into(),
        (Line::WorkingTapAnswer, Ko) => "작업 중입니다. 1분 뒤에 '답변'을 눌러 주세요.".into(),
        (Line::WorkingTapAnswer, Zh) => "正在处理。请一分钟后点击“答案”。".into(),
        (Line::More, En) => "… (more)".into(),
        (Line::More, Ko) => "… (더 보기)".into(),
        (Line::More, Zh) => "…(更多)".into(),
        (Line::Paired, En) => "Paired. Send a message to start.".into(),
        (Line::Paired, Ko) => "연결되었습니다. 메시지를 보내 시작하세요.".into(),
        (Line::Paired, Zh) => "已配对。发送消息即可开始。".into(),
        (Line::CodeNotChecked, En) => crate::bindings::CODE_NOT_CHECKED.into(),
        (Line::CodeNotChecked, Ko) => "코드를 확인하지 못했습니다. 계정 서버가 응답하지 않았거나 이 노드를 거부했습니다. 틀린 코드로 세지 않았습니다. 잠시 후 다시 시도하거나 노드 관리자에게 문의하세요.".into(),
        (Line::CodeNotChecked, Zh) => "无法检查该配对码:账户服务器没有响应,或拒绝了本节点。这次不计为错误的配对码。请稍后重试,或联系节点管理员。".into(),
        (Line::WrongCode, En) => "That pairing code is not valid.".into(),
        (Line::WrongCode, Ko) => "이 연결 코드는 유효하지 않습니다.".into(),
        (Line::WrongCode, Zh) => "此配对码无效。".into(),
        (Line::LabelMore, En) => "More".into(),
        (Line::LabelMore, Ko) => "더 보기".into(),
        (Line::LabelMore, Zh) => "更多".into(),
        (Line::LabelAnswer, En) => "Answer".into(),
        (Line::LabelAnswer, Ko) => "답변".into(),
        (Line::LabelAnswer, Zh) => "答案".into(),
        (Line::LabelApprove, En) => "Approve".into(),
        (Line::LabelApprove, Ko) => "승인".into(),
        (Line::LabelApprove, Zh) => "批准".into(),
        (Line::LabelApproveOnce, En) => "Approve once".into(),
        (Line::LabelApproveOnce, Ko) => "한 번만 승인".into(),
        (Line::LabelApproveOnce, Zh) => "仅批准一次".into(),
        (Line::LabelDecline, En) => "Decline".into(),
        (Line::LabelDecline, Ko) => "거절".into(),
        (Line::LabelDecline, Zh) => "拒绝".into(),
        (Line::ImagesOnly, En) => "KakaoTalk takes and sends images only; I can't handle this file.".into(),
        (Line::ImagesOnly, Ko) => "카카오톡에서는 이미지만 주고받을 수 있어 이 파일은 처리할 수 없습니다.".into(),
        (Line::ImagesOnly, Zh) => "KakaoTalk 只能收发图片,无法处理此文件。".into(),
        (Line::TooLarge, En) => "That image is over the 20 MB limit.".into(),
        (Line::TooLarge, Ko) => "이미지가 20MB 제한을 넘습니다.".into(),
        (Line::TooLarge, Zh) => "图片超过 20 MB 的限制。".into(),
        (Line::ImageFailed, En) => "I couldn't receive that image; send it again.".into(),
        (Line::ImageFailed, Ko) => "이미지를 받지 못했습니다. 다시 보내 주세요.".into(),
        (Line::ImageFailed, Zh) => "未能收到图片,请重新发送。".into(),
        (Line::ImageNotSent, En) => "I couldn't send that image.".into(),
        (Line::ImageNotSent, Ko) => "이미지를 보내지 못했습니다.".into(),
        (Line::ImageNotSent, Zh) => "无法发送图片。".into(),
        (Line::VendorReadsKakao, En) => "Warning: KakaoTalk reads every message you and Ragon exchange.".into(),
        (Line::VendorReadsKakao, Ko) => "경고: 카카오톡은 당신과 Ragon이 주고받는 모든 메시지를 읽을 수 있습니다.".into(),
        (Line::VendorReadsKakao, Zh) => "警告:KakaoTalk 会读取您与 Ragon 往来的所有消息。".into(),
        (Line::VendorReadsWeChat, En) => "Warning: Tencent reads every message you and Ragon exchange.".into(),
        (Line::VendorReadsWeChat, Ko) => "경고: 텐센트는 당신과 Ragon이 주고받는 모든 메시지를 읽을 수 있습니다.".into(),
        (Line::VendorReadsWeChat, Zh) => "警告:腾讯会读取您与 Ragon 往来的所有消息。".into(),
        (Line::GroupsUnsupported, En) => "Group chats do not work with this messenger: Ragon answers in one-to-one chats only.".into(),
        (Line::GroupsUnsupported, Ko) => "이 메신저에서는 단체 채팅을 사용할 수 없습니다. Ragon은 1:1 대화에서만 답합니다.".into(),
        (Line::GroupsUnsupported, Zh) => "此通讯服务不支持群聊:Ragon 只在一对一对话中回答。".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn every_line() -> Vec<Line<'static>> {
        vec![
            Line::ConsentKakao,
            Line::ConsentKakaoShared,
            Line::ConsentWeChat,
            Line::ConsentWeCom,
            Line::Working,
            Line::Approval { request: "REQ", code: "C0DE" },
            Line::ApprovalRecorded,
            Line::NothingPending,
            Line::NotPaired,
            Line::Paused { until: "UNTIL" },
            Line::Airgapped,
            Line::VersionRefused,
            Line::Failed,
            Line::TextOnly,
            Line::TooBig,
            Line::CantTake,
            Line::NotReceived,
            Line::NotSent,
            Line::MediaScope,
            Line::PickNumber { request: "REQ", code: "C0DE" },
            Line::StillWorking,
            Line::WorkingTapAnswer,
            Line::More,
            Line::Paired,
            Line::WrongCode,
            Line::CodeNotChecked,
            Line::LabelMore,
            Line::LabelAnswer,
            Line::LabelApprove,
            Line::LabelApproveOnce,
            Line::LabelDecline,
            Line::VendorReadsKakao,
            Line::VendorReadsWeChat,
            Line::GroupsUnsupported,
        ]
    }

    #[test]
    fn hangul_wins_over_han_and_han_wins_over_latin() {
        assert_eq!(detect("hello"), Lang::En);
        assert_eq!(detect(""), Lang::En);
        assert_eq!(detect("你好"), Lang::Zh);
        assert_eq!(detect("안녕하세요"), Lang::Ko);
        assert_eq!(detect("你好 안녕"), Lang::Ko, "a Han word before Hangul stays Korean");
        assert_eq!(detect("안녕 你好"), Lang::Ko);
        assert_eq!(detect("ㅎㅎ"), Lang::Ko, "a compatibility jamo is Korean");
        assert_eq!(detect("ᄀ"), Lang::Ko, "a conjoining jamo is Korean");
        assert_eq!(detect("㐀"), Lang::Zh, "extension A is Han");
        assert_eq!(detect("こんにちは"), Lang::En, "kana alone is neither");
        assert_eq!(detect("ok 12 !?"), Lang::En);
    }

    #[test]
    fn an_override_beats_the_script() {
        assert_eq!(pick("안녕", Some(Lang::En)), Lang::En);
        assert_eq!(pick("hello", Some(Lang::Zh)), Lang::Zh);
        assert_eq!(pick("你好", None), Lang::Zh);
    }

    #[test]
    fn every_line_exists_in_every_language_and_carries_its_values() {
        for lang in [Lang::En, Lang::Ko, Lang::Zh] {
            for line in every_line() {
                let text = render(&line, lang);
                assert!(!text.trim().is_empty(), "{line:?} {lang:?}");
                assert!(!text.contains('{') && !text.contains('}'), "an unfilled placeholder in {line:?} {lang:?}: {text}");
                match line {
                    Line::Approval { .. } | Line::PickNumber { .. } => assert!(text.contains("REQ") && text.contains("C0DE"), "{line:?} {lang:?}: {text}"),
                    Line::Paused { .. } => assert!(text.contains("UNTIL"), "{lang:?}: {text}"),
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn a_line_is_written_in_the_script_of_its_language() {
        for line in every_line() {
            if matches!(line, Line::Approval { .. } | Line::PickNumber { .. } | Line::Paused { .. }) {
                continue;
            }
            assert_eq!(detect(&render(&line, Lang::En)), Lang::En, "{line:?} English holds no Hangul or Han");
            assert_eq!(detect(&render(&line, Lang::Ko)), Lang::Ko, "{line:?}");
            assert_eq!(detect(&render(&line, Lang::Zh)), Lang::Zh, "{line:?}");
        }
    }

    #[test]
    fn the_shared_relay_consent_states_the_disclosure_and_the_private_one_does_not() {
        assert!(render(&Line::ConsentKakaoShared, Lang::En).contains(KAKAO_SHARED_DISCLOSURE));
        assert!(!render(&Line::ConsentKakao, Lang::En).contains("reads your KakaoTalk messages"));
        for lang in [Lang::En, Lang::Ko, Lang::Zh] {
            for line in [Line::ConsentKakao, Line::ConsentKakaoShared, Line::ConsentWeChat, Line::ConsentWeCom] {
                assert!(render(&line, lang).contains("yes"), "{line:?} {lang:?} must say what to type");
            }
        }
    }
}
