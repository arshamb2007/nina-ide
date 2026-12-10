use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

const CONFIG_FILENAME: &str = "nina_config.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NinaConfig {
    pub api_key: String,
    pub base_url: String,
    pub model: String,
    pub temperature: f32,
    pub max_steps: usize,
    pub auto_approve: bool,
    pub proxy: String,
    pub workspace: String,
}

impl Default for NinaConfig {
    fn default() -> Self {
        let cwd = std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .to_string_lossy()
            .to_string();
        Self {
            api_key: String::new(),
            base_url: "https://openrouter.ai/api/v1".to_string(),
            model: "anthropic/claude-3.7-sonnet".to_string(),
            temperature: 0.2,
            max_steps: 15,
            auto_approve: false,
            proxy: String::new(),
            workspace: cwd,
        }
    }
}

impl NinaConfig {
    pub fn config_path() -> PathBuf {
        PathBuf::from(CONFIG_FILENAME)
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if path.exists() {
            if let Ok(text) = fs::read_to_string(&path) {
                if let Ok(cfg) = serde_json::from_str::<NinaConfig>(&text) {
                    return cfg;
                }
            }
        }
        Self::default()
    }

    pub fn save(&self) -> Result<(), String> {
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize config: {e}"))?;
        fs::write(Self::config_path(), json)
            .map_err(|e| format!("Failed to write config file: {e}"))
    }

    pub fn workspace_path(&self) -> PathBuf {
        let p = Path::new(&self.workspace);
        if p.exists() && p.is_dir() {
            p.to_path_buf()
        } else {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.base_url.trim().is_empty() {
            return Err("Base URL is empty. Open Settings and configure your API provider.".into());
        }
        if self.model.trim().is_empty() {
            return Err("Model name is empty. Open Settings and enter a model name.".into());
        }
        let is_local = self.base_url.contains("localhost") || self.base_url.contains("127.0.0.1");
        if !is_local && self.api_key.trim().is_empty() {
            return Err("API Key is missing. Open Settings (⚙) and enter your API key.".into());
        }
        Ok(())
    }
}
