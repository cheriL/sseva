//! Request library: folders of saved request docs, persisted to library.json.
//! A saved doc is the full request config (host/model/auth/params/messages/headers)
//! — there are no global endpoints (IA pivot 2026-11-13).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::{
    paths,
    protocol::ProtocolKind,
    request::{AuthHeaderKind, DraftMessage, GenParams},
};

/// One custom header row. `Authorization`/`Content-Type` are managed by the
/// protocol layer and never live here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HeaderRow {
    pub key: String,
    pub value: String,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

fn default_enabled() -> bool {
    true
}

/// One tool offered to the model (the Tools tab). `parameters` is JSON Schema
/// text — it rides the request only when it parses; the editor flags invalid
/// text and the builder drops it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolDef {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// JSON Schema for the arguments (raw JSON text; empty = omitted).
    #[serde(default)]
    pub parameters: String,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

/// Structured-output config (the Schema tab). Chat Completions sends it as
/// `response_format`, Responses as `text.format`; Anthropic has no equivalent
/// (the tab is hidden there). `schema` is JSON Schema text — same
/// parses-or-dropped rule as [`ToolDef::parameters`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ResponseFormat {
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_strict")]
    pub strict: bool,
    #[serde(default)]
    pub schema: String,
}

fn default_strict() -> bool {
    true
}

/// A saved request config — everything needed to re-run one call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RequestDoc {
    pub id: String,
    pub name: String,
    /// Wire protocol (request shape + event decoder); hosts serve both.
    #[serde(default)]
    pub protocol: ProtocolKind,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub model: String,
    /// Raw API key, stored as typed (kept verbatim so `{{variable}}` stays renderable).
    #[serde(default)]
    pub auth: String,
    /// Which header carries the API key (the Headers tab's built-in auth row).
    #[serde(default)]
    pub auth_header: AuthHeaderKind,
    #[serde(default)]
    pub params: GenParams,
    #[serde(default)]
    pub messages: Vec<DraftMessage>,
    #[serde(default)]
    pub headers: Vec<HeaderRow>,
    #[serde(default)]
    pub tools: Vec<ToolDef>,
    /// Structured-output schema (None = off).
    #[serde(default)]
    pub response_format: Option<ResponseFormat>,
}

