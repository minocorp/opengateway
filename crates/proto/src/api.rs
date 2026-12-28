#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Api {
    Messages,
    Responses,
    Chat,
    Gemini,
}

impl Api {
    pub fn path(self) -> &'static str {
        match self {
            Self::Messages => "/v1/messages",
            Self::Responses => "/v1/responses",
            Self::Chat => "/v1/chat/completions",
            Self::Gemini => "/v1beta/models",
        }
    }

    pub fn gemini_path(model: &str, stream: bool) -> String {
        if stream {
            format!("/v1beta/models/{model}:streamGenerateContent?alt=sse")
        } else {
            format!("/v1beta/models/{model}:generateContent")
        }
    }
}
