pub mod gemini;
pub mod openai;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RealtimeUsage {
    pub input_text: u64,
    pub input_audio: u64,
    pub cache_read: u64,
    pub output_text: u64,
    pub output_audio: u64,
    pub input_total: u64,
    pub output_total: u64,
}

impl RealtimeUsage {
    pub fn add(&mut self, other: Self) {
        self.input_text += other.input_text;
        self.input_audio += other.input_audio;
        self.cache_read += other.cache_read;
        self.output_text += other.output_text;
        self.output_audio += other.output_audio;
        self.input_total += other.input_total;
        self.output_total += other.output_total;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameEvent {
    Usage(RealtimeUsage),
    LimitError { code: String, message: String },
    None,
}