impl RequestDoc {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            id: new_id(),
            name: name.into(),
            protocol: ProtocolKind::default(),
            host: String::new(),
            model: String::new(),
            auth: String::new(),
            auth_header: AuthHeaderKind::default(),
            params: GenParams::default(),
            messages: Vec::new(),
            headers: Vec::new(),
            tools: Vec::new(),
            response_format: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Folder {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub requests: Vec<RequestDoc>,
}

impl Folder {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            id: new_id(),
            name: name.into(),
            requests: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Library {
    #[serde(default)]
    pub folders: Vec<Folder>,
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

impl Library {
    pub fn path() -> PathBuf {
        paths::data_dir().join("library.json")
    }

    /// Missing or malformed file falls back to empty.
    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// Write-through save (same policy as settings.json: small file, simple code).
    pub fn save(&self) {
        if paths::ensure_data_dir().is_err() {
            return;
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(Self::path(), json);
        }
    }

    pub fn folder(&self, id: &str) -> Option<&Folder> {
        self.folders.iter().find(|f| f.id == id)
    }

    pub fn folder_mut(&mut self, id: &str) -> Option<&mut Folder> {
        self.folders.iter_mut().find(|f| f.id == id)
    }

    pub fn doc(&self, folder_id: &str, doc_id: &str) -> Option<&RequestDoc> {
        self.folder(folder_id)?
            .requests
            .iter()
            .find(|d| d.id == doc_id)
    }

    /// Doc by id across all folders (history re-run resolves the API key
    /// through this — the doc may have moved between folders since).
    pub fn find_doc(&self, doc_id: &str) -> Option<&RequestDoc> {
        self.folders
            .iter()
            .find_map(|f| f.requests.iter().find(|d| d.id == doc_id))
    }

    pub fn doc_mut(&mut self, folder_id: &str, doc_id: &str) -> Option<&mut RequestDoc> {
        self.folder_mut(folder_id)?
            .requests
            .iter_mut()
            .find(|d| d.id == doc_id)
    }

    pub fn delete_folder(&mut self, id: &str) -> bool {
        let before = self.folders.len();
        self.folders.retain(|f| f.id != id);
        before != self.folders.len()
    }

    pub fn delete_doc(&mut self, folder_id: &str, doc_id: &str) -> bool {
        let Some(folder) = self.folder_mut(folder_id) else {
            return false;
        };
        let before = folder.requests.len();
        folder.requests.retain(|d| d.id != doc_id);
        before != folder.requests.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::request::Role;

    fn sample() -> Library {
        let mut lib = Library::default();
        let mut folder = Folder::new("Work");
        folder.requests.push(RequestDoc {
            id: "d1".into(),
            name: "glm chat".into(),
            protocol: ProtocolKind::ChatCompletions,
            host: "https://api.open.bigmodel.cn".into(),
            model: "glm-4.7".into(),
            auth: "sk-x".into(),
            auth_header: AuthHeaderKind::default(),
            params: GenParams {
                temperature: Some(0.7),
                ..GenParams::default()
            },
            messages: vec![DraftMessage {
                role: Role::User,
                content: "hi".into(),
            }],
            headers: vec![HeaderRow {
                key: "X-Trace".into(),
                value: "1".into(),
                enabled: true,
            }],
            tools: vec![ToolDef {
                name: "get_weather".into(),
                description: "Current weather".into(),
                parameters: r#"{"type":"object"}"#.into(),
                enabled: true,
            }],
            response_format: None,
        });
        lib.folders.push(folder);
        lib
    }

    #[test]
    fn serde_roundtrip() {
        let lib = sample();
        let json = serde_json::to_string(&lib).unwrap();
        let back: Library = serde_json::from_str(&json).unwrap();
        assert_eq!(back, lib);
        assert_eq!(back.folder("nope"), None);
    }

    #[test]
    fn missing_fields_default() {
        let lib: Library = serde_json::from_str(r#"{"folders":[{"id":"f1","name":"F"}]}"#).unwrap();
        assert_eq!(lib.folders[0].requests.len(), 0);

        let doc: RequestDoc = serde_json::from_str(r#"{"id":"d","name":"n"}"#).unwrap();
        assert_eq!(doc.protocol, ProtocolKind::ChatCompletions);
        assert_eq!(doc.host, "");

        let responses_doc: RequestDoc =
            serde_json::from_str(r#"{"id":"d","name":"n","protocol":"responses"}"#).unwrap();
        assert_eq!(responses_doc.protocol, ProtocolKind::Responses);
        let json = serde_json::to_string(&responses_doc).unwrap();
        assert!(json.contains(r#""protocol":"responses""#));
        assert_eq!(doc.auth, "");
        assert_eq!(doc.auth_header, AuthHeaderKind::Authorization);
        assert_eq!(doc.params, GenParams::default());
        assert!(doc.messages.is_empty());
        assert!(doc.headers.is_empty());
        assert!(doc.tools.is_empty());
        assert_eq!(doc.response_format, None);

        // Tools + schema persist and reload (serde defaults keep library.json
        // from before the Tools tab loading).
        let doc: RequestDoc = serde_json::from_value(serde_json::json!({
            "id": "d", "name": "n",
            "tools": [{"name": "t", "parameters": "{\"type\":\"object\"}"}],
            "response_format": {"name": "out", "schema": "{}"}
        }))
        .unwrap();
        assert_eq!(doc.tools.len(), 1);
        assert_eq!(doc.tools[0].name, "t");
        assert!(doc.tools[0].enabled); // defaults on
        assert_eq!(doc.tools[0].parameters, "{\"type\":\"object\"}");
        let format = doc.response_format.unwrap();
        assert_eq!(format.name, "out");
        assert!(format.strict); // defaults on
    }

    #[test]
    fn crud() {
        let mut lib = sample();

        assert!(lib.doc_mut("nope", "d1").is_none());
        let (fid0, did0) = (
            lib.folders[0].id.clone(),
            lib.folders[0].requests[0].id.clone(),
        );
        let d = lib.doc_mut(&fid0, &did0).unwrap();
        d.model = "deepseek-chat".into();
        assert_eq!(
            lib.folders[0].requests[0].model, "deepseek-chat",
            "doc_mut must address through ids"
        );

        // New ids are unique (uuid v4).
        assert_ne!(RequestDoc::new("a").id, RequestDoc::new("a").id);

        assert!(!lib.delete_doc("f?", "d1"));
        let (fid, did) = (
            lib.folders[0].id.clone(),
            lib.folders[0].requests[0].id.clone(),
        );
        assert!(lib.delete_doc(&fid, &did));
        assert!(lib.doc(&fid, &did).is_none());

        assert!(!lib.delete_folder("f?"));
        assert!(lib.delete_folder(&fid));
        assert!(lib.folders.is_empty());
    }
}
