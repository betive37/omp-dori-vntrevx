/// Match the input kind as well as the question so a visible field never asks for a secret.
pub(super) fn field(
    text: &str,
    secret: bool,
    korean: bool,
) -> Option<(&'static str, &'static str)> {
    let (english, korean_copy) = if secret {
        credential(text)?
    } else {
        plain(text)?
    };
    Some(if korean { korean_copy } else { english })
}

type CopyPair = (&'static str, &'static str);

fn credential(text: &str) -> Option<(CopyPair, CopyPair)> {
    Some(match text {
        "Paste your Discord bot token:" | "Bot token (not shown):" => (
            (
                "Paste your Discord bot token",
                "Already have a token? Paste it below without sharing it.\nReset Token stops any bot using the old token.",
            ),
            (
                "Discord 봇 토큰 붙여넣기",
                "이미 토큰이 있다면 아래에 붙여 넣으세요. 비밀번호처럼 보관해 주세요.\nReset Token을 누르면 이전 토큰으로 쓰던 봇은 작동을 멈춰요.",
            ),
        ),
        "Paste your openai voice API key. Blank: skip voice changes." => {
            voice_key("Paste your OpenAI API key", "OpenAI API 키 붙여넣기")
        }
        "Paste your gemini voice API key. Blank: skip voice changes." => {
            voice_key("Paste your Gemini API key", "Gemini API 키 붙여넣기")
        }
        _ => return None,
    })
}

fn plain(text: &str) -> Option<(CopyPair, CopyPair)> {
    Some(match text {
        "Voice channel name or ID. Blank: use the saved channel or choose automatically." => (
            (
                "Which Discord voice channel?",
                "Enter the channel name or ID. Leave blank to use the saved channel\nor let Cataly choose one if none is saved.",
            ),
            (
                "Discord 음성 채널 선택",
                "채널 이름이나 ID를 입력하세요. 비워 두면 저장된 채널을 쓰고,\n저장된 채널이 없으면 자동으로 선택해요.",
            ),
        ),
        "Daily call limit in minutes (1-1440). Blank: keep current or default." => (
            (
                "Daily call time limit",
                "Enter the total minutes allowed per day (1–1,440).\nLeave blank to keep your current limit or use the default.",
            ),
            (
                "하루 통화 시간 제한",
                "하루에 통화할 수 있는 시간을 분 단위로 입력하세요(1~1440).\n비워 두면 기존 한도나 기본값을 사용해요.",
            ),
        ),
        "Daily spending limit in USD. Blank: keep current or default." => (
            (
                "Daily voice spending limit",
                "Enter the most you want to spend per day on calls in US dollars.\nLeave blank to keep your current limit or use the default.",
            ),
            (
                "하루 통화 비용 한도",
                "하루 통화 비용 한도를 미국 달러 단위로 입력하세요.\n비워 두면 기존 한도나 기본값을 사용해요.",
            ),
        ),
        "Enter a chat model (provider/id) or leave blank to skip:" => (
            (
                "Enter a chat model",
                "Enter the full model name shown in OMP as provider/id.\nLeave blank to skip chat setup.",
            ),
            (
                "채팅 모델 입력",
                "OMP에 표시된 전체 모델 이름을 제공자/모델ID 형식으로 입력하세요.\n비워 두면 채팅 설정을 건너뛰어요.",
            ),
        ),
        question
            if question
                .strip_prefix("Which one is yours? [1-")
                .and_then(|range| range.strip_suffix(']'))
                .is_some_and(|end| end.parse::<usize>().is_ok()) =>
        {
            (
                (
                    "Which Discord server is yours?",
                    "Enter the number next to your server in the list, not the server ID.",
                ),
                (
                    "내 Discord 서버 선택",
                    "서버 ID가 아니라 목록에서 내 서버 이름 앞에 있는 번호를 입력하세요.",
                ),
            )
        }
        "Your Discord user ID (Discord settings, Advanced, Developer Mode on; then right-click your name, Copy User ID):" => {
            (
                (
                    "Paste your Discord user ID",
                    "In Discord, turn on Developer Mode in User Settings → Advanced.\nRight-click your name, select Copy User ID, then paste it here.",
                ),
                (
                    "Discord 사용자 ID 붙여넣기",
                    "Discord 사용자 설정 → 고급에서 개발자 모드를 켜세요.\n내 이름을 우클릭해 사용자 ID를 복사한 뒤 여기에 붙여넣으세요.",
                ),
            )
        }
        _ => return None,
    })
}

fn voice_key(english: &'static str, korean: &'static str) -> (CopyPair, CopyPair) {
    (
        (
            english,
            "Use an API key, not your Discord bot token. Calls are billed to this key.\nLeave blank to skip all voice changes.",
        ),
        (
            korean,
            "Discord 봇 토큰이 아닌 API 키를 쓰세요. 통화료가 청구돼요.\n비워 두면 음성 설정을 변경하지 않아요.",
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::field;

    #[test]
    fn visible_fields_never_request_credentials() {
        for question in [
            "Paste your Discord bot token:",
            "Bot token (not shown):",
            "Paste your openai voice API key. Blank: skip voice changes.",
            "Paste your gemini voice API key. Blank: skip voice changes.",
        ] {
            assert!(field(question, false, false).is_none());
        }
    }

    #[test]
    fn unfamiliar_secret_is_not_treated_as_a_bot_token_or_known_key() {
        assert!(
            field(
                "Paste your other voice API key. Blank: skip voice changes.",
                true,
                true
            )
            .is_none()
        );
    }
}
