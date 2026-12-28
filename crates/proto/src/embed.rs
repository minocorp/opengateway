pub mod gemini;
pub mod ir;
pub mod openai;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EmbedApi {
    OpenAi,
    Gemini,
}
