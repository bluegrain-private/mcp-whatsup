use crate::error::{Error, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const MAX_MEDIA: usize = 32 * 1024 * 1024;
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Personal,
    Group,
    Channel,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SourceRef {
    pub kind: SourceKind,
    pub id: String,
}
impl SourceRef {
    pub fn validate(&self) -> Result<()> {
        match self.kind {
            SourceKind::Personal if valid_phone(&self.id) => Ok(()),
            SourceKind::Group | SourceKind::Channel => {
                let suffix = if self.kind == SourceKind::Group {
                    "@g.us"
                } else {
                    "@newsletter"
                };
                let user = self
                    .id
                    .strip_suffix(suffix)
                    .ok_or_else(|| Error::bad("canonical source ID required"))?;
                if user.is_empty()
                    || user.len() > 40
                    || user.starts_with('-')
                    || user.ends_with('-')
                    || user.matches('-').count() > 1
                    || !user.bytes().all(|b| {
                        b.is_ascii_digit() || (self.kind == SourceKind::Group && b == b'-')
                    })
                {
                    return Err(Error::bad("invalid source ID"));
                }
                Ok(())
            }
            _ => Err(Error::bad("E.164 phone required")),
        }
    }
    pub fn kind_str(&self) -> &'static str {
        match self.kind {
            SourceKind::Personal => "personal",
            SourceKind::Group => "group",
            SourceKind::Channel => "channel",
        }
    }
    pub fn jid(&self) -> String {
        if self.kind == SourceKind::Personal {
            format!("{}@s.whatsapp.net", &self.id[1..])
        } else {
            self.id.clone()
        }
    }
}
pub fn valid_phone(s: &str) -> bool {
    s.starts_with('+')
        && (8..=16).contains(&s.len())
        && !s.starts_with("+0")
        && s[1..].bytes().all(|b| b.is_ascii_digit())
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Attachment {
    pub kind: String,
    pub mime: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub caption: String,
}
impl Attachment {
    pub fn validate(&self, size: usize) -> Result<()> {
        let mime = self.mime.split(';').next().unwrap_or("").trim();
        if size == 0 || size > MAX_MEDIA {
            return Err(Error::bad("media must contain 1–33554432 bytes"));
        }
        let (a, b) = mime
            .split_once('/')
            .ok_or_else(|| Error::bad("concrete MIME required"))?;
        if a.is_empty()
            || b.is_empty()
            || mime.contains('*')
            || mime.chars().any(char::is_whitespace)
            || self.caption.len() > 65536
        {
            return Err(Error::bad("invalid MIME or caption"));
        }
        let ok = match self.kind.as_str() {
            "image" => a == "image",
            "video" => a == "video",
            "audio" => a == "audio" && self.caption.is_empty(),
            "document" => {
                !self.filename.trim().is_empty() && !self.filename.contains(['/', '\\', '\r', '\n'])
            }
            _ => false,
        };
        if !ok {
            return Err(Error::bad("invalid media kind, filename, or audio caption"));
        }
        Ok(())
    }
}
#[derive(Clone, Deserialize, Serialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ToolArgs {
    pub account_id: Option<Uuid>,
    pub source: Option<SourceRef>,
    pub media_id: Option<Uuid>,
    pub job_id: Option<Uuid>,
    pub operation_id: Option<Uuid>,
    pub query: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<u32>,
    pub text: Option<String>,
    pub caption: Option<String>,
    pub idempotency_key: Option<String>,
}
impl ToolArgs {
    pub fn account(&self) -> Result<Uuid> {
        self.account_id
            .ok_or_else(|| Error::bad("account_id required"))
    }
    pub fn source(&self) -> Result<&SourceRef> {
        let s = self
            .source
            .as_ref()
            .ok_or_else(|| Error::bad("source required"))?;
        s.validate()?;
        Ok(s)
    }
    pub fn limit(&self) -> i64 {
        i64::from(self.limit.unwrap_or(50).clamp(1, 100))
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Cursor {
    pub account_id: Uuid,
    pub source: Option<Uuid>,
    pub timestamp: DateTime<Utc>,
    pub id: Uuid,
}
#[derive(Clone)]
pub struct Principal {
    pub owner: Uuid,
    pub grant: Uuid,
    pub write_scope: bool,
    pub console: bool,
}
#[derive(Clone)]
pub struct Incoming {
    pub source: SourceRef,
    pub protocol_id: String,
    pub sender: String,
    pub from_me: bool,
    pub timestamp: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub body: String,
    pub kind: String,
    pub history: bool,
    pub server_id: Option<i64>,
    pub anchor: serde_json::Value,
    pub media: Option<(Attachment, Vec<u8>, i64)>,
    pub delete_id: Option<String>,
    pub delete_sender: Option<String>,
    pub delete_from_me: bool,
}
