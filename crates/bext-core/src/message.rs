use serde::Serialize;

/// Message categories emitted by Blender's `blender_ext.py` CLI protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum MessageKind {
    #[serde(rename = "STATUS")]
    Status,
    #[serde(rename = "PROGRESS")]
    Progress,
    #[serde(rename = "WARN")]
    Warn,
    #[serde(rename = "ERROR")]
    Error,
    #[serde(rename = "FATAL_ERROR")]
    FatalError,
    #[serde(rename = "PATH")]
    Path,
    #[serde(rename = "DONE")]
    Done,
}

impl MessageKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Status => "STATUS",
            Self::Progress => "PROGRESS",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
            Self::FatalError => "FATAL_ERROR",
            Self::Path => "PATH",
            Self::Done => "DONE",
        }
    }
}

/// Payload associated with a [`MessageKind`] event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageData {
    Text(String),
    Progress {
        text: String,
        unit: String,
        progress: u64,
        progress_range: u64,
    },
}

/// Sink that consumes structured progress/status/error events without coupling
/// `bext-core` to stdout/stderr or any specific serialization format.
pub trait MessageSink {
    /// Emit a single message. Returning `true` signals that cancellation was requested.
    fn emit(&mut self, kind: MessageKind, data: MessageData) -> bool;
}

/// Convenience wrapper matching Blender's `MessageLogger`.
pub struct MessageLogger<'a> {
    sink: &'a mut dyn MessageSink,
}

impl<'a> MessageLogger<'a> {
    #[must_use]
    pub fn new(sink: &'a mut dyn MessageSink) -> Self {
        Self { sink }
    }

    pub fn status(&mut self, message: impl Into<String>) -> bool {
        self.sink
            .emit(MessageKind::Status, MessageData::Text(message.into()))
    }

    pub fn warn(&mut self, message: impl Into<String>) -> bool {
        self.sink
            .emit(MessageKind::Warn, MessageData::Text(message.into()))
    }

    pub fn error(&mut self, message: impl Into<String>) -> bool {
        self.sink
            .emit(MessageKind::Error, MessageData::Text(message.into()))
    }

    pub fn fatal_error(&mut self, message: impl Into<String>) -> bool {
        self.sink
            .emit(MessageKind::FatalError, MessageData::Text(message.into()))
    }

    pub fn path(&mut self, message: impl Into<String>) -> bool {
        self.sink
            .emit(MessageKind::Path, MessageData::Text(message.into()))
    }

    pub fn done(&mut self) -> bool {
        self.sink
            .emit(MessageKind::Done, MessageData::Text(String::new()))
    }
}

/// In-memory collector for programmatic callers and tests.
#[derive(Debug, Default, Clone)]
pub struct VecMessageSink {
    pub messages: Vec<(MessageKind, MessageData)>,
}

impl MessageSink for VecMessageSink {
    fn emit(&mut self, kind: MessageKind, data: MessageData) -> bool {
        self.messages.push((kind, data));
        false
    }
}
