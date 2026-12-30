use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Source {
    Git { revision: String },
}

#[derive(Clone, Debug, Serialize)]
pub struct Change {
    pub revision: String,
    pub author: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct Span {
    pub from: u32,
    pub to: u32,
    pub change: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct Attribution {
    pub source: Source,
    pub authors: Vec<String>,
    pub changes: Vec<Change>,
    pub spans: Vec<Span>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum Update {
    Replace { attribution: Attribution },
    Clear,
}

#[derive(Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum Check {
    Replace { digest: String },
    Clear,
}

impl Update {
    pub fn check(&self) -> Check {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
        use sha2::{Digest, Sha256};

        match self {
            Self::Clear => Check::Clear,
            Self::Replace { attribution } => {
                // Same field order and encoding as Lekton's Attribution::digest.
                let payload = serde_json::to_vec(&(
                    "git",
                    &attribution.authors,
                    &attribution.changes,
                    &attribution.spans,
                ))
                .expect("attribution consists of strings and integers");
                Check::Replace {
                    digest: URL_SAFE_NO_PAD.encode(Sha256::digest(payload)),
                }
            }
        }
    }
}
