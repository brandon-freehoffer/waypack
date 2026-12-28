//! Per-computer settings. Nothing here is part of a project.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use directories::{ProjectDirs, UserDirs};
use serde::{Deserialize, Serialize};

use crate::project::write_atomic;

/// The wire protocol a provider speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Protocol {
    /// `POST {base}/chat/completions`, shared by most providers.
    ChatCompletions,
    /// Anthropic's `POST {base}/messages`.
    AnthropicMessages,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Provider {
    /// Stable id, also the name the API key is saved under.
    pub id: String,
    pub name: String,
    pub protocol: Protocol,
    pub base_url: String,
    /// The model to use. Names change often, so this is only a starting point.
    pub model: String,
    /// Environment variable that can hold the key.
    #[serde(default)]
    pub key_env: String,
    /// The last model list fetched from the provider.
    #[serde(default)]
    pub models: Vec<String>,
}

impl Provider {
    fn new(id: &str, name: &str, base_url: &str, model: &str, key_env: &str) -> Self {
        Self {
            id: id.to_owned(),
            name: name.to_owned(),
            protocol: Protocol::ChatCompletions,
            base_url: base_url.to_owned(),
            model: model.to_owned(),
            key_env: key_env.to_owned(),
            models: Vec::new(),
        }
    }

    /// Any other service with an OpenAI-compatible API, such as Ollama.
    pub fn custom(id: String) -> Self {
        Self::new(&id, "Custom", "http://localhost:11434/v1", "", "")
    }

    pub fn built_in() -> Vec<Self> {
        vec![
            Self::new(
                "openai",
                "OpenAI",
                "https://api.openai.com/v1",
                "gpt-6.2-sol",
                "OPENAI_API_KEY",
            ),
            Self::new(
                "deepseek",
                "DeepSeek",
                "https://api.deepseek.com",
                "deepseek-flash",
                "DEEPSEEK_API_KEY",
            ),
            Self::new(
                "xai",
                "Grok (xAI)",
                "https://api.x.ai/v1",
                "grok-4.7",
                "XAI_API_KEY",
            ),
            Self {
                protocol: Protocol::AnthropicMessages,
                ..Self::new(
                    "anthropic",
                    "Claude (Anthropic)",
                    "https://api.anthropic.com/v1",
                    "claude-opus-5-6",
                    "ANTHROPIC_API_KEY",
                )
            },
        ]
    }

    pub fn is_built_in(&self) -> bool {
        Self::built_in().iter().any(|p| p.id == self.id)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    #[default]
    Dark,
    Light,
    /// Follows the operating system.
    System,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Accent {
    #[default]
    Blue,
    Teal,
    Green,
    Amber,
    Rose,
    Violet,
}

impl Accent {
    pub const ALL: [Self; 6] = [
        Self::Blue,
        Self::Teal,
        Self::Green,
        Self::Amber,
        Self::Rose,
        Self::Violet,
    ];
}

/// How the window looks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    pub theme: ThemeChoice,
    pub accent: Accent,
    /// Size of text and controls, in percent.
    pub size: u16,
}

impl Appearance {
    pub const SIZES: [u16; 6] = [80, 90, 100, 110, 125, 150];

    /// The size as a factor, kept usable even if the file was edited by hand.
    pub fn zoom(&self) -> f32 {
        f32::from(self.size.clamp(50, 300)) / 100.0
    }
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::default(),
            accent: Accent::default(),
            size: 100,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub appearance: Appearance,
    pub projects_dir: PathBuf,
    #[serde(default)]
    pub last_project: Option<PathBuf>,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub providers: Vec<Provider>,
}

impl Settings {
    /// Where the settings file lives. `WAYPACK_CONFIG_DIR` overrides the folder.
    pub fn default_path() -> PathBuf {
        std::env::var_os("WAYPACK_CONFIG_DIR")
            .map(PathBuf::from)
            .or_else(|| ProjectDirs::from("", "", "Waypack").map(|d| d.config_dir().to_owned()))
            .unwrap_or_else(|| PathBuf::from("."))
            .join("settings.json")
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        let mut settings = match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| io::Error::other(format!("{} is not valid: {e}", path.display())))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Self::default(),
            Err(e) => return Err(e),
        };
        // Providers added in a newer version show up without losing any edits.
        for built_in in Provider::built_in() {
            if !settings.providers.iter().any(|p| p.id == built_in.id) {
                settings.providers.push(built_in);
            }
        }
        if !settings.providers.iter().any(|p| p.id == settings.provider) {
            settings.provider = settings.providers[0].id.clone();
        }
        Ok(settings)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        write_atomic(path, &serde_json::to_vec_pretty(self)?)
    }

    pub fn current(&self) -> &Provider {
        self.providers
            .iter()
            .find(|p| p.id == self.provider)
            .unwrap_or(&self.providers[0])
    }

    pub fn current_mut(&mut self) -> &mut Provider {
        let index = self
            .providers
            .iter()
            .position(|p| p.id == self.provider)
            .unwrap_or(0);
        &mut self.providers[index]
    }
}

impl Default for Settings {
    fn default() -> Self {
        let documents = UserDirs::new()
            .map(|d| d.document_dir().unwrap_or(d.home_dir()).to_owned())
            .unwrap_or_else(|| PathBuf::from("."));
        let providers = Provider::built_in();
        Self {
            appearance: Appearance::default(),
            projects_dir: documents.join("Waypack"),
            last_project: None,
            provider: providers[0].id.clone(),
            providers,
        }
    }
}
