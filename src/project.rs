use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackKeyframeData {
    pub t: f64,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectRegionData {
    pub shape: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub effect: String,
    pub intensity: f64,
    pub track: Option<Vec<TrackKeyframeData>>,
    pub start_time: Option<f64>,
    pub end_time: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SequenceClipData {
    pub path: String,
    pub file_name: String,
    pub in_point: f64,
    pub out_point: f64,
    pub effect_regions: Vec<EffectRegionData>,
    pub fps: f64,
    pub width: u32,
    pub height: u32,
    pub transition_type: String,
    pub transition_duration: f64,
    pub fade_in: f64,
    pub fade_out: f64,
    #[serde(default)]
    pub is_image: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectData {
    pub version: u32,
    pub selected_file: Option<String>,
    pub in_point: Option<f64>,
    pub out_point: Option<f64>,
    pub effect_regions: Vec<EffectRegionData>,
    pub sequence_clips: Vec<SequenceClipData>,
}

impl Default for ProjectData {
    fn default() -> Self {
        Self {
            version: 1,
            selected_file: None,
            in_point: None,
            out_point: None,
            effect_regions: Vec::new(),
            sequence_clips: Vec::new(),
        }
    }
}

pub fn save_project(path: &Path, data: &ProjectData) -> Result<(), String> {
    let json = serde_json::to_string_pretty(data)
        .map_err(|e| format!("プロジェクトデータのシリアライズに失敗しました: {e}"))?;
    fs::write(path, json).map_err(|e| format!("プロジェクトファイルの書き込みに失敗しました: {e}"))
}

pub fn load_project(path: &Path) -> Result<ProjectData, String> {
    let json = fs::read_to_string(path)
        .map_err(|e| format!("プロジェクトファイルの読み込みに失敗しました: {e}"))?;
    serde_json::from_str(&json)
        .map_err(|e| format!("プロジェクトファイルの解析に失敗しました: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_and_deserializes_project_data() {
        let data = ProjectData {
            version: 1,
            selected_file: Some("test.mp4".to_string()),
            in_point: Some(1.0),
            out_point: Some(5.0),
            effect_regions: vec![EffectRegionData {
                shape: "rectangle".to_string(),
                x: 0.1,
                y: 0.2,
                width: 0.3,
                height: 0.4,
                effect: "blur".to_string(),
                intensity: 10.0,
                track: Some(vec![TrackKeyframeData {
                    t: 1.0,
                    x: 0.1,
                    y: 0.2,
                    width: 0.3,
                    height: 0.4,
                }]),
                start_time: Some(1.0),
                end_time: None,
            }],
            sequence_clips: Vec::new(),
        };

        let json = serde_json::to_string(&data).unwrap();
        let loaded: ProjectData = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.selected_file, Some("test.mp4".to_string()));
        assert_eq!(loaded.effect_regions.len(), 1);
        assert_eq!(loaded.effect_regions[0].track.as_ref().unwrap().len(), 1);
    }
}
