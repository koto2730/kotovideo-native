use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub last_work_dir: Option<String>,
    pub default_effect: String,
    pub default_intensity: f64,
    pub track_search_radius: i64,
    pub source_pane_width: f32,
    pub export_pane_width: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            last_work_dir: None,
            default_effect: "blur".to_string(),
            default_intensity: 10.0,
            track_search_radius: 24,
            source_pane_width: 260.0,
            export_pane_width: 340.0,
        }
    }
}

fn settings_file_path() -> Result<PathBuf, String> {
    let dirs = directories::ProjectDirs::from("com", "ictglabo", "kotovideo")
        .ok_or_else(|| "設定ディレクトリの場所を特定できませんでした".to_string())?;
    let dir = dirs.config_dir();
    fs::create_dir_all(dir).map_err(|e| format!("設定ディレクトリの作成に失敗しました: {e}"))?;
    Ok(dir.join("settings.json"))
}

pub fn load_settings() -> Result<Settings, String> {
    let path = settings_file_path()?;
    if !path.exists() {
        return Ok(Settings::default());
    }
    let content = fs::read_to_string(&path).map_err(|e| format!("設定ファイルの読み込みに失敗しました: {e}"))?;
    serde_json::from_str(&content).map_err(|e| format!("設定ファイルの解析に失敗しました: {e}"))
}

pub fn save_settings(settings: &Settings) -> Result<(), String> {
    let path = settings_file_path()?;
    let content = serde_json::to_string_pretty(settings)
        .map_err(|e| format!("設定のシリアライズに失敗しました: {e}"))?;
    fs::write(&path, content).map_err(|e| format!("設定ファイルの書き込みに失敗しました: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_and_deserializes_default_settings() {
        let s = Settings::default();
        let json = serde_json::to_string(&s).unwrap();
        let s2: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(s2.default_effect, "blur");
        assert_eq!(s2.track_search_radius, 24);
    }
}